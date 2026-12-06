//! Bounded, guarded, read-only source previews for the native GUI.
use crate::{
    app_job::Job,
    catalog::{Entry, EntryKind, EntryState, ResolvedRoot},
    context::{Cancellation, RelativeKey},
    publication::{fingerprint, Fingerprint, Identity},
    source_read,
};
use std::{
    io::{self, Error, ErrorKind},
    ops::Range,
    path::Path,
    sync::Arc,
};

pub(crate) const MAX_PREVIEW_BYTES: usize = source_read::DEFAULT_SOURCE_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HighlightKind {
    Keyword,
    String,
    Comment,
    Number,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HighlightSpan {
    pub range: Range<usize>,
    pub kind: HighlightKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreviewRevision {
    pub root: Identity,
    pub project_epoch: u64,
    pub catalog_epoch: u64,
    pub target_revision: u64,
    pub key: RelativeKey,
}

#[derive(Debug)]
pub(crate) struct PreviewDocument {
    pub revision: PreviewRevision,
    pub text: String,
    pub source_bytes: u64,
    pub preview_bytes: usize,
    pub truncated: bool,
    pub line_count: usize,
    pub highlights: Vec<HighlightSpan>,
    digest: Option<Fingerprint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchLine {
    pub line: usize,
    pub digest: Fingerprint,
}

pub(crate) struct PreviewJob {
    pub revision: PreviewRevision,
    work: Job<io::Result<PreviewDocument>>,
}

impl PreviewJob {
    pub fn start(
        root: ResolvedRoot,
        entry: Entry,
        revision: PreviewRevision,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        if revision.root != root.identity
            || revision.key != entry.key
            || entry.kind != EntryKind::File
            || entry.state != EntryState::Admitted
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "preview request no longer matches an eligible catalog file",
            ));
        }
        let request_revision = revision.clone();
        let work = Job::start(wake, move |cancel| {
            read_preview(&root, &entry, request_revision, cancel)
        })?;
        Ok(Self { revision, work })
    }

    pub fn cancel(&self) {
        self.work.cancel.cancel();
    }

    fn poll(&self) -> Option<io::Result<PreviewDocument>> {
        self.work
            .poll()
            .map(|result| result.and_then(|inner| inner))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewLoadStatus {
    #[default]
    Empty,
    Waiting,
    Loading,
    Ready,
    Unavailable,
    Failed,
}

/// State is keyed by the stable native tree key, but the asynchronous response
/// is accepted only for its exact root/catalog/target revision.
#[derive(Default)]
pub(crate) struct PreviewState {
    pub selected_key: Option<RelativeKey>,
    pub document: Option<PreviewDocument>,
    pub status: PreviewLoadStatus,
    pub issue: Option<String>,
    pub pending_line: Option<usize>,
    pub pending_line_key: Option<RelativeKey>,
    search_jump: Option<(RelativeKey, SearchLine)>,
    pub line_input: String,
    pub jump_notice: Option<String>,
    pub copy_status: Option<String>,
    revision: Option<PreviewRevision>,
    sequence: u64,
    active_job: Option<PreviewJob>,
    project_epoch: Option<u64>,
    catalog_epoch: Option<u64>,
    root_identity: Option<Identity>,
}

impl PreviewState {
    // These independently revisioned snapshot inputs stay explicit so callers
    // cannot accidentally pass a mixed or stale preview context as one bundle.
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        root: Option<&ResolvedRoot>,
        project_epoch: u64,
        catalog_epoch: u64,
        focused_key: Option<RelativeKey>,
        entry: Option<&Entry>,
        scanning: bool,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        let Some(root) = root else {
            self.clear();
            return;
        };

        let changed_project =
            self.project_epoch != Some(project_epoch) || self.root_identity != Some(root.identity);
        if changed_project {
            self.cancel_active();
            self.selected_key = None;
            self.document = None;
            self.revision = None;
            self.issue = None;
            self.status = PreviewLoadStatus::Empty;
            self.pending_line = None;
            self.pending_line_key = None;
            self.search_jump = None;
            self.line_input.clear();
            self.jump_notice = None;
            self.copy_status = None;
            self.project_epoch = Some(project_epoch);
            self.root_identity = Some(root.identity);
            self.catalog_epoch = Some(catalog_epoch);
        }

        if let Some(key) = focused_key {
            if self.selected_key.as_ref() != Some(&key) {
                self.selected_key = Some(key);
                self.reset_content();
            }
        }
        let Some(key) = self.selected_key.clone() else {
            return;
        };

        if self.catalog_epoch != Some(catalog_epoch) {
            self.catalog_epoch = Some(catalog_epoch);
            self.reset_content();
        }

        let target_changed = self.revision.as_ref().is_none_or(|revision| {
            revision.root != root.identity
                || revision.project_epoch != project_epoch
                || revision.catalog_epoch != catalog_epoch
                || revision.key != key
        });
        if target_changed {
            self.reset_content();
            self.sequence = self.sequence.saturating_add(1);
            self.revision = Some(PreviewRevision {
                root: root.identity,
                project_epoch,
                catalog_epoch,
                target_revision: self.sequence,
                key: key.clone(),
            });
        }

        let Some(entry) = entry.filter(|entry| entry.key == key) else {
            self.cancel_active();
            self.document = None;
            self.status = if scanning {
                self.issue = Some("Waiting for discovery to revalidate this preview.".into());
                PreviewLoadStatus::Waiting
            } else {
                self.issue = Some("This path is no longer present in the current catalog.".into());
                PreviewLoadStatus::Unavailable
            };
            return;
        };
        if entry.kind != EntryKind::File || entry.state != EntryState::Admitted {
            self.cancel_active();
            self.document = None;
            self.status = PreviewLoadStatus::Unavailable;
            self.issue = Some(format!(
                "Source preview is unavailable: {} — {}.",
                entry_state_label(entry.state),
                reason_label(&entry.reason)
            ));
            return;
        }

        if let Some(job) = &self.active_job {
            if self.revision.as_ref() == Some(&job.revision) {
                self.status = PreviewLoadStatus::Loading;
            } else {
                self.status = PreviewLoadStatus::Waiting;
                self.issue = Some(
                    "Waiting for the previous bounded preview read to stop before loading this target."
                        .into(),
                );
            }
            return;
        }
        match self.status {
            PreviewLoadStatus::Ready
            | PreviewLoadStatus::Failed
            | PreviewLoadStatus::Unavailable => return,
            PreviewLoadStatus::Empty | PreviewLoadStatus::Waiting | PreviewLoadStatus::Loading => {}
        }

        let Some(revision) = self.revision.clone() else {
            return;
        };
        self.issue = None;
        self.status = PreviewLoadStatus::Loading;
        match PreviewJob::start(root.clone(), entry.clone(), revision, wake) {
            Ok(job) => self.active_job = Some(job),
            Err(error) => {
                self.status = PreviewLoadStatus::Failed;
                self.issue = Some(format!("Could not start source preview: {error}"));
            }
        }
    }

    pub fn poll(&mut self) {
        let result = self.active_job.as_ref().and_then(PreviewJob::poll);
        let Some(result) = result else {
            return;
        };
        let Some(job) = self.active_job.take() else {
            return;
        };
        if self.revision.as_ref() != Some(&job.revision) {
            if self.status == PreviewLoadStatus::Waiting {
                self.status = PreviewLoadStatus::Empty;
                self.issue = None;
            }
            return;
        }
        self.apply_result(job.revision, result);
    }

    pub fn retry(&mut self) {
        if self.selected_key.is_some() {
            self.sequence = self.sequence.saturating_add(1);
            if let Some(revision) = &mut self.revision {
                revision.target_revision = self.sequence;
            }
            self.reset_content();
        }
    }

    pub fn request_search_jump(&mut self, key: RelativeKey, hit: Option<SearchLine>) {
        self.pending_line = None;
        self.pending_line_key = None;
        self.line_input.clear();
        self.jump_notice = None;
        self.search_jump = None;
        if let Some(hit) = hit {
            if self.selected_key.as_ref() == Some(&key) {
                // Cached and in-flight reads can predate activation.
                self.retry();
            }
            self.search_jump = Some((key, hit));
        }
    }

    pub fn clear(&mut self) {
        self.cancel_active();
        self.selected_key = None;
        self.document = None;
        self.status = PreviewLoadStatus::Empty;
        self.issue = None;
        self.revision = None;
        self.project_epoch = None;
        self.catalog_epoch = None;
        self.root_identity = None;
        self.pending_line = None;
        self.pending_line_key = None;
        self.search_jump = None;
        self.line_input.clear();
        self.jump_notice = None;
        self.copy_status = None;
    }

    fn cancel_active(&mut self) {
        if let Some(job) = &self.active_job {
            job.cancel();
        }
    }

    fn reset_content(&mut self) {
        self.cancel_active();
        self.document = None;
        self.issue = None;
        self.status = PreviewLoadStatus::Empty;
        self.line_input.clear();
        self.jump_notice = None;
        self.copy_status = None;
        if self
            .pending_line_key
            .as_ref()
            .is_some_and(|key| Some(key) != self.selected_key.as_ref())
        {
            self.pending_line = None;
            self.pending_line_key = None;
        }
        if self
            .search_jump
            .as_ref()
            .is_some_and(|(key, _)| Some(key) != self.selected_key.as_ref())
        {
            self.search_jump = None;
        }
    }

    fn apply_result(
        &mut self,
        revision: PreviewRevision,
        result: io::Result<PreviewDocument>,
    ) -> bool {
        if self.revision.as_ref() != Some(&revision) {
            return false;
        }
        match result {
            Ok(document) if document.revision == revision => {
                if let Some((key, hit)) = self
                    .search_jump
                    .take()
                    .filter(|(key, _)| key == &revision.key)
                {
                    match document.digest {
                        Some(digest) if digest == hit.digest && (1..=document.line_count).contains(&hit.line) => {
                            self.pending_line = Some(hit.line);
                            self.pending_line_key = Some(key);
                        }
                        None => self.jump_notice = Some("Search jump unavailable: the bounded preview does not contain the complete source needed to verify this hit. You can inspect the loaded prefix or use Go to line manually.".into()),
                        _ => self.jump_notice = Some("Search hit is stale: the preview does not match the searched source. Refresh and rerun the search.".into()),
                    }
                }
                if self.pending_line_key.as_ref() == Some(&document.revision.key) {
                    if let Some(line) = self.pending_line {
                        self.line_input = line.to_string();
                    }
                } else if self.line_input.is_empty() && document.line_count > 0 {
                    self.line_input = "1".into();
                }
                self.document = Some(document);
                self.status = PreviewLoadStatus::Ready;
                self.issue = None;
            }
            Ok(_) => {
                self.document = None;
                self.status = PreviewLoadStatus::Failed;
                self.issue = Some("Preview response revision did not match its request.".into());
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {
                self.document = None;
                self.status = PreviewLoadStatus::Empty;
                self.issue = None;
            }
            Err(error) => {
                if self.search_jump.take().is_some() {
                    self.jump_notice = Some("Search jump unavailable: the source could not be revalidated. Refresh and rerun the search.".into());
                }
                self.document = None;
                self.status = PreviewLoadStatus::Failed;
                self.issue = Some(format!(
                    "Could not read source preview for {}: {error}",
                    revision.key.as_path().display()
                ));
            }
        }
        true
    }
}

fn read_preview(
    root: &ResolvedRoot,
    entry: &Entry,
    revision: PreviewRevision,
    cancel: &Cancellation,
) -> io::Result<PreviewDocument> {
    let source = source_read::Guard::capture(root, cancel)?.read(
        entry,
        MAX_PREVIEW_BYTES,
        true,
        None,
        cancel,
    )?;
    let truncated = source.truncated;
    let source_bytes = source.size;
    let digest = if !truncated && source.bytes.len() as u64 == source_bytes {
        Some(fingerprint(source.bytes.as_slice())?)
    } else {
        None
    };
    let text = decode_preview(source.bytes, truncated)?;
    let line_count = text.lines().count();
    let preview_bytes = text.len();
    let highlights = highlight_spans(&text, entry.key.as_path());
    Ok(PreviewDocument {
        revision,
        text,
        source_bytes,
        preview_bytes,
        truncated,
        line_count,
        highlights,
        digest,
    })
}

fn decode_preview(bytes: Vec<u8>, truncated: bool) -> io::Result<String> {
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(error) => {
            let utf8 = error.utf8_error();
            if truncated && utf8.error_len().is_none() {
                let mut bytes = error.into_bytes();
                bytes.truncate(utf8.valid_up_to());
                return String::from_utf8(bytes).map_err(|_| {
                    Error::new(
                        ErrorKind::InvalidData,
                        "preview contains invalid UTF-8; source was not decoded lossily",
                    )
                });
            }
            Err(Error::new(
                ErrorKind::InvalidData,
                "preview contains invalid UTF-8; source was not decoded lossily",
            ))
        }
    }
}

fn highlight_spans(text: &str, path: &Path) -> Vec<HighlightSpan> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let hash_comments = matches!(
        extension.as_str(),
        "py" | "pyw" | "rb" | "toml" | "sh" | "bash" | "zsh" | "yaml" | "yml" | "env"
    ) || matches!(filename.as_str(), "dockerfile" | "makefile");
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;

    while index < bytes.len() {
        let start = index;
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            let end = text[index..]
                .find('\n')
                .map_or(text.len(), |offset| index + offset);
            spans.push(HighlightSpan {
                range: start..end,
                kind: HighlightKind::Comment,
            });
            index = end;
        } else if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            let end = text[index + 2..]
                .find("*/")
                .map_or(text.len(), |offset| index + 2 + offset + 2);
            spans.push(HighlightSpan {
                range: start..end,
                kind: HighlightKind::Comment,
            });
            index = end;
        } else if hash_comments && bytes[index] == b'#' {
            let end = text[index..]
                .find('\n')
                .map_or(text.len(), |offset| index + offset);
            spans.push(HighlightSpan {
                range: start..end,
                kind: HighlightKind::Comment,
            });
            index = end;
        } else if matches!(bytes[index], b'"' | b'\'' | b'`') {
            let quote = bytes[index];
            index += 1;
            while index < bytes.len() {
                match bytes[index] {
                    b'\\' => index = (index + 2).min(bytes.len()),
                    byte if byte == quote => {
                        index += 1;
                        break;
                    }
                    b'\n' if quote != b'`' => break,
                    _ => index += 1,
                }
            }
            spans.push(HighlightSpan {
                range: start..index,
                kind: HighlightKind::String,
            });
        } else if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            let word = &text[start..index];
            if is_keyword(&extension, word) {
                spans.push(HighlightSpan {
                    range: start..index,
                    kind: HighlightKind::Keyword,
                });
            }
        } else if bytes[index].is_ascii_digit() {
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'.' | b'_'))
            {
                index += 1;
            }
            spans.push(HighlightSpan {
                range: start..index,
                kind: HighlightKind::Number,
            });
        } else {
            let character = text[index..].chars().next().expect("valid UTF-8 boundary");
            index += character.len_utf8();
        }
    }
    spans
}

