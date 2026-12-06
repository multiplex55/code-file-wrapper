//! Local repository search. Results retain only bounded snippets, not source bodies.
#![allow(dead_code)] // Shared by the native search UI and headless context adapter.
use crate::{
    catalog::{Artifacts, Entry, EntryKind, EntryState, ResolvedRoot},
    catalog_policy::{protected, Reason},
    context::{Cancellation, ContentRevision, Coverage, OriginalLines, RelativeKey},
    detection::{language_for_path, LanguageKind},
    file_ops::is_git_component,
    publication::{fingerprint, Fingerprint, Identity},
    rust_syntax, source_read, source_span,
};
use regex::{Regex, RegexBuilder};
use std::{collections::BTreeSet, ffi::OsString, io, ops::Range, path::PathBuf, sync::OnceLock};

pub(crate) const FILE_LIMIT: usize = source_read::DEFAULT_SOURCE_BYTES;
pub(crate) const RETRY_LIMIT: usize = 8 * 1024 * 1024;
pub(crate) const CANDIDATE_LIMIT: usize = 50_000;
const TOTAL_LIMIT: usize = 128 * 1024 * 1024;
const SYNTAX_TOTAL_LIMIT: usize = 8 * 1024 * 1024;
const RESULT_LIMIT: usize = 2_000;
const OCCURRENCE_LIMIT: usize = 24;
const SNIPPET_LIMIT: usize = 256;
const DIAGNOSTIC_LIMIT: usize = 32;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Content,
    Phrase,
    Filename,
    Path,
    Regex,
    Symbol,
    AllTerms,
    AnyTerm,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    Project,
    Selected,
    Unselected,
    Subtree(RelativeKey),
    FileTypes(Types),
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Types {
    /// Empty string selects extensionless files. No glob interpretation.
    pub extensions: Vec<OsString>,
    pub languages: Vec<LanguageKind>,
}