fn is_keyword(extension: &str, word: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "break", "class", "const", "continue", "crate", "def", "del",
        "dyn", "else", "enum", "except", "false", "fn", "for", "from", "func", "if", "impl",
        "import", "in", "let", "loop", "match", "mod", "move", "mut", "None", "pass", "pub",
        "raise", "return", "self", "Self", "static", "struct", "super", "this", "trait", "true",
        "try", "type", "use", "var", "where", "while",
    ];
    let is_python_boolean = extension.starts_with("py") && matches!(word, "True" | "False");
    KEYWORDS.contains(&word) || is_python_boolean
}

fn entry_state_label(state: EntryState) -> &'static str {
    match state {
        EntryState::Admitted => "eligible",
        EntryState::Excluded => "excluded",
        EntryState::Pruned => "pruned",
        EntryState::Unreadable => "unreadable",
    }
}

fn reason_label(reason: &crate::catalog_policy::Reason) -> String {
    match reason {
        crate::catalog_policy::Reason::Safety(reason) => format!("safety rule: {reason}"),
        crate::catalog_policy::Reason::Artifact => "known generated output".into(),
        crate::catalog_policy::Reason::Protected => "protected file".into(),
        crate::catalog_policy::Reason::Exact => "explicit catalog choice".into(),
        crate::catalog_policy::Reason::UserPattern { pattern, included } => format!(
            "user pattern {pattern:?} {} this entry",
            if *included { "includes" } else { "excludes" }
        ),
        crate::catalog_policy::Reason::GitRule {
            file,
            pattern,
            included,
        } => format!(
            "project rule {} ({pattern:?}) {} this entry",
            file.display(),
            if *included { "includes" } else { "excludes" }
        ),
        crate::catalog_policy::Reason::Smart(reason) => format!("smart exclusion: {reason}"),
        crate::catalog_policy::Reason::Ordinary => "no exclusion rule".into(),
        crate::catalog_policy::Reason::Unreadable => "entry could not be read".into(),
        crate::catalog_policy::Reason::NonRecursive => "outside root-only scan scope".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog_policy::Reason,
        detection::RowDetection,
        publication::{inspect, open_file, DirectoryChain},
    };
    use std::{fs, path::PathBuf, sync::mpsc, time::Duration};

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    fn resolved_root(path: &Path) -> ResolvedRoot {
        let path = path.canonicalize().unwrap();
        ResolvedRoot {
            identity: DirectoryChain::capture(&path).unwrap().leaf(),
            path,
        }
    }

    fn entry(root: &ResolvedRoot, name: &str) -> Entry {
        let key = key(name);
        let file = open_file(&root.path.join(key.as_path())).unwrap();
        let stamp = inspect(&file).unwrap();
        let metadata = file.metadata().unwrap();
        Entry {
            key,
            kind: EntryKind::File,
            state: EntryState::Admitted,
            reason: Reason::Ordinary,
            bytes: Some(metadata.len()),
            modified: metadata.modified().ok(),
            identity: Some(stamp.identity),
            detection: RowDetection::default(),
        }
    }

    fn revision(root: &ResolvedRoot, name: &str, target_revision: u64) -> PreviewRevision {
        PreviewRevision {
            root: root.identity,
            project_epoch: 1,
            catalog_epoch: 2,
            target_revision,
            key: key(name),
        }
    }

    #[test]
    fn search_jump_reloads_cached_preview_and_rejects_changed_or_capped_source() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("a.rs");
        let original = "head\nneedle\nend";
        let changed = "head needle\nend";
        assert_eq!(original.len(), changed.len());
        fs::write(&path, original)?;
        let root = resolved_root(temp.path());
        let original_entry = entry(&root, "a.rs");
        let key = original_entry.key.clone();
        let hit = SearchLine {
            line: 2,
            digest: fingerprint(original.as_bytes())?,
        };
        let (send, wake) = mpsc::channel();
        let sync = |state: &mut PreviewState, entry: &Entry, catalog_epoch| {
            for _ in 0..8 {
                let send = send.clone();
                state.sync(
                    Some(&root),
                    1,
                    catalog_epoch,
                    Some(key.clone()),
                    Some(entry),
                    false,
                    Arc::new(move || {
                        let _ = send.send(());
                    }),
                );
                state.poll();
                if !matches!(
                    state.status,
                    PreviewLoadStatus::Loading | PreviewLoadStatus::Waiting
                ) {
                    return;
                }
                wake.recv_timeout(Duration::from_secs(5)).unwrap();
                state.poll();
                if !matches!(
                    state.status,
                    PreviewLoadStatus::Loading
                        | PreviewLoadStatus::Waiting
                        | PreviewLoadStatus::Empty
                ) {
                    return;
                }
            }
            panic!("Test preview did not finish");
        };
        let mut state = PreviewState::default();
        sync(&mut state, &original_entry, 1);
        state.request_search_jump(key.clone(), Some(hit));
        assert!(state.document.is_none(), "cached preview must be discarded");
        sync(&mut state, &original_entry, 1);
        assert_eq!(state.pending_line, Some(2));
        assert_eq!(state.pending_line_key.as_ref(), Some(&key));

        // Retain the same size, file identity and discovery mtime so this
        // exercises the fingerprint check rather than metadata rejection.
        fs::write(&path, changed)?;
        fs::OpenOptions::new()
            .write(true)
            .open(&path)?
            .set_times(fs::FileTimes::new().set_modified(original_entry.modified.unwrap()))?;
        state.request_search_jump(key.clone(), Some(hit));
        sync(&mut state, &original_entry, 1);
        assert_eq!(state.document.as_ref().unwrap().text, changed);
        assert_eq!(state.pending_line, None);
        assert!(state.jump_notice.as_deref().unwrap().contains("stale"));

        let large = format!("needle\n{}", "x".repeat(MAX_PREVIEW_BYTES));
        fs::write(&path, &large)?;
        let large_entry = entry(&root, "a.rs");
        state.request_search_jump(
            key.clone(),
            Some(SearchLine {
                line: 1,
                digest: fingerprint(large.as_bytes())?,
            }),
        );
        sync(&mut state, &large_entry, 2);
        assert!(state.document.as_ref().unwrap().truncated);
        assert!(state
            .document
            .as_ref()
            .unwrap()
            .text
            .starts_with("needle\n"));
        assert_eq!(state.pending_line, None);
        assert!(state
            .jump_notice
            .as_deref()
            .unwrap()
            .contains("does not contain the complete source"));
        Ok(())
    }

    fn no_wake() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    #[test]
    fn preview_worker_reads_only_a_bounded_utf8_prefix_off_thread() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root_path = temp.path().join("project space");
        fs::create_dir(&root_path)?;
        let content = format!("{}\n", "a".repeat(MAX_PREVIEW_BYTES + 40));
        fs::write(root_path.join("large.rs"), &content)?;
        let root = resolved_root(&root_path);
        let entry = entry(&root, "large.rs");
        let revision = revision(&root, "large.rs", 1);
        let (send, wake) = mpsc::channel();
        let job = PreviewJob::start(
            root.clone(),
            entry,
            revision.clone(),
            Arc::new(move || {
                let _ = send.send(());
            }),
        )?;
        wake.recv_timeout(Duration::from_secs(5))
            .expect("preview worker did not wake");
        let document = job.poll().expect("preview result missing")?;
        assert_eq!(document.revision, revision);
        assert_eq!(document.source_bytes as usize, content.len());
        assert!(document.truncated);
        assert!(document.preview_bytes <= MAX_PREVIEW_BYTES);
        assert!(document.text.starts_with("a"));
        assert!(!document.text.contains("\n"));
        Ok(())
    }

    #[test]
    fn preview_rejects_invalid_utf8_and_catalog_revision_changes() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root_path = temp.path().join("project");
        fs::create_dir(&root_path)?;
        let file_path = root_path.join("invalid.txt");
        fs::write(&file_path, [b'o', b'k', 0xff])?;
        let root = resolved_root(&root_path);
        let original_entry = entry(&root, "invalid.txt");
        assert_eq!(
            read_preview(
                &root,
                &original_entry,
                revision(&root, "invalid.txt", 1),
                &Cancellation::default(),
            )
            .unwrap_err()
            .kind(),
            ErrorKind::InvalidData
        );

        fs::write(&file_path, "changed to a different size")?;
        assert!(read_preview(
            &root,
            &original_entry,
            revision(&root, "invalid.txt", 2),
            &Cancellation::default(),
        )
        .unwrap_err()
        .to_string()
        .contains("changed since discovery"));
        Ok(())
    }

    #[test]
    fn truncated_utf8_is_trimmed_only_at_the_incomplete_final_codepoint() {
        let mut bytes = vec![b'a'; MAX_PREVIEW_BYTES - 1];
        bytes.extend_from_slice("界".as_bytes());
        bytes.extend_from_slice(b"tail");
        bytes.truncate(MAX_PREVIEW_BYTES);
        let text = decode_preview(bytes, true).unwrap();
        assert_eq!(text.len(), MAX_PREVIEW_BYTES - 1);
        assert!(decode_preview(vec![b'a', 0xff], true).is_err());
    }

    #[test]
    fn highlighter_marks_common_syntax_without_breaking_unicode_spans() {
        let source = "fn café() { let value = \"ok\"; // note\n}";
        let spans = highlight_spans(source, Path::new("src/main.rs"));
        assert!(spans.iter().any(|span| {
            span.kind == HighlightKind::Keyword && &source[span.range.clone()] == "fn"
        }));
        assert!(spans.iter().any(|span| {
            span.kind == HighlightKind::String && &source[span.range.clone()] == "\"ok\""
        }));
        assert!(spans.iter().any(|span| {
            span.kind == HighlightKind::Comment && &source[span.range.clone()] == "// note"
        }));
    }

    #[test]
    fn stale_root_catalog_or_target_preview_results_are_ignored() {
        let mut state = PreviewState::default();
        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().join("project");
        fs::create_dir(&root_path).unwrap();
        fs::write(root_path.join("a.rs"), "fn current() {}").unwrap();
        let root = resolved_root(&root_path);
        let other_path = temp.path().join("other project");
        fs::create_dir(&other_path).unwrap();
        let other = resolved_root(&other_path);
        let current = revision(&root, "a.rs", 7);
        state.revision = Some(current.clone());
        state.status = PreviewLoadStatus::Loading;

        for stale in [
            PreviewRevision {
                root: other.identity,
                ..current.clone()
            },
            PreviewRevision {
                catalog_epoch: current.catalog_epoch + 1,
                ..current.clone()
            },
            PreviewRevision {
                target_revision: current.target_revision - 1,
                ..current.clone()
            },
        ] {
            let document = PreviewDocument {
                revision: stale.clone(),
                text: "stale".into(),
                source_bytes: 5,
                preview_bytes: 5,
                truncated: false,
                line_count: 1,
                highlights: Vec::new(),
                digest: None,
            };
            assert!(!state.apply_result(stale, Ok(document)));
            assert!(state.document.is_none());
            assert_eq!(state.status, PreviewLoadStatus::Loading);
        }
    }

    #[test]
    fn changing_catalog_epoch_revisions_and_cancels_the_old_preview() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root_path = temp.path().join("project");
        fs::create_dir(&root_path)?;
        fs::write(root_path.join("a.rs"), "fn current() {}")?;
        let root = resolved_root(&root_path);
        let entry = entry(&root, "a.rs");
        let mut state = PreviewState::default();
        state.sync(
            Some(&root),
            1,
            1,
            Some(entry.key.clone()),
            Some(&entry),
            false,
            no_wake(),
        );
        let first = state.revision.clone().unwrap();
        state.sync(Some(&root), 1, 2, None, Some(&entry), false, no_wake());
        let second = state.revision.clone().unwrap();
        assert_ne!(first.catalog_epoch, second.catalog_epoch);
        assert!(second.target_revision > first.target_revision);
        state.clear();
        assert!(state.selected_key.is_none());
        Ok(())
    }

    #[test]
    fn preview_uses_native_relative_keys_for_spaces() {
        let key = RelativeKey::new(&PathBuf::from("src folder/main.rs")).unwrap();
        assert_eq!(key.as_path(), Path::new("src folder/main.rs"));
    }
}