impl Types {
    fn matches(&self, entry: &Entry) -> bool {
        let path = entry.key.as_path();
        let extension = path.extension().unwrap_or_default();
        (self.extensions.is_empty()
            || self
                .extensions
                .iter()
                .any(|ext| ext.eq_ignore_ascii_case(extension)))
            && (self.languages.is_empty()
                || language_for_path(path).is_some_and(|lang| self.languages.contains(&lang)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Excluded {
    Subtree(RelativeKey),
    Keys(BTreeSet<RelativeKey>),
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Query {
    pub text: String,
    pub mode: Mode,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub scope: Scope,
    pub types: Types,
    pub excluded: Option<Excluded>,
}

impl Query {
    pub fn compile(&self) -> Result<Option<Matcher>, String> {
        if self.text.trim().is_empty() {
            return Ok(None);
        }
        if self.text.len() > 4096 {
            return Err("Search query exceeds 4096 bytes.".into());
        }
        if self.mode == Mode::Symbol {
            static IDENTIFIER: OnceLock<Regex> = OnceLock::new();
            if !IDENTIFIER
                .get_or_init(|| {
                    Regex::new(r"\A(?:r#)?[_\p{XID_Start}]\p{XID_Continue}*\z").unwrap()
                })
                .is_match(self.text.trim())
            {
                return Err("Symbol search expects one identifier spelling.".into());
            }
        }
        let terms: BTreeSet<&str> = if matches!(self.mode, Mode::AllTerms | Mode::AnyTerm) {
            self.text.split_whitespace().collect()
        } else if self.mode == Mode::Symbol {
            BTreeSet::from([self
                .text
                .trim()
                .strip_prefix("r#")
                .unwrap_or(self.text.trim())])
        } else {
            BTreeSet::from([self.text.as_str()])
        };
        if terms.len() > 16 {
            return Err("Search accepts at most 16 distinct terms.".into());
        }
        let patterns = terms
            .into_iter()
            .map(|term| {
                let pattern = if self.mode == Mode::Regex {
                    term.to_owned()
                } else {
                    regex::escape(term)
                };
                let pattern = if self.whole_word || self.mode == Mode::Symbol {
                    format!(r"\b{{start}}(?:{pattern})\b{{end}}")
                } else {
                    pattern
                };
                RegexBuilder::new(&pattern)
                    .case_insensitive(!self.case_sensitive)
                    .size_limit(256 * 1024)
                    .dfa_size_limit(256 * 1024)
                    .build()
                    .map_err(|error| error.to_string())
            })
            .collect::<Result<_, _>>()?;
        let exact_name = if matches!(self.mode, Mode::Regex | Mode::AllTerms | Mode::AnyTerm) {
            None
        } else {
            Some(
                RegexBuilder::new(&format!(r"\A{}\z", regex::escape(&self.text)))
                    .case_insensitive(!self.case_sensitive)
                    .size_limit(256 * 1024)
                    .dfa_size_limit(256 * 1024)
                    .build()
                    .map_err(|error| error.to_string())?,
            )
        };
        Ok(Some(Matcher {
            patterns,
            exact_name,
            mode: self.mode,
        }))
    }

    pub fn selection_dependent(&self) -> bool {
        matches!(self.scope, Scope::Selected | Scope::Unselected)
    }

    /// Returns rows relevant to the named search space, including known gaps.
    pub fn includes(&self, entry: &Entry, selected: bool) -> bool {
        let path = entry.key.as_path();
        let override_scope = match &self.excluded {
            Some(Excluded::Subtree(key)) => {
                path.starts_with(key.as_path())
                    || (entry.kind == EntryKind::Directory && key.as_path().starts_with(path))
            }
            Some(Excluded::Keys(keys)) => {
                keys.contains(&entry.key)
                    || (entry.kind == EntryKind::Directory
                        && keys.iter().any(|key| key.as_path().starts_with(path)))
            }
            None => false,
        };
        let scope = match &self.scope {
            Scope::Project => true,
            Scope::Selected => selected,
            Scope::Unselected => !selected,
            Scope::Subtree(key) => {
                path.starts_with(key.as_path())
                    || (entry.kind == EntryKind::Directory && key.as_path().starts_with(path))
            }
            Scope::FileTypes(types) => entry.kind == EntryKind::Directory || types.matches(entry),
        };
        if !scope {
            return false;
        }
        if entry.kind == EntryKind::Directory {
            let chosen_inside =
                matches!(&self.scope, Scope::Subtree(key) if key.as_path().starts_with(path));
            return ((override_scope || chosen_inside) && entry.state == EntryState::Pruned)
                || entry.state == EntryState::Unreadable;
        }
        if entry.kind != EntryKind::File
            || !self.types.matches(entry)
            || path.ancestors().any(protected)
            || path.components().any(is_git_component)
        {
            return false;
        }
        match entry.state {
            EntryState::Admitted | EntryState::Unreadable => true,
            EntryState::Excluded => {
                override_scope
                    && matches!(
                        entry.reason,
                        Reason::UserPattern {
                            included: false,
                            ..
                        } | Reason::GitRule {
                            included: false,
                            ..
                        } | Reason::Smart(_)
                    )
            }
            EntryState::Pruned => false,
        }
    }
}

pub(crate) struct Matcher {
    patterns: Vec<Regex>,
    exact_name: Option<Regex>,
    mode: Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Revision {
    pub root: Identity,
    pub project: u64,
    pub catalog: u64,
    pub query: u64,
    pub selection: Option<u64>,
}

pub(crate) struct Request {
    pub revision: Revision,
    pub root: ResolvedRoot,
    pub entries: Vec<Entry>,
    pub artifacts: Vec<PathBuf>,
    /// A catalog-validated snapshot lets headless generation retain the exact
    /// artifact aliases excluded during discovery. GUI searches load paths as
    /// before and leave this unset.
    pub artifact_snapshot: Option<Artifacts>,
    pub discovery_complete: bool,
    pub candidates_capped: bool,
    pub retry: bool,
    pub limits: Limits,
    pub matcher: Matcher,
}

/// Per-request ceilings. A caller may lower these to share the existing
/// bounded search budget across a batch of queries.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub total_bytes: usize,
    pub result_rows: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            total_bytes: TOTAL_LIMIT,
            result_rows: RESULT_LIMIT,
        }
    }
}

impl Request {
    pub fn validate_retry(&self) -> Result<(), String> {
        let [entry] = self.entries.as_slice() else {
            return Err("Choose exactly one known file in the current search scope.".into());
        };
        if entry.kind != EntryKind::File
            || !matches!(entry.state, EntryState::Admitted | EntryState::Excluded)
        {
            return Err("This file is not eligible for a one-file retry.".into());
        }
        if !entry
            .bytes
            .is_some_and(|size| (FILE_LIMIT as u64 + 1..=RETRY_LIMIT as u64).contains(&size))
        {
            return Err(format!(
                "Retry requires a known file larger than {} KiB and at most {} MiB.",
                FILE_LIMIT / 1024,
                RETRY_LIMIT / (1024 * 1024)
            ));
        }
        if matches!(self.matcher.mode, Mode::Filename | Mode::Path)
            && !self
                .matcher
                .path_text(&entry.key)
                .is_some_and(|text| self.matcher.patterns[0].is_match(text))
        {
            return Err("This file path does not match the current query.".into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Occurrence {
    pub declaration: Option<&'static str>,
    pub line: Option<usize>,
    /// Absolute original byte offsets, only for content.
    pub source: Option<Range<usize>>,
    pub snippet: String,
    /// Highlight in snippet (clipped at a UTF-8 boundary).
    pub highlight: Range<usize>,
}

#[derive(Debug)]
pub(crate) struct FileMatch {
    pub declarations: usize,
    pub symbol_label: Option<&'static str>,
    hit_lines: Vec<OriginalLines>,
    line_count: usize,
    excerpt_capped: bool,
    pub key: RelativeKey,
    pub bytes: u64,
    pub language: Option<LanguageKind>,
    pub admitted: bool,
    pub match_count: usize,
    pub occurrences: Vec<Occurrence>,
    pub fingerprint: Option<Fingerprint>,
    pub matched_terms: usize,
    pub exact_name: bool,
}

impl FileMatch {
    pub fn excerpt(&self, radius: usize) -> Result<Coverage, &'static str> {
        let revision = self
            .fingerprint
            .ok_or("Filename/path hits have no source lines for excerpts.")?;
        if self.excerpt_capped {
            return Err("Too many disjoint match lines for exact excerpt selection; refine the query or choose whole files.");
        }
        Ok(Coverage::Excerpts {
            revision: ContentRevision(revision),
            lines: source_span::merge(
                self.hit_lines
                    .iter()
                    .map(|r| {
                        source_span::range(
                            r.first.get().saturating_sub(radius).max(1),
                            r.last.get().saturating_add(radius).min(self.line_count),
                        )
                    })
                    .collect(),
            ),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Skip {
    Pruned,
    TooLarge,
    InvalidText,
    RegexLine,
    Unreadable,
    GuardedRead,
    SourceChanged,
}

#[derive(Debug)]
pub(crate) struct Diagnostic {
    pub key: RelativeKey,
    pub reason: Skip,
    pub detail: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Progress {
    pub examined: usize,
    pub candidates: usize,
    pub matching_files: usize,
    pub skipped: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Caps {
    pub candidates: bool,
    pub total_bytes: bool,
    pub result_rows: bool,
}

#[derive(Debug)]
pub(crate) struct Results {
    pub revision: Revision,
    pub rows: Vec<FileMatch>,
    pub progress: Progress,
    pub diagnostics: Vec<Diagnostic>,
    pub discovery_complete: bool,
    pub capped: bool,
    pub caps: Caps,
    /// Bytes charged against this request's total-byte ceiling. Read failures
    /// charge the same conservative amount used by the existing budget.
    pub budget_bytes: usize,
    /// Retained independently of bounded diagnostics so the headless adapter
    /// cannot mistake a changed source for an accepted partial search.
    pub source_mutation: Option<source_read::SourceMutation>,
    pub interrupted: bool,
    pub single_file_retry: bool,
    pub error: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    #[default]
    Relevance,
    Filename,
    Path,
    Count,
    Size,
}

impl Results {
    pub fn complete(&self) -> bool {
        self.discovery_complete
            && !self.capped
            && !self.interrupted
            && self.progress.skipped == 0
            && self.source_mutation.is_none()
            && self.error.is_none()
    }

    pub fn sort(&mut self, sort: Sort) {
        self.rows.sort_unstable_by(|a, b| {
            let order = match sort {
                Sort::Relevance => (b.declarations, b.exact_name, b.matched_terms, b.match_count)
                    .cmp(&(a.declarations, a.exact_name, a.matched_terms, a.match_count)),
                Sort::Filename => a
                    .key
                    .as_path()
                    .file_name()
                    .cmp(&b.key.as_path().file_name()),
                Sort::Path => std::cmp::Ordering::Equal,
                Sort::Count => b.match_count.cmp(&a.match_count),
                Sort::Size => b.bytes.cmp(&a.bytes),
            };
            order.then_with(|| a.key.cmp(&b.key))
        });
    }

    fn skip(&mut self, key: RelativeKey, reason: Skip, detail: Option<String>) {
        self.progress.skipped += 1;
        if self.diagnostics.len() < DIAGNOSTIC_LIMIT {
            self.diagnostics.push(Diagnostic {
                key,
                reason,
                detail,
            });
        }
    }
}

fn occurrence(text: &str, hit: Range<usize>, line: Option<usize>, base: usize) -> Occurrence {
    let mut start = hit.start.saturating_sub(48);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (start + SNIPPET_LIMIT).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Occurrence {
        declaration: None,
        line,
        source: line.map(|_| base + hit.start..base + hit.end),
        snippet: text[start..end].to_owned(),
        highlight: hit.start - start..hit.end.min(end) - start,
    }
}

impl Matcher {
    fn path_text<'a>(&self, key: &'a RelativeKey) -> Option<&'a str> {
        let path = key.as_path();
        if self.mode == Mode::Filename {
            path.file_name()?.to_str()
        } else {
            path.to_str()
        }
    }

    // Keep the modulo checks compatible with the existing Rust 1.82-era
    // standard-library API surface instead of requiring usize::is_multiple_of.
    #[allow(clippy::manual_is_multiple_of)]
    fn matches(
        &self,
        entry: &Entry,
        source: source_read::Source,
        cancel: &Cancellation,
        syntax_budget: &mut usize,
    ) -> io::Result<Option<FileMatch>> {
        let path = entry.key.as_path();
        let name = path.file_name().and_then(|name| name.to_str());
        let content = !matches!(self.mode, Mode::Filename | Mode::Path);
        let text = if content {
            std::str::from_utf8(&source.bytes)
                .ok()
                .filter(|text| !text.contains('\0'))
        } else {
            self.path_text(&entry.key)
        }
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "source or path is not searchable UTF-8 text",
            )
        })?;
        if self.mode == Mode::Symbol && !self.patterns[0].is_match(text) {
            return Ok(None);
        }
        let mut row = FileMatch {
            declarations: 0,
            symbol_label: None,
            hit_lines: Vec::new(),
            line_count: 0,
            excerpt_capped: false,
            language: language_for_path(path),
            key: entry.key.clone(),
            bytes: source.size,
            admitted: entry.state == EntryState::Admitted,
            match_count: 0,
            occurrences: Vec::new(),
            fingerprint: None,
            matched_terms: 0,
            exact_name: name
                .zip(self.exact_name.as_ref())
                .is_some_and(|(name, regex)| regex.is_match(name)),
        };
        let declarations = if self.mode == Mode::Symbol {
            match if row.language != Some(LanguageKind::Rust) {
                Err("Unsupported language; text fallback")
            } else if text.len() > *syntax_budget {
                Err("Query syntax budget exhausted; text fallback")
            } else {
                if text.len() <= rust_syntax::LIMIT {
                    *syntax_budget -= text.len();
                }
                rust_syntax::declarations(text)
            } {
                Ok(declarations) => {
                    row.symbol_label = Some(
                        "Rust declarations and textual identifier hits (not resolved references)",
                    );
                    declarations
                }
                Err(label) => {
                    row.symbol_label = Some(label);
                    Default::default()
                }
            }
        } else {
            Default::default()
        };
        let mut seen = 0u32;
        let mut record = |text: &str, hit: Range<usize>, line: Option<usize>, base| {
            row.match_count += 1;
            let declaration = declarations.get(&(base + hit.start)).copied();
            row.declarations += usize::from(declaration.is_some());
            if row.occurrences.len() < OCCURRENCE_LIMIT {
                let mut hit = occurrence(text, hit, line, base);
                hit.declaration = declaration;
                row.occurrences.push(hit);
            }
            if let Some(line) = line {
                if let Some(last) = row
                    .hit_lines
                    .last_mut()
                    .filter(|last| line <= last.last.get() + 1)
                {
                    last.last = source_span::range(line, line).last;
                } else if row.hit_lines.len() < 256 {
                    row.hit_lines.push(source_span::range(line, line));
                } else {
                    row.excerpt_capped = true;
                }
            }
        };
        let mut visits = 0usize;
        let mut visit = |text: &str, line, base| -> io::Result<()> {
            cancel.check()?;
            // Arbitrary regex iteration can rescan suffixes; bound that work
            // separately from the file byte limit. Never report this as no hit.
            if self.mode == Mode::Regex && text.len() > 8 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "regex line exceeds 8192 bytes",
                ));
            }
            if let [pattern] = self.patterns.as_slice() {
                for hit in pattern.find_iter(text) {
                    if visits % 256 == 0 {
                        cancel.check()?;
                    }
                    visits += 1;
                    seen = 1;
                    record(text, hit.range(), line, base);
                }
                return Ok(());
            }
            // Merge sorted matches across terms and count each identical span once.
            let mut iterators: Vec<_> = self
                .patterns
                .iter()
                .map(|regex| regex.find_iter(text))
                .collect();
            let mut next: Vec<_> = iterators.iter_mut().map(Iterator::next).collect();
            while let Some(hit) = next
                .iter()
                .flatten()
                .min_by_key(|m| (m.start(), m.end()))
                .copied()
            {
                if visits % 256 == 0 {
                    cancel.check()?;
                }
                for (index, next) in next.iter_mut().enumerate() {
                    if *next == Some(hit) {
                        seen |= 1 << index;
                        *next = iterators[index].next();
                    }
                }
                visits += 1;
                record(text, hit.range(), line, base);
            }
            Ok(())
        };
        let mut line_count = 0;
        if content {
            for (index, bytes, raw) in source_span::lines(text) {
                let line = raw
                    .strip_suffix('\n')
                    .map_or(raw, |line| line.strip_suffix('\r').unwrap_or(line));
                visit(line, Some(index), bytes.start)?;
                line_count = index;
            }
        } else {
            visit(text, None, 0)?;
        }
        row.line_count = line_count;
        row.matched_terms = seen.count_ones() as usize;
        if row.match_count == 0
            || (self.mode == Mode::AllTerms && row.matched_terms != self.patterns.len())
        {
            return Ok(None);
        }
        if content {
            cancel.check()?;
            row.fingerprint = Some(fingerprint(source.bytes.as_slice())?);
        }
        Ok(Some(row))
    }
}

pub(crate) fn run(
    request: Request,
    cancel: &Cancellation,
    notify: impl FnMut(Progress) + Send,
) -> Results {
    if request.matcher.mode != Mode::Symbol {
        return run_inner(request, cancel, notify);
    }
    // Span locations retain source in proc-macro2's thread-local map. End the
    // parser thread with this query rather than retaining files across queries.
    let revision = request.revision;
    std::thread::scope(|scope| {
        match std::thread::Builder::new()
            .name("context-symbol-search".into())
            .stack_size(16 * 1024 * 1024)
            .spawn_scoped(scope, move || run_inner(request, cancel, notify))
        {
            Ok(job) => job.join().expect("symbol search worker panicked"),
            Err(error) => Results {
                revision,
                rows: Vec::new(),
                progress: Progress::default(),
                diagnostics: Vec::new(),
                discovery_complete: false,
                capped: false,
                caps: Caps::default(),
                budget_bytes: 0,
                source_mutation: None,
                interrupted: false,
                single_file_retry: false,
                error: Some(format!("Could not start symbol search: {error}")),
            },
        }
    })
}

// Keep the modulo checkpoint compatible with the existing Rust 1.82-era API
// surface instead of requiring usize::is_multiple_of.
#[allow(clippy::manual_is_multiple_of)]
fn run_inner(request: Request, cancel: &Cancellation, mut notify: impl FnMut(Progress)) -> Results {
    let mut result = Results {
        revision: request.revision,
        rows: Vec::new(),
        progress: Progress {
            candidates: request.entries.len(),
            ..Progress::default()
        },
        diagnostics: Vec::new(),
        discovery_complete: request.discovery_complete,
        capped: request.candidates_capped,
        caps: Caps {
            candidates: request.candidates_capped,
            ..Caps::default()
        },
        budget_bytes: 0,
        source_mutation: None,
        interrupted: false,
        single_file_retry: request.retry,
        error: None,
    };
    let guard = match source_read::Guard::capture(&request.root, cancel) {
        Ok(guard) => guard,
        Err(error) => {
            result.error = Some(format!("Cannot validate search root: {error}"));
            result.interrupted = cancel.check().is_err();
            return result;
        }
    };
    let artifacts = match &request.artifact_snapshot {
        Some(artifacts) => artifacts.clone(),
        None => match Artifacts::load(&request.artifacts, &request.root.path, cancel) {
            Ok(artifacts) => artifacts,
            Err(error) => {
                result.error = Some(format!("Cannot validate artifact exclusions: {error}"));
                result.interrupted = cancel.check().is_err();
                return result;
            }
        },
    };
    let mut bytes_left = request.limits.total_bytes.min(TOTAL_LIMIT);
    let result_limit = request.limits.result_rows.min(RESULT_LIMIT);
    let mut syntax_budget = SYNTAX_TOTAL_LIMIT;
    for entry in request.entries {
        if cancel.check().is_err() {
            result.interrupted = true;
            break;
        }
        if result.progress.examined % 64 == 0 {
            notify(result.progress);
        }
        result.progress.examined += 1;
        if matches!(entry.state, EntryState::Pruned | EntryState::Unreadable) {
            let reason = if entry.state == EntryState::Pruned {
                Skip::Pruned
            } else {
                Skip::Unreadable
            };
            result.skip(entry.key, reason, None);
            continue;
        }
        let content = !matches!(request.matcher.mode, Mode::Filename | Mode::Path);
        if !content {
            let Some(text) = request.matcher.path_text(&entry.key) else {
                result.skip(
                    entry.key,
                    Skip::InvalidText,
                    Some("path is not UTF-8".into()),
                );
                continue;
            };
            if !request.matcher.patterns[0].is_match(text) {
                continue;
            }
        }
        let limit = if request.retry {
            RETRY_LIMIT
        } else {
            FILE_LIMIT
        };
        let required = entry.bytes.unwrap_or(limit as u64).min(limit as u64) as usize + 1;
        if required > bytes_left {
            result.capped = true;
            result.caps.total_bytes = true;
            result.progress.examined -= 1;
            break;
        }
        let source = guard.read(&entry, limit, content, Some(&artifacts), cancel);
        let charged = source.as_ref().map_or(required, |source| source.read_bytes);
        bytes_left = bytes_left.saturating_sub(charged);
        result.budget_bytes = result.budget_bytes.saturating_add(charged);
        let outcome = match source {
            Ok(source) if !source.truncated => {
                request
                    .matcher
                    .matches(&entry, source, cancel, &mut syntax_budget)
            }
            Ok(_) => {
                result.skip(entry.key, Skip::TooLarge, None);
                continue;
            }
            Err(source_read::ReadError::SourceChanged(mutation)) => {
                result
                    .source_mutation
                    .get_or_insert_with(|| mutation.clone());
                result.skip(entry.key, Skip::SourceChanged, Some(mutation.to_string()));
                continue;
            }
            Err(source_read::ReadError::Io(error)) => {
                if cancel.check().is_err() {
                    result.interrupted = true;
                    break;
                }
                result.skip(entry.key, Skip::GuardedRead, Some(error.to_string()));
                continue;
            }
        };
        match outcome {
            Ok(Some(row)) => {
                result.progress.matching_files += 1;
                if result.rows.len() == result_limit {
                    result.capped = true;
                    result.caps.result_rows = true;
                    break;
                }
                result.rows.push(row);
            }
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                result.skip(entry.key, Skip::InvalidText, Some(error.to_string()))
            }
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                result.skip(entry.key, Skip::RegexLine, Some(error.to_string()))
            }
            Err(error) => {
                if cancel.check().is_err() {
                    result.interrupted = true;
                    break;
                }
                result.skip(entry.key, Skip::GuardedRead, Some(error.to_string()));
            }
        }
    }
    result.interrupted |= cancel.check().is_err();
    result.sort(Sort::Relevance);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::tests::write, file_ops::FOOTER, publication::DirectoryChain};
    use std::{fs, path::Path};

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    fn entry(name: &str, contents: &str, dir: &Path) -> Entry {
        write(dir, name, contents);
        let metadata = fs::metadata(dir.join(name)).unwrap();
        Entry {
            key: key(name),
            kind: EntryKind::File,
            state: EntryState::Admitted,
            reason: Reason::Ordinary,
            bytes: Some(metadata.len()),
            modified: metadata.modified().ok(),
            identity: None,
            detection: Default::default(),
        }
    }

    fn setup(dir: &Path, mode: Mode, text: &str, entries: Vec<Entry>) -> Request {
        let path = dir.canonicalize().unwrap();
        let identity = DirectoryChain::capture(&path).unwrap().leaf();
        Request {
            revision: Revision {
                root: identity,
                catalog: 1,
                project: 1,
                query: 1,
                selection: None,
            },
            root: ResolvedRoot { path, identity },
            entries,
            artifacts: vec![],
            artifact_snapshot: None,
            discovery_complete: true,
            candidates_capped: false,
            retry: false,
            limits: Limits::default(),
            matcher: Query {
                mode,
                text: text.into(),
                ..Query::default()
            }
            .compile()
            .unwrap()
            .unwrap(),
        }
    }

    #[test]
    fn content_phrase_regex_and_terms_preserve_original_coordinates() {
        let dir = tempfile::tempdir().unwrap();
        let text = "prior\r\né Needle here\r\nlast kiwi\nxneedle\n";
        let file = entry("src/doc.rs", text, dir.path());
        for (mode, query, count) in [
            (Mode::Content, "needle here", 1),
            (Mode::Phrase, "Needle here", 1),
            (Mode::Regex, r"needl[e] here", 1),
            (Mode::AllTerms, "needle kiwi needle", 3),
            (Mode::AnyTerm, "needle absent", 2),
        ] {
            let request = setup(dir.path(), mode, query, vec![file.clone()]);
            let result = run(request, &Cancellation::default(), |_| {});
            assert!(result.complete(), "{result:?}");
            let row = &result.rows[0];
            let hit = &row.occurrences[0];
            assert_eq!(row.match_count, count);
            assert_eq!(hit.line, Some(2));
            let expected = if matches!(mode, Mode::AllTerms | Mode::AnyTerm) {
                "Needle"
            } else {
                "Needle here"
            };
            assert_eq!(&hit.snippet[hit.highlight.clone()], expected);
            assert_eq!(&text[hit.source.clone().unwrap()], expected);
            assert_eq!(hit.source.as_ref().unwrap().start, "prior\r\né ".len());
            assert_eq!(row.fingerprint, Some(fingerprint(text.as_bytes()).unwrap()));
        }
        for (mode, query) in [
            (Mode::AllTerms, "needle missing"),
            (Mode::Regex, r"(?s)here.*kiwi"),
        ] {
            assert!(run(
                setup(dir.path(), mode, query, vec![file.clone()]),
                &Cancellation::default(),
                |_| {}
            )
            .rows
            .is_empty());
        }
    }

    #[test]
    fn symbol_declarations_rank_above_text_and_label_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let rust = "const A: &str = r#\"fn needle() é\"#;\r\n\
                    mod m { macro_rules! demo { () => { fn needle() {} } } }\r\n\
                    mod n { fn é() {} fn needle() { needle(); } }\r\n\
                    struct needle;";
        let entries = vec![
            entry("a.txt", "needle needle needle", dir.path()),
            entry("b.rs", "fn needle(", dir.path()),
            entry("z.rs", rust, dir.path()),
        ];
        let result = run(
            setup(dir.path(), Mode::Symbol, "needle", entries),
            &Cancellation::default(),
            |_| {},
        );
        assert!(result.complete(), "{result:?}");
        let row = &result.rows[0];
        assert_eq!(row.key, key("z.rs"));
        assert_eq!(row.declarations, 2);
        assert_eq!(
            row.occurrences
                .iter()
                .map(|hit| hit.declaration)
                .collect::<Vec<_>>(),
            [None, None, Some("function"), None, Some("struct")]
        );
        let hit = &row.occurrences[2];
        assert_eq!(hit.line, Some(3));
        assert_eq!(&rust[hit.source.clone().unwrap()], "needle");
        assert_eq!(
            result.rows[1].symbol_label,
            Some("Unsupported language; text fallback")
        );
        assert_eq!(
            result.rows[2].symbol_label,
            Some("Rust parse failed; text fallback")
        );
    }

    #[test]
    fn excerpt_coordinates_include_hits_beyond_the_snippet_cap() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!("{}\r\nother\nhit\nlast hit", "hit ".repeat(32));
        let entries = vec![entry("a.rs", &text, dir.path())];
        let result = run(
            setup(dir.path(), Mode::Content, "hit", entries),
            &Cancellation::default(),
            |_| {},
        );
        let row = &result.rows[0];
        assert_eq!(row.occurrences.len(), OCCURRENCE_LIMIT);
        assert_eq!(
            row.excerpt(0),
            Ok(Coverage::Excerpts {
                revision: ContentRevision(fingerprint(text.as_bytes()).unwrap()),
                lines: vec![source_span::range(1, 1), source_span::range(3, 4)],
            })
        );
        assert_eq!(
            row.excerpt(20),
            Ok(Coverage::Excerpts {
                revision: ContentRevision(fingerprint(text.as_bytes()).unwrap()),
                lines: vec![source_span::range(1, 4)],
            })
        );
    }

    #[test]
    fn disjoint_excerpt_limit_does_not_silently_use_a_partial_set() {
        let dir = tempfile::tempdir().unwrap();
        let text = "hit\nother\n".repeat(257);
        let entries = vec![entry("a.rs", &text, dir.path())];
        let result = run(
            setup(dir.path(), Mode::Content, "hit", entries),
            &Cancellation::default(),
            |_| {},
        );
        assert!(result.complete());
        assert_eq!(result.rows[0].match_count, 257);
        assert!(result.rows[0]
            .excerpt(20)
            .unwrap_err()
            .contains("exact excerpt"));
    }

    #[test]
    fn symbol_raw_identifier_and_shebang_keep_original_byte_positions() {
        let dir = tempfile::tempdir().unwrap();
        let text = "\u{feff}#!/example-é\r\npub fn r#type() {}";
        let entries = vec![entry("a.rs", text, dir.path())];
        let result = run(
            setup(dir.path(), Mode::Symbol, "r#type", entries),
            &Cancellation::default(),
            |_| {},
        );
        let hit = &result.rows[0].occurrences[0];
        assert_eq!(hit.declaration, Some("function"));
        assert_eq!(hit.line, Some(2));
        assert_eq!(&text[hit.source.clone().unwrap()], "type");
    }

    #[test]
    fn unicode_options_empty_invalid_and_native_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = entry("nested/Café.data", "xé É élan é\n", dir.path());
        for (case_sensitive, count) in [(false, 2), (true, 1)] {
            let mut req = setup(dir.path(), Mode::Content, "é", vec![file.clone()]);
            req.matcher = Query {
                text: "é".into(),
                case_sensitive,
                whole_word: true,
                ..Query::default()
            }
            .compile()
            .unwrap()
            .unwrap();
            assert_eq!(
                run(req, &Cancellation::default(), |_| {}).rows[0].match_count,
                count
            );
        }
        for (mode, query) in [
            (Mode::Filename, "CAFÉ.data".into()),
            (Mode::Path, file.key.as_path().to_str().unwrap().to_owned()),
        ] {
            let result = run(
                setup(dir.path(), mode, &query, vec![file.clone()]),
                &Cancellation::default(),
                |_| {},
            );
            assert_eq!(result.rows[0].key, file.key);
            assert!(result.rows[0].occurrences[0].line.is_none());
            assert!(result.rows[0].occurrences[0].source.is_none());
            assert!(result.rows[0].fingerprint.is_none());
            if mode == Mode::Filename {
                assert!(result.rows[0].exact_name);
            }
        }
        assert!(Query {
            text: " [".into(),
            mode: Mode::Regex,
            ..Query::default()
        }
        .compile()
        .is_err());
        assert!(Query {
            text: " \t ".into(),
            ..Query::default()
        }
        .compile()
        .unwrap()
        .is_none());
    }

    #[test]
    fn scopes_filters_and_excluded_override_are_independent() {
        let dir = tempfile::tempdir().unwrap();
        let rust = entry("sub/test.RS", "x", dir.path());
        let no_ext = entry("README", "x", dir.path());
        let mut query = Query::default();
        assert!(query.includes(&no_ext, false));
        query.scope = Scope::Selected;
        assert!(!query.includes(&rust, false));
        assert!(query.includes(&rust, true));
        query.scope = Scope::Unselected;
        assert!(!query.includes(&rust, true));
        query.scope = Scope::Subtree(key("sub"));
        assert!(query.includes(&rust, false));
        assert!(!query.includes(&no_ext, false));
        query.scope = Scope::FileTypes(Types {
            languages: vec![LanguageKind::Rust],
            ..Types::default()
        });
        assert!(query.includes(&rust, false));
        assert!(!query.includes(&no_ext, false));
        query.scope = Scope::Project;
        query.types.extensions = vec![OsString::new()];
        assert!(query.includes(&no_ext, false));
        assert!(!query.includes(&rust, false));
        query.types.extensions.clear();
        let mut excluded = rust.clone();
        excluded.state = EntryState::Excluded;
        excluded.reason = Reason::Smart("fixture");
        assert!(!query.includes(&excluded, false));
        query.excluded = Some(Excluded::Keys(BTreeSet::from([rust.key.clone()])));
        assert!(query.includes(&excluded, false));
        excluded.reason = Reason::Artifact;
        assert!(!query.includes(&excluded, false));
        excluded.key = key("sub/missing");
        excluded.state = EntryState::Pruned;
        excluded.kind = EntryKind::Directory;
        assert!(!query.includes(&excluded, false));
        query.excluded = Some(Excluded::Subtree(key("sub")));
        assert!(query.includes(&excluded, false));
        excluded.key = key("sub/.env");
        excluded.kind = EntryKind::File;
        excluded.state = EntryState::Admitted;
        assert!(!query.includes(&excluded, false));
    }

    #[test]
    fn skips_are_partial_larger_retry_is_bounded_and_snippets_are_limited() {
        let dir = tempfile::tempdir().unwrap();
        let large = entry("big.txt", &"hit\n".repeat(FILE_LIMIT / 4 + 1), dir.path());
        let binary = entry("bin", "\0hit", dir.path());
        let mut pruned = binary.clone();
        pruned.key = key("unsearched");
        pruned.kind = EntryKind::Directory;
        pruned.state = EntryState::Pruned;
        let result = run(
            setup(
                dir.path(),
                Mode::Content,
                "hit",
                vec![large.clone(), binary, pruned],
            ),
            &Cancellation::default(),
            |_| {},
        );
        assert!(!result.complete());
        assert!(result.rows.is_empty());
        assert_eq!(
            result
                .diagnostics
                .iter()
                .map(|d| d.reason)
                .collect::<Vec<_>>(),
            [Skip::TooLarge, Skip::InvalidText, Skip::Pruned]
        );
        let mut retry = setup(dir.path(), Mode::Content, "hit", vec![large]);
        retry.retry = true;
        let result = run(retry, &Cancellation::default(), |_| {});
        assert!(result.complete());
        assert!(result.single_file_retry);
        assert_eq!(result.rows[0].match_count, FILE_LIMIT / 4 + 1);
        assert_eq!(result.rows[0].occurrences.len(), OCCURRENCE_LIMIT);
    }

    #[test]
    fn guard_rejects_wrapper_hard_link_and_changed_source_and_checks_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let wrapper = entry("wrapper.txt", FOOTER, dir.path());
        let changed = entry("changed.txt", "old", dir.path());
        write(dir.path(), "changed.txt", "changed source");
        let valid = entry("valid.txt", "valid source", dir.path());
        let artifact = entry("out.txt", "ordinary bytes", dir.path());
        let alias = dir.path().join("alias.txt");
        fs::hard_link(dir.path().join("out.txt"), &alias).unwrap();
        let mut linked = artifact.clone();
        linked.key = key("alias.txt");
        let mut request = setup(
            dir.path(),
            Mode::Filename,
            ".txt",
            vec![wrapper, changed, linked, valid.clone()],
        );
        request.artifacts.push(artifact.key.as_path().to_owned());
        let result = run(request, &Cancellation::default(), |_| {});
        assert_eq!(
            result
                .rows
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            std::slice::from_ref(&valid.key)
        );
        assert!(!result.complete());
        assert_eq!(result.progress.skipped, 3);
        let mutation = result.source_mutation.as_ref().unwrap();
        assert_eq!(mutation.key, key("changed.txt"));
        assert_eq!(mutation.phase, source_read::MutationPhase::SinceDiscovery);
        assert_eq!(result.diagnostics[1].reason, Skip::SourceChanged);
        for (diagnostic, expected) in result.diagnostics.iter().zip([
            "wrapper artifact",
            "changed since discovery",
            "artifact alias",
        ]) {
            assert!(
                diagnostic.detail.as_ref().unwrap().contains(expected),
                "{diagnostic:?}"
            );
        }
        let source = entry("source.txt", "match", dir.path());
        let token = Cancellation::default();
        let result = run(
            setup(dir.path(), Mode::Content, "match", vec![source]),
            &token,
            |_| token.cancel(),
        );
        assert!(result.interrupted);
        assert!(!result.complete());
        assert!(result.rows.is_empty());
    }

    #[test]
    fn sorts_have_native_path_tie_breaker_and_caps_are_not_complete() {
        let dir = tempfile::tempdir().unwrap();
        let one = entry("z/other.txt", "hit\n", dir.path());
        let two = entry("two/hit", "hit hit\n", dir.path());
        let three = entry("a/hit", "hit hit\n", dir.path());
        let mut request = setup(dir.path(), Mode::Content, "hit", vec![one, two, three]);
        for i in 0..DIAGNOSTIC_LIMIT + 3 {
            let mut pruned = request.entries[0].clone();
            pruned.key = key(&format!("pruned-{i}"));
            pruned.kind = EntryKind::Directory;
            pruned.state = EntryState::Pruned;
            request.entries.push(pruned);
        }
        request.candidates_capped = true;
        let mut result = run(request, &Cancellation::default(), |_| {});
        assert!(!result.complete());
        assert!(result.capped);
        assert!(result.caps.candidates);
        assert!(!result.caps.total_bytes && !result.caps.result_rows);
        assert_eq!(result.progress.skipped, DIAGNOSTIC_LIMIT + 3);
        assert_eq!(result.diagnostics.len(), DIAGNOSTIC_LIMIT);
        for sort in [
            Sort::Path,
            Sort::Filename,
            Sort::Count,
            Sort::Size,
            Sort::Relevance,
        ] {
            result.sort(sort);
            let paths = result
                .rows
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>();
            assert_eq!(paths, [key("a/hit"), key("two/hit"), key("z/other.txt")]);
        }
    }

    #[test]
    fn byte_and_result_row_ceilings_are_distinguished() {
        let dir = tempfile::tempdir().unwrap();
        let source = entry("hit.rs", "needle\n", dir.path());

        let mut byte_limited = setup(dir.path(), Mode::Content, "needle", vec![source.clone()]);
        byte_limited.limits.total_bytes = 0;
        let result = run(byte_limited, &Cancellation::default(), |_| {});
        assert!(result.capped && !result.complete());
        assert_eq!(
            result.caps,
            Caps {
                candidates: false,
                total_bytes: true,
                result_rows: false,
            }
        );
        assert!(result.rows.is_empty());
        assert_eq!(result.budget_bytes, 0);

        let mut row_limited = setup(dir.path(), Mode::Content, "needle", vec![source]);
        row_limited.limits.result_rows = 0;
        let result = run(row_limited, &Cancellation::default(), |_| {});
        assert!(result.capped && !result.complete());
        assert_eq!(
            result.caps,
            Caps {
                candidates: false,
                total_bytes: false,
                result_rows: true,
            }
        );
        assert!(result.rows.is_empty());
        assert_eq!(result.progress.matching_files, 1);
    }

    #[test]
    fn ai_text_prefix_blocks_even_oversized_stale_artifact_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let artifact = entry(
            "export.rs",
            &format!(
                "{}{}",
                crate::ai_text::MARKER,
                "keyword\n".repeat(FILE_LIMIT / 8)
            ),
            dir.path(),
        );
        for (mode, query) in [(Mode::Filename, "export"), (Mode::Content, "keyword")] {
            let request = setup(dir.path(), mode, query, vec![artifact.clone()]);
            let result = run(request, &Cancellation::default(), |_| {});
            assert!(result.rows.is_empty());
            assert_eq!(
                result.diagnostics[0].detail.as_deref(),
                Some("wrapper artifact")
            );
        }
    }

    #[test]
    fn oversized_name_probe_requires_footer_evidence_and_blocks_known_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let padding = "x".repeat(FILE_LIMIT + 32);
        let xml = entry(
            "large.xml",
            &format!("<root>\n{padding}\n</root>"),
            dir.path(),
        );
        let markdown = entry(
            "large.md",
            &format!("* first item\n{padding}\n"),
            dir.path(),
        );
        let wrapper_text = format!("<a.rs>\n{padding}\n</a.rs>\n\n{FOOTER}");
        assert!(crate::file_ops::verified_wrapper(wrapper_text.as_bytes()));
        let wrapper = entry("large-wrapper.txt", &wrapper_text, dir.path());
        let instructions = "z".repeat(16 * 1024);
        let long_tail_text =
            format!("{wrapper_text}\n[Additional Commands]\n\n{instructions}\n\n\n");
        assert!(crate::file_ops::verified_wrapper(long_tail_text.as_bytes()));
        let long_tail = entry("large-known-output.txt", &long_tail_text, dir.path());
        let mut request = setup(
            dir.path(),
            Mode::Filename,
            "large",
            vec![xml, markdown, wrapper.clone(), long_tail.clone()],
        );
        request.artifacts.push(long_tail.key.as_path().to_owned());
        let result = run(request, &Cancellation::default(), |_| {});
        assert_eq!(
            result
                .rows
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            [key("large.md"), key("large.xml")]
        );
        assert_eq!(result.diagnostics[0].key, wrapper.key);
        assert_eq!(result.diagnostics[0].reason, Skip::TooLarge);
        assert_eq!(result.diagnostics[1].reason, Skip::GuardedRead);
        let mut retry = setup(dir.path(), Mode::Filename, "large", vec![wrapper]);
        retry.retry = true;
        let result = run(retry, &Cancellation::default(), |_| {});
        assert!(result.rows.is_empty());
        assert_eq!(
            result.diagnostics[0].detail.as_deref(),
            Some("wrapper artifact")
        );
    }
}
