//! Shared output generation orchestration.
//!
//! This module is the single generation path used by both GUI and CLI entry points. Each
//! caller translates user input into a [`TagGenerationRequest`] and then calls
//! [`generate_tag_output`] to scan files, publish tagged output with preset/manual text,
//! and optionally copy the result to the clipboard.
//!
//! # Architecture Notes
//! - GUI and CLI flows should build requests instead of generating output independently.
//! - [`generate_tag_output`] validates generation-level inputs such as the root directory and output path.
//! - `file_ops.rs` remains limited to scanning and writing files; it does not own defaults or UI/CLI behavior.
//! - Output paths are caller-selected: both current entry points default to `tags_output.txt`, but both can override it.
//! - Callers remain responsible for presenting dialogs, printing summaries, or opening generated files.

use crate::context::{
    Cancellation, Coverage, Detail, Progress, RelativeKey, SecondaryStatus, SelectionPolicy,
};
use crate::detail_transform::{self, DetailStats, SourceSize};
use crate::file_ops::{
    discover_legacy, source_path, unambiguous_frame, verified_wrapper, WriteFolderTagsSummary,
    FOOTER,
};
use crate::publication::{
    fingerprint, fingerprint_checked, inspect, read_chunks, Destination, DirectoryChain,
    Fingerprint, PreviewBudget, Stamp, TEMP_PREFIX,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, BufWriter, Error, ErrorKind, Read, Write};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Request data needed to generate a tagged output file.
#[derive(Debug, Clone)]
pub struct TagGenerationRequest {
    pub root_dir: PathBuf,
    pub selection: SelectionPolicy,
    pub output_path: PathBuf,
    pub additional_commands: String,
    pub preset_texts: Vec<String>,
    /// Final GUI-owned instruction composition, used verbatim when present.
    /// Legacy CLI callers leave this unset and retain preset/manual ordering.
    pub composed_instructions: Option<String>,
    pub copy_to_clipboard: bool,
    pub open_after: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Representation {
    pub coverage: Coverage,
    pub detail: Detail,
}

/// Frozen input membership and settings, not a snapshot of file bytes.
#[derive(Debug)]
pub(crate) struct ExportPlan {
    root: PathBuf,
    root_chain: DirectoryChain,
    entries: BTreeMap<RelativeKey, Representation>,
    legacy_recursive: Option<bool>,
    annotate_original_lines: bool,
    destination: Destination,
    output_path: PathBuf,
    instructions: String,
    include_instructions: bool,
    package: Option<PackageOptions>,
    preview_budget: Option<PreviewBudget>,
    headless_rows: Option<crate::catalog::Entries>,
    search_revisions: BTreeMap<RelativeKey, Fingerprint>,
    ai_text: Option<crate::ai_text::Options>,
}

impl ExportPlan {
    pub(crate) fn use_ai_text(&mut self, options: crate::ai_text::Options) -> io::Result<()> {
        if self.legacy_recursive.is_some()
            || self
                .entries
                .keys()
                .any(|key| key.as_path().to_str().is_none())
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "AI text requires explicit selection with UTF-8 relative paths",
            ));
        }
        self.ai_text = Some(options);
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PackageOptions {
    pub ai_text_plan_complete: Option<bool>,
    pub mode: crate::project_summary::Mode,
    pub facts: Arc<crate::project_summary::CatalogFacts>,
    pub detect_duplicates: bool,
    pub omit_duplicates: bool,
    pub representatives: std::collections::BTreeSet<RelativeKey>,
    /// Headless callers reject a preference that cannot represent an
    /// equivalent omitted duplicate. Existing GUI snapshots remain permissive.
    pub require_representative_equivalence: bool,
}

#[cfg(test)]
impl ExportPlan {
    pub(crate) fn entries(&self) -> &BTreeMap<RelativeKey, Representation> {
        &self.entries
    }

    pub(crate) fn legacy_recursive(&self) -> Option<bool> {
        self.legacy_recursive
    }
}

#[cfg(test)]
pub(crate) fn prepare_plan(
    request: &TagGenerationRequest,
    cancel: &Cancellation,
    progress: impl FnMut(Progress),
) -> io::Result<ExportPlan> {
    prepare_plan_with_budget(request, cancel, progress, None, None, false)
}

fn prepare_plan_with_budget(
    request: &TagGenerationRequest,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
    preview_budget: Option<PreviewBudget>,
    destination: Option<Destination>,
    ai_text: bool,
) -> io::Result<ExportPlan> {
    cancel.check()?;
    let root = request.root_dir.canonicalize().map_err(|err| {
        Error::new(
            if err.kind() == ErrorKind::NotFound {
                ErrorKind::InvalidInput
            } else {
                err.kind()
            },
            format!("cannot resolve project root {:?}: {err}", request.root_dir),
        )
    })?;
    if !root.is_dir() || root.components().any(crate::file_ops::is_git_component) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "root must be a directory outside Git internals",
        ));
    }
    let root_chain = DirectoryChain::capture(&root)?;
    let destination = match destination {
        Some(destination) => destination,
        None if ai_text => Destination::classify_ai_text(
            &root_chain,
            &request.output_path,
            preview_budget.as_ref().map(|b| (cancel, b)),
            cancel,
        )?,
        None => Destination::classify(
            &root_chain,
            &request.output_path,
            preview_budget.as_ref().map(|b| (cancel, b)),
        )?,
    };
    let mut entries = BTreeMap::new();
    let mut annotate_original_lines = false;
    let legacy_recursive = match &request.selection {
        SelectionPolicy::LegacyExtensions {
            extensions,
            recursive,
            ignored_folders,
        } => {
            discover_legacy(
                &root,
                extensions,
                *recursive,
                ignored_folders,
                cancel,
                |key| {
                    if destination.is_chosen(&root.join(key.as_path())) {
                        return;
                    }
                    entries.insert(
                        key,
                        Representation {
                            coverage: Coverage::Full,
                            detail: Detail::Full,
                        },
                    );
                    progress(Progress::Planning {
                        processed: entries.len(),
                        total: None,
                    });
                },
            )?;
            Some(*recursive)
        }
        SelectionPolicy::Explicit {
            files,
            default_detail,
            annotate_original_lines: annotate,
        } => {
            annotate_original_lines = *annotate;
            if files.is_empty() {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "explicit selection is empty",
                ));
            }
            for file in files {
                cancel.check()?;
                if let Coverage::Excerpts { lines, .. } = &file.coverage {
                    if !file.detail.unwrap_or(*default_detail).accepts_excerpts() {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            format!(
                                "{:?}: this detail mode requires explicit whole-file coverage",
                                file.key.as_path()
                            ),
                        ));
                    }
                    if lines.is_empty() || lines.iter().any(|line| line.first > line.last) {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            "invalid original excerpt ranges",
                        ));
                    }
                }
                let representation = Representation {
                    coverage: match &file.coverage {
                        Coverage::Excerpts { revision, lines } => Coverage::Excerpts {
                            revision: revision.clone(),
                            lines: crate::source_span::merge(lines.clone()),
                        },
                        Coverage::Full => Coverage::Full,
                    },
                    detail: file.detail.unwrap_or(*default_detail),
                };
                match entries.entry(file.key.clone()) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(representation);
                    }
                    std::collections::btree_map::Entry::Occupied(entry)
                        if entry.get() == &representation => {}
                    _ => {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            format!("conflicting selections for {:?}", file.key.as_path()),
                        ))
                    }
                }
            }
            let total = entries.len();
            for (index, key) in entries.keys().enumerate() {
                cancel.check()?;
                source_path(&root, key).map_err(|error| match entries[key].coverage {
                    Coverage::Excerpts { .. } => excerpt_error(key, error),
                    Coverage::Full => error,
                })?;
                progress(Progress::Planning {
                    processed: index + 1,
                    total: Some(total),
                });
            }
            None
        }
    };
    cancel.check()?;
    let instructions = request.composed_instructions.clone().unwrap_or_else(|| {
        combine_additional_commands(
            request.preset_texts.iter().map(String::as_str),
            &request.additional_commands,
        )
    });
    let include_instructions = request
        .composed_instructions
        .as_ref()
        .map_or_else(|| !instructions.trim().is_empty(), |text| !text.is_empty());
    Ok(ExportPlan {
        root,
        root_chain,
        entries,
        legacy_recursive,
        annotate_original_lines,
        destination,
        output_path: request.output_path.clone(),
        instructions,
        include_instructions,
        package: None,
        preview_budget,
        headless_rows: None,
        search_revisions: BTreeMap::new(),
        ai_text: None,
    })
}

/// Summary returned after tagged output generation completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationSummary {
    pub output_path: PathBuf,
    pub counts: WriteFolderTagsSummary,
    pub recursive: bool,
    pub clipboard: SecondaryStatus,
    pub elapsed: Duration,
    pub(crate) published_artifact: Option<crate::publication::PublishedArtifact>,
    pub(crate) detail: PackageDetail,
}

/// The shared renderer's source-versus-package accounting. Legacy callers
/// don't request per-file detail records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PackageDetail {
    pub files: BTreeMap<RelativeKey, DetailStats>,
    pub before: SourceSize,
    pub after: SourceSize,
    pub overhead_bytes: usize,
    pub aliases: BTreeMap<RelativeKey, RelativeKey>,
    pub skips: BTreeMap<RelativeKey, &'static str>,
    pub duplicate_groups: Vec<Vec<RelativeKey>>,
    pub selected: usize,
    pub package_bytes: usize,
    pub package_hash: Fingerprint,
    pub manifest_evidence_capped: bool,
    pub incomplete_manifests: usize,
}

/// Generates tagged output for a request without displaying GUI dialogs.
pub fn generate_tag_output(request: TagGenerationRequest) -> io::Result<GenerationSummary> {
    generate_with_progress(request, &Cancellation::default(), |_| {}, None, None, || {})
}

pub(crate) fn prepare_bound_plan(
    request: &TagGenerationRequest,
    cancel: &Cancellation,
    progress: impl FnMut(Progress),
    expected_root: Option<crate::publication::Identity>,
    package: Option<PackageOptions>,
) -> io::Result<ExportPlan> {
    prepare_bound(request, cancel, progress, expected_root, package, None)
}

pub(crate) fn prepare_preview_plan(
    request: &TagGenerationRequest,
    cancel: &Cancellation,
    expected_root: crate::publication::Identity,
    package: PackageOptions,
) -> io::Result<ExportPlan> {
    let SelectionPolicy::Explicit { files, .. } = &request.selection else {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "preview requires an explicit selection",
        ));
    };
    if files.len() > 20_000 || package.facts.rows.len() > 100_000 {
        return Err(PreviewBudget::limit(
            "selection or catalog exceeds the preview work limit",
        ));
    }
    let instruction_bytes = request.composed_instructions.as_ref().map_or_else(
        || {
            request
                .preset_texts
                .iter()
                .fold(request.additional_commands.len(), |n, text| {
                    n.saturating_add(text.len()).saturating_add(2)
                })
        },
        String::len,
    );
    if instruction_bytes > 8 * 1024 * 1024 {
        return Err(PreviewBudget::limit(
            "instructions exceed the 8 MiB preview work limit",
        ));
    }
    let mut ranges = 0usize;
    for selection in files {
        cancel.check()?;
        if let Coverage::Excerpts { lines, .. } = &selection.coverage {
            ranges = ranges.saturating_add(lines.len());
            if ranges > 50_000 {
                return Err(PreviewBudget::limit(
                    "excerpt ranges exceed the preview work limit",
                ));
            }
        }
    }
    prepare_bound(
        request,
        cancel,
        |_| {},
        Some(expected_root),
        Some(package),
        Some(PreviewBudget::new()),
    )
}

fn prepare_bound(
    request: &TagGenerationRequest,
    cancel: &Cancellation,
    progress: impl FnMut(Progress),
    expected_root: Option<crate::publication::Identity>,
    package: Option<PackageOptions>,
    preview_budget: Option<PreviewBudget>,
) -> io::Result<ExportPlan> {
    let ai_text = package
        .as_ref()
        .and_then(|options| options.ai_text_plan_complete);
    let mut plan = prepare_plan_with_budget(
        request,
        cancel,
        progress,
        preview_budget,
        None,
        ai_text.is_some(),
    )?;
    if expected_root.is_some_and(|id| id != plan.root_chain.leaf()) {
        return Err(Error::other(
            "project directory changed; reload it before exporting",
        ));
    }
    if expected_root.is_some() {
        plan.output_path = plan.destination.path().to_owned();
    }
    if let Some(plan_complete) = ai_text {
        plan.use_ai_text(crate::ai_text::Options {
            overview: Vec::new(),
            plan_complete,
        })?;
    }
    plan.package = package;
    Ok(plan)
}

pub(crate) fn prepare_headless_plan(
    request: &TagGenerationRequest,
    cancel: &Cancellation,
    expected_root: crate::publication::Identity,
    package: PackageOptions,
    destination: Destination,
    rows: crate::catalog::Entries,
    search_revisions: BTreeMap<RelativeKey, Fingerprint>,
) -> io::Result<ExportPlan> {
    let mut plan =
        prepare_plan_with_budget(request, cancel, |_| {}, None, Some(destination), false)?;
    if plan.root_chain.leaf() != expected_root {
        return Err(Error::other("project root changed; retry"));
    }
    plan.output_path = plan.destination.path().to_owned();
    plan.package = Some(package);
    plan.headless_rows = Some(rows);
    plan.search_revisions = search_revisions;
    Ok(plan)
}

pub(crate) fn publish_headless_plan(
    plan: ExportPlan,
    cancel: &Cancellation,
    progress: impl FnMut(Progress),
    accept_render: impl FnOnce(&PackageDetail, &WriteFolderTagsSummary) -> io::Result<()>,
    check_inputs: impl FnOnce() -> io::Result<()>,
) -> io::Result<GenerationSummary> {
    publish_plan_checked(
        plan,
        cancel,
        progress,
        |_| Ok(()),
        accept_render,
        check_inputs,
    )
}

/// GUI and CLI share the same planner and publication path. A GUI snapshot
/// additionally binds the catalog's validated directory identity.
pub(crate) fn generate_with_progress(
    request: TagGenerationRequest,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
    expected_root: Option<crate::publication::Identity>,
    package: Option<PackageOptions>,
    copying: impl FnOnce(),
) -> io::Result<GenerationSummary> {
    let started = Instant::now();
    let plan = prepare_bound_plan(&request, cancel, &mut progress, expected_root, package)?;
    let mut result = publish_plan(plan, cancel, progress, |_| Ok(()))?;
    if request.copy_to_clipboard {
        copying();
        let copied = cancel.check().and_then(|()| {
            let artifact = result.published_artifact.as_ref().ok_or_else(|| {
                Error::other("published output identity is unavailable for clipboard copy")
            })?;
            crate::utils::copy_artifact_to_clipboard(
                &artifact.path,
                crate::utils::ArtifactClipboardKind::Contents,
                Some(artifact),
                cancel,
            )
        });
        result.clipboard = match copied {
            Ok(_) => SecondaryStatus::Succeeded,
            Err(err) => SecondaryStatus::Failed(err.to_string()),
        };
    }
    result.elapsed = started.elapsed();
    Ok(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Write,
    Finalize,
    Publish,
    VerifyTemporary,
    VerifyDestination,
    Committed,
}

struct HashingWriter<W> {
    sink: W,
    hash: Sha256,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.sink.write(bytes)?;
        self.hash.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}

fn publish_plan(
    plan: ExportPlan,
    cancel: &Cancellation,
    progress: impl FnMut(Progress),
    boundary: impl FnMut(Boundary) -> io::Result<()>,
) -> io::Result<GenerationSummary> {
    publish_plan_checked(plan, cancel, progress, boundary, |_, _| Ok(()), || Ok(()))
}

fn publish_plan_checked(
    plan: ExportPlan,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
    mut boundary: impl FnMut(Boundary) -> io::Result<()>,
    accept_render: impl FnOnce(&PackageDetail, &WriteFolderTagsSummary) -> io::Result<()>,
    check_inputs: impl FnOnce() -> io::Result<()>,
) -> io::Result<GenerationSummary> {
    cancel.check()?;
    let mut temporary = plan.destination.temporary(cancel)?;
    let (rendered, expected_bytes) = {
        let mut writer = HashingWriter {
            sink: BufWriter::new(temporary.file_mut()),
            hash: Sha256::new(),
        };
        let rendered = render_plan(&plan, &mut writer, cancel, &mut progress)?;
        accept_render(&rendered.detail, &rendered.counts)?;
        boundary(Boundary::Write)?;
        writer.flush()?;
        (rendered, writer.hash.finalize().into())
    };
    boundary(Boundary::Finalize)?;
    temporary.file().sync_all()?;
    let finalized = inspect(temporary.file())?;
    if plan.headless_rows.is_some() || plan.ai_text.is_some() {
        use std::io::Seek;
        if finalized.size > crate::publication::WRAPPER_REPLACEMENT_LIMIT {
            return Err(Error::other("output exceeds the 64 MiB replacement limit"));
        }
        let mut bytes = Vec::new();
        temporary.file_mut().rewind()?;
        read_chunks(
            temporary
                .file_mut()
                .take(crate::publication::WRAPPER_REPLACEMENT_LIMIT + 1),
            cancel,
            None,
            |chunk| bytes.extend_from_slice(chunk),
        )?;
        if bytes.len() as u64 != finalized.size
            || fingerprint_checked(bytes.as_slice(), cancel, None)? != expected_bytes
        {
            return Err(Error::other(
                "temporary export changed during format validation",
            ));
        }
        if !crate::file_ops::replaceable_wrapper(&bytes) {
            return Err(Error::other("output cannot be safely recognized"));
        }
    }
    progress(Progress::Publishing);
    boundary(Boundary::Publish)?;
    let headless = plan.headless_rows.is_some();
    if !headless {
        verify_sources(&plan, &rendered, cancel)?;
    }
    let counts = rendered.counts;
    let sources = if headless {
        rendered
            .sources
            .into_iter()
            .map(|(key, stamp, digest)| (key.clone(), stamp, digest))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut detail = rendered.detail;
    detail.package_hash = expected_bytes;
    let published_artifact = plan.destination.publish_checked(
        temporary,
        finalized,
        expected_bytes,
        cancel,
        |chunk| {
            boundary(match chunk {
                crate::publication::VerificationChunk::Temporary => Boundary::VerifyTemporary,
                crate::publication::VerificationChunk::Destination => Boundary::VerifyDestination,
            })
        },
        || {
            if headless {
                verify_source_revisions(
                    &plan.root_chain,
                    &plan.root,
                    sources
                        .iter()
                        .map(|(key, stamp, digest)| (key, *stamp, *digest)),
                    None,
                    cancel,
                )?;
                check_inputs()?;
            }
            Ok(())
        },
    )?;
    // The publication syscall is the commit point, not the caller's next poll.
    let _ = boundary(Boundary::Committed);
    Ok(GenerationSummary {
        output_path: plan.output_path.clone(),
        counts,
        recursive: plan.legacy_recursive.unwrap_or(false),
        clipboard: SecondaryStatus::NotRequested,
        elapsed: Duration::ZERO,
        published_artifact: Some(published_artifact),
        detail,
    })
}

pub(crate) fn verify_sources(
    plan: &ExportPlan,
    rendered: &Rendered<'_>,
    cancel: &Cancellation,
) -> io::Result<()> {
    verify_source_revisions(
        &plan.root_chain,
        &plan.root,
        rendered.sources.iter().copied(),
        plan.preview_budget.as_ref(),
        cancel,
    )
}

fn verify_source_revisions<'a>(
    chain: &DirectoryChain,
    root: &std::path::Path,
    sources: impl IntoIterator<Item = (&'a RelativeKey, Stamp, Fingerprint)>,
    budget: Option<&PreviewBudget>,
    cancel: &Cancellation,
) -> io::Result<()> {
    chain.check()?;
    for (key, stamp, digest) in sources {
        cancel.check()?;
        let mut file = chain.open_source(root, key)?;
        if inspect(&file)? != stamp
            || fingerprint_checked(&mut file, cancel, budget)? != digest
            || inspect(&file)? != stamp
            || inspect(&chain.open_source(root, key)?)? != stamp
        {
            return Err(Error::other(format!(
                "source {:?} changed; refresh and retry",
                key.as_path()
            )));
        }
    }
    Ok(())
}

fn check_catalog_source(plan: &ExportPlan, key: &RelativeKey, stamp: Stamp) -> io::Result<()> {
    if let Some(rows) = &plan.headless_rows {
        let unchanged = rows.get(key).is_some_and(|row| {
            row.state == crate::catalog::EntryState::Admitted
                && row.identity == Some(stamp.identity)
                && row.bytes == Some(stamp.size)
                && row.modified == Some(stamp.modified)
        });
        if !unchanged
            || stamp.links != 1
            || key
                .as_path()
                .ancestors()
                .any(crate::catalog_policy::protected)
        {
            return Err(Error::other(format!(
                "source {:?} changed or is unsafe; retry",
                key.as_path()
            )));
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Rendered<'a> {
    pub(crate) counts: WriteFolderTagsSummary,
    sources: Vec<(&'a RelativeKey, Stamp, Fingerprint)>,
    pub(crate) detail: PackageDetail,
}

#[derive(Debug)]
struct InvalidDuplicatePreference(String);

impl std::fmt::Display for InvalidDuplicatePreference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidDuplicatePreference {}

pub(crate) fn invalid_duplicate_preference(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<InvalidDuplicatePreference>())
}

fn excerpt_error(key: &RelativeKey, cause: impl std::fmt::Display) -> Error {
    Error::other(format!(
        "Excerpt for {:?} is stale or unusable: {cause}. Refresh and rerun search to rebuild it, or explicitly select the whole current file.",
        key.as_path()
    ))
}

/// The same complete stream can target a file or a preview sink. Callers must
/// discard a partial stream on error.
pub(crate) fn render_plan<'a>(
    plan: &'a ExportPlan,
    output: impl Write,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
) -> io::Result<Rendered<'a>> {
    let omit = plan
        .package
        .as_ref()
        .filter(|p| p.detect_duplicates && p.omit_duplicates);
    let mut analysis = None;
    let mut aliases = BTreeMap::new();
    if let Some(options) = omit {
        let mut equivalent_representatives = std::collections::BTreeSet::new();
        let first = render_pass(
            plan,
            io::sink(),
            cancel,
            &mut progress,
            None,
            BTreeMap::new(),
            true,
        )?;
        for group in &first.detail.duplicate_groups {
            let mut classes: Vec<Vec<&RelativeKey>> = Vec::new();
            for key in group {
                cancel.check()?;
                let rep = &plan.entries[key];
                let mut matching = None;
                for class in &mut classes {
                    cancel.check()?;
                    if let Some(budget) = &plan.preview_budget {
                        budget.charge(64)?;
                    }
                    let other = class[0];
                    // Identical originals plus identical coverage and transform
                    // dispatch produce the same source fragments. Original-line
                    // annotations are plan-wide; per-path labels differ by
                    // design and the alias record supplies that identity.
                    if plan.entries[other] == *rep
                        && (!rep.detail.requires_rust()
                            || detail_transform::supports_rust(key.as_path())
                                == detail_transform::supports_rust(other.as_path()))
                        && first.detail.files[key].actual == first.detail.files[other].actual
                        && first.detail.files[key].fallback == first.detail.files[other].fallback
                    {
                        matching = Some(class);
                        break;
                    }
                }
                if let Some(class) = matching {
                    class.push(key);
                } else {
                    classes.push(vec![key]);
                }
            }
            for group in classes {
                if group.len() > 1 {
                    for key in &group {
                        if options.representatives.contains(*key) {
                            equivalent_representatives.insert((**key).clone());
                        }
                    }
                }
                let representative = group
                    .iter()
                    .copied()
                    .find(|k| options.representatives.contains(*k))
                    .unwrap_or(group[0]);
                for key in group.into_iter().filter(|k| *k != representative) {
                    aliases.insert(key.clone(), representative.clone());
                }
            }
        }
        if options.require_representative_equivalence {
            if let Some(key) = options
                .representatives
                .difference(&equivalent_representatives)
                .next()
            {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    InvalidDuplicatePreference(format!(
                        "preferred duplicate representative {} is not equivalent to another selected representation",
                        crate::project_summary::path(key)
                    )),
                ));
            }
        }
        analysis = Some(first);
    }
    render_pass(
        plan,
        output,
        cancel,
        progress,
        analysis.as_ref(),
        aliases,
        false,
    )
}

struct ByteCounter<W>(W, usize);

impl<W: Write> Write for ByteCounter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.0.write(bytes)?;
        self.1 += n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn report_render_progress(
    progress: &mut impl FnMut(Progress),
    analyzing: bool,
    processed: usize,
    total: usize,
) {
    let update = if analyzing {
        Progress::Analyzing { processed, total }
    } else {
        Progress::Rendering { processed, total }
    };
    progress(update);
}

fn render_pass<'a>(
    plan: &'a ExportPlan,
    output: impl Write,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
    analysis: Option<&Rendered<'a>>,
    aliases: BTreeMap<RelativeKey, RelativeKey>,
    prepass: bool,
) -> io::Result<Rendered<'a>> {
    let mut output = ByteCounter(output, 0);
    let ai_text = plan.ai_text.as_ref().filter(|_| !prepass);
    let mut counts = WriteFolderTagsSummary::default();
    let mut sources = Vec::new();
    let mut detail = PackageDetail {
        selected: plan.entries.len(),
        aliases,
        ..Default::default()
    };
    if let Some(options) = ai_text {
        output.write_all(crate::ai_text::GUIDE.as_bytes())?;
        for overview in &options.overview {
            cancel.check()?;
            crate::ai_text::block(&mut output, "Project overview", overview)?;
        }
        detail.overhead_bytes = output.1;
    }
    type CandidateGroup<'a> = Vec<(Stamp, Vec<&'a RelativeKey>)>;
    let mut candidates: BTreeMap<(Fingerprint, usize), CandidateGroup<'_>> = BTreeMap::new();
    let mut manifests = BTreeMap::new();
    let budget = plan.preview_budget.as_ref();
    let record_skip = |detail: &mut PackageDetail, key: &RelativeKey, reason| {
        if plan.package.is_some() || plan.ai_text.is_some() {
            detail.skips.insert(key.clone(), reason);
        }
    };
    let total = plan.entries.len();
    for (index, (key, representation)) in plan.entries.iter().enumerate() {
        // This count is completed entries, not the entry currently being read.
        report_render_progress(&mut progress, prepass, index, total);
        cancel.check()?;
        let excerpt = matches!(representation.coverage, Coverage::Excerpts { .. });
        let Some(tag) = key.as_path().to_str() else {
            if excerpt {
                return Err(excerpt_error(key, "path is not UTF-8"));
            }
            counts.files_skipped += 1;
            counts.skipped_non_utf8_paths += 1;
            record_skip(&mut detail, key, "path is not UTF-8");
            eprintln!("Skipping non-UTF-8 path {:?}", key.as_path());
            continue;
        };
        if key.as_path().components().any(|component| {
            component
                .as_os_str()
                .as_encoded_bytes()
                .starts_with(TEMP_PREFIX.as_bytes())
        }) {
            if excerpt {
                return Err(excerpt_error(key, "temporary artifact path"));
            }
            record_skip(&mut detail, key, "temporary artifact");
            continue;
        }
        let mut file = match plan.root_chain.open_source(&plan.root, key) {
            Ok(file) => file,
            Err(err) if excerpt => return Err(excerpt_error(key, err)),
            Err(err) if plan.headless_rows.is_some() => return Err(err),
            Err(err) if err.kind() != ErrorKind::InvalidInput => {
                counts.files_skipped += 1;
                record_skip(&mut detail, key, "source unavailable or read failed");
                eprintln!("Skipping {:?}: {err}", key.as_path());
                continue;
            }
            Err(err) => return Err(err),
        };
        let stamp = inspect(&file)?;
        check_catalog_source(plan, key, stamp)?;
        if excerpt
            && (stamp.links != 1
                || key
                    .as_path()
                    .ancestors()
                    .any(crate::catalog_policy::protected))
        {
            return Err(excerpt_error(
                key,
                "protected path or unverifiable source aliases",
            ));
        }
        plan.destination.check_source(stamp)?;
        if let Some(budget) = budget {
            budget.check_file(stamp)?;
        }
        let mut contents = Vec::new();
        let mut append = |chunk: &[u8]| contents.extend_from_slice(chunk);
        let read = if excerpt {
            read_chunks(
                (&mut file).take((crate::search::RETRY_LIMIT + 1) as u64),
                cancel,
                budget,
                &mut append,
            )
        } else {
            read_chunks(&mut file, cancel, budget, &mut append)
        }
        .and_then(|()| {
            if plan.headless_rows.is_some() && contents.contains(&0) {
                return Err(Error::new(ErrorKind::InvalidData, "binary NUL byte"));
            }
            String::from_utf8(contents).map_err(|error| Error::new(ErrorKind::InvalidData, error))
        });
        if inspect(&file)? != stamp
            || inspect(&plan.root_chain.open_source(&plan.root, key)?)? != stamp
        {
            return Err(Error::other(format!(
                "source {:?} changed while reading; refresh and retry",
                key.as_path()
            )));
        }
        let contents = match read {
            Ok(contents) => contents,
            Err(err) => {
                if err.kind() == ErrorKind::Interrupted
                    || (budget.is_some() && err.kind() == ErrorKind::FileTooLarge)
                {
                    return Err(err);
                }
                if plan.search_revisions.contains_key(key) && !excerpt {
                    return Err(Error::other(format!(
                        "search source {:?} can no longer be verified: {err}",
                        key.as_path()
                    )));
                }
                if excerpt {
                    return Err(excerpt_error(key, err));
                }
                counts.files_skipped += 1;
                counts.skipped_non_utf8_files += usize::from(err.kind() == ErrorKind::InvalidData);
                record_skip(
                    &mut detail,
                    key,
                    if err.kind() == ErrorKind::InvalidData {
                        // Tagged v1 recognizers validate this exact reason.
                        "unsupported encoding"
                    } else {
                        "read failure"
                    },
                );
                eprintln!("Skipping {:?}: {err}", key.as_path());
                continue;
            }
        };
        if verified_wrapper(contents.as_bytes()) {
            if plan.headless_rows.is_some() {
                return Err(Error::other(format!(
                    "source {:?} is now a wrapper artifact",
                    key.as_path()
                )));
            }
            if excerpt {
                return Err(excerpt_error(key, "source is a wrapper artifact"));
            }
            record_skip(&mut detail, key, "prior wrapper artifact");
            continue;
        }
        let digest = fingerprint_checked(contents.as_bytes(), cancel, None)?;
        if plan
            .search_revisions
            .get(key)
            .is_some_and(|expected| *expected != digest)
        {
            return Err(Error::other(format!(
                "search source {:?} changed before rendering",
                key.as_path()
            )));
        }
        if let Coverage::Excerpts { revision, .. } = &representation.coverage {
            if contents.len() > crate::search::RETRY_LIMIT
                || contents.contains('\0')
                || digest != revision.0
            {
                return Err(excerpt_error(
                    key,
                    "original bytes do not match the stored fingerprint",
                ));
            }
        }
        if analysis.is_none() && plan.package.as_ref().is_some_and(|p| p.detect_duplicates) {
            let bucket = candidates.entry((digest, contents.len())).or_default();
            let mut found = None;
            for (index, (expected, group)) in bucket.iter().enumerate() {
                let mut previous = plan.root_chain.open_source(&plan.root, group[0])?;
                if inspect(&previous)? != *expected {
                    return Err(Error::other(
                        "duplicate candidate changed; refresh and retry",
                    ));
                }
                let equal = crate::duplicates::equal(
                    contents.as_bytes(),
                    &mut previous,
                    contents.len(),
                    cancel,
                    |bytes| budget.map_or(Ok(()), |b| b.charge(bytes)),
                )?;
                if inspect(&previous)? != *expected {
                    return Err(Error::other(
                        "duplicate candidate changed during comparison; refresh and retry",
                    ));
                }
                if equal {
                    found = Some(index);
                    break;
                }
            }
            if let Some(index) = found {
                bucket[index].1.push(key);
            } else {
                bucket.push((stamp, vec![key]));
            }
        }
        sources.push((key, stamp, digest));
        if detail.aliases.contains_key(key) {
            continue;
        }
        let rendered;
        let mut frame_bytes = 2 * tag.len() + "<>\n\n</>\n\n".len();
        let body = if plan.legacy_recursive.is_some() {
            let lines = crate::source_span::lines(&contents).count();
            detail.before.bytes += contents.len();
            detail.before.lines += lines;
            detail.after = detail.before;
            detail.overhead_bytes += frame_bytes;
            contents.as_str()
        } else {
            let mut file = detail_transform::represent(
                key.as_path(),
                tag,
                &contents,
                &representation.coverage,
                representation.detail,
                cancel,
            )
            .map_err(|error| {
                if !excerpt || error.kind() == ErrorKind::Interrupted {
                    error
                } else {
                    excerpt_error(key, error)
                }
            })?;
            if prepass {
                detail.before.bytes += file.stats.before.bytes;
                detail.before.lines += file.stats.before.lines;
                detail.files.insert(key.clone(), file.stats);
                counts.files_written += 1;
                continue;
            }
            let framed = ai_text.is_some()
                && file.stats.actual.requires_rust()
                && file.stats.before.bytes != file.stats.after.bytes;
            if budget.is_some() {
                file.check_preview_size(plan.annotate_original_lines, framed, cancel)?;
            }
            rendered = if framed {
                crate::ai_text::render_fragments(
                    &file,
                    &contents,
                    plan.annotate_original_lines,
                    cancel,
                )?
                .into()
            } else {
                file.render(&contents, plan.annotate_original_lines, cancel)?
            };
            if ai_text.is_some() {
                frame_bytes = crate::ai_text::source_overhead(tag, rendered.len());
            }
            file.stats.overhead_bytes = rendered.len() - file.stats.after.bytes + frame_bytes;
            detail.overhead_bytes += file.stats.overhead_bytes;
            detail.before.bytes += file.stats.before.bytes;
            detail.before.lines += file.stats.before.lines;
            detail.after.bytes += file.stats.after.bytes;
            detail.after.lines += file.stats.after.lines;
            detail.files.insert(key.clone(), file.stats);
            rendered.as_ref()
        };
        if ai_text.is_none()
            && (plan.destination.is_in_root() || plan.headless_rows.is_some())
            && !unambiguous_frame(tag, body)
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "legacy framing for {:?} cannot be recognized reliably; choose an output path outside the project",
                    key.as_path()
                ),
            ));
        }
        if ai_text.is_some() {
            crate::ai_text::source(&mut output, tag, body)?;
        } else {
            writeln!(output, "<{tag}>\n{body}\n</{tag}>\n")?;
        }
        counts.files_written += 1;
    }
    cancel.check()?;
    report_render_progress(&mut progress, prepass, total, total);
    if let Some(analysis) = analysis {
        if sources != analysis.sources {
            return Err(Error::other(
                "selected sources changed during duplicate analysis; refresh and retry",
            ));
        }
        detail.duplicate_groups = analysis.detail.duplicate_groups.clone();
        detail.before = analysis.detail.before;
    } else {
        detail.duplicate_groups = candidates
            .into_values()
            .flatten()
            .map(|(_, group)| group)
            .filter(|group| group.len() > 1)
            .map(|group| group.into_iter().cloned().collect())
            .collect();
        detail.duplicate_groups.sort();
    }
    if plan.legacy_recursive.is_none() && counts.files_written == 0 {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "explicit selection has no usable files",
        ));
    }
    if let Some(options) = plan.package.as_ref().filter(|_| !prepass) {
        if options.mode == crate::project_summary::Mode::Detailed {
            let (rows, capped) = crate::project_summary::manifest_rows(&options.facts, cancel)?;
            for row in rows {
                let Some(name @ ("Cargo.toml" | "package.json")) =
                    row.key.as_path().file_name().and_then(|s| s.to_str())
                else {
                    continue;
                };
                cancel.check()?;
                let declarations = match read_manifest(plan, &row.key, name, &mut sources, cancel) {
                    Ok(declarations) => {
                        detail.incomplete_manifests += usize::from(!declarations.complete);
                        declarations.lines
                    }
                    Err(error)
                        if error.kind() == ErrorKind::Interrupted
                            || (budget.is_some() && error.kind() == ErrorKind::FileTooLarge) =>
                    {
                        return Err(error)
                    }
                    Err(error) => {
                        if plan.headless_rows.is_some()
                            && !matches!(
                                error.kind(),
                                ErrorKind::InvalidData | ErrorKind::FileTooLarge
                            )
                        {
                            return Err(error);
                        }
                        detail.incomplete_manifests += 1;
                        vec!["Dependency declarations unavailable (unreadable, changed or oversized)".into()]
                    }
                };
                manifests.insert(row.key.clone(), declarations);
            }
            detail.manifest_evidence_capped = capped;
        }
        let start = output.1;
        let mut summary = Vec::new();
        let sink: &mut dyn Write = if ai_text.is_some() {
            &mut summary
        } else {
            &mut output
        };
        if ai_text.is_none() || options.mode != crate::project_summary::Mode::Disabled {
            crate::project_summary::write(
                sink,
                options,
                plan.root.file_name(),
                &plan.entries,
                &manifests,
                &detail,
                cancel,
            )?;
        }
        if !summary.is_empty() {
            let text = std::str::from_utf8(&summary).map_err(Error::other)?;
            crate::ai_text::block(&mut output, "Project summary", text)?;
        }
        detail.overhead_bytes += output.1 - start;
    }
    if let Some(options) = ai_text {
        let start = output.1;
        crate::ai_text::delivery(
            &mut output,
            options,
            &plan.entries,
            &detail,
            plan.annotate_original_lines,
            cancel,
        )?;
        if plan.include_instructions {
            crate::ai_text::block(&mut output, "Task instructions", &plan.instructions)?;
        }
        output.write_all(crate::ai_text::END.as_bytes())?;
        detail.overhead_bytes += output.1 - start;
    } else {
        output.write_all(FOOTER.as_bytes())?;
        detail.overhead_bytes += FOOTER.len();
        if plan.include_instructions {
            let start = output.1;
            if plan.headless_rows.is_some() {
                // Match the strict tagged recognizer's legacy envelope
                // without changing either the composed text or GUI bytes.
                writeln!(
                    output,
                    "\n[Additional Commands]\n\n{}\n\n",
                    plan.instructions
                )?;
            } else {
                writeln!(output, "\n[Additional Commands]\n{}\n", plan.instructions)?;
            }
            detail.overhead_bytes += output.1 - start;
        }
    }
    detail.package_bytes = output.1;
    Ok(Rendered {
        counts,
        sources,
        detail,
    })
}

fn read_manifest<'a>(
    plan: &ExportPlan,
    key: &'a RelativeKey,
    name: &str,
    sources: &mut Vec<(&'a RelativeKey, Stamp, Fingerprint)>,
    cancel: &Cancellation,
) -> io::Result<crate::project_summary::Declarations> {
    cancel.check()?;
    let mut file = plan.root_chain.open_source(&plan.root, key)?;
    let stamp = inspect(&file)?;
    check_catalog_source(plan, key, stamp)?;
    if stamp.links != 1
        || key
            .as_path()
            .ancestors()
            .any(crate::catalog_policy::protected)
    {
        return Err(Error::other("protected or aliased manifest"));
    }
    plan.destination.check_source(stamp)?;
    let limit = crate::project_summary::MANIFEST_LIMIT;
    let mut bytes = Vec::new();
    read_chunks(
        (&mut file).take((limit + 1) as u64),
        cancel,
        plan.preview_budget.as_ref(),
        |chunk| bytes.extend_from_slice(chunk),
    )?;
    if inspect(&file)? != stamp || inspect(&plan.root_chain.open_source(&plan.root, key)?)? != stamp
    {
        return Err(Error::other("manifest changed while reading"));
    }
    if bytes.len() > limit {
        return Err(Error::new(
            if plan.headless_rows.is_some() {
                ErrorKind::FileTooLarge
            } else {
                ErrorKind::Other
            },
            "manifest exceeds limit",
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::new(ErrorKind::InvalidData, "manifest is not UTF-8"))?;
    if verified_wrapper(text.as_bytes()) {
        return Err(Error::other("manifest is a wrapper artifact"));
    }
    sources.push((key, stamp, fingerprint(text.as_bytes())?));
    Ok(crate::project_summary::declarations(name, &text))
}

fn combine_additional_commands<'a>(
    preset_texts: impl IntoIterator<Item = &'a str>,
    additional_commands: &str,
) -> String {
    let mut combined_additional = String::new();

    for preset_text in preset_texts {
        combined_additional.push('\n');
        combined_additional.push_str(preset_text.trim());
        combined_additional.push('\n');
    }

    if !additional_commands.trim().is_empty() {
        combined_additional.push('\n');
        combined_additional.push_str(additional_commands.trim());
        combined_additional.push('\n');
    }

    combined_additional
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{ContentRevision, OriginalLines, Selection};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn headless_commit_revalidates_live_inputs_and_keeps_previous_bytes() -> io::Result<()> {
        for change in [
            "write",
            "cancel",
            "source",
            "source link",
            "ignore",
            "ignore appears during destination hash",
            "ignore changes during destination hash",
            "recipe",
            "destination",
        ] {
            let temp = tempdir()?;
            let launch = temp.path();
            let root = launch.join("project");
            fs::create_dir(&root)?;
            let source = root.join("actual.rs");
            fs::write(&source, "fn original() {}\n")?;
            let ignore = root.join(".gitignore");
            if change == "ignore changes during destination hash" {
                fs::write(&ignore, "unused.rs\n")?;
            }
            let recipe = launch.join("config.toml");
            fs::write(&recipe, "version=1\n# before\n")?;
            let output = launch.join("export.txt");
            fs::write(&output, FOOTER)?;
            let settings = crate::context_cli::tests::resolved(
                &[
                    "--dir",
                    "project",
                    "--output",
                    "export.txt",
                    "--config",
                    "config.toml",
                    "--format",
                    "tagged",
                    "--allow-partial",
                    // Exercise the control guard, not the rendered-source
                    // guard: .gitignore is active but not a selected body.
                    "--ext",
                    "rs",
                ],
                launch,
            );
            let cancel = Cancellation::default();
            let prepared = crate::context_adapter::resolve(&settings, &cancel).unwrap();
            let baseline = prepared.baseline;
            let request = TagGenerationRequest {
                selection: prepared.selection,
                ..request(root.clone(), output.clone())
            };
            let plan = prepare_headless_plan(
                &request,
                &cancel,
                baseline.root.identity,
                prepared.package,
                baseline.publication,
                baseline.entries,
                BTreeMap::new(),
            )?;
            let result = publish_plan_checked(
                plan,
                &cancel,
                |_| {},
                |step| {
                    if change == "write" && step == Boundary::Write {
                        return Err(Error::other("synthetic writer failure"));
                    }
                    if step == Boundary::VerifyTemporary {
                        match change {
                            "cancel" => cancel.cancel(),
                            "source" => {
                                let modified = fs::metadata(&source)?.modified()?;
                                fs::write(&source, "fn modified() {}\n")?;
                                fs::OpenOptions::new()
                                    .write(true)
                                    .open(&source)?
                                    .set_modified(modified)?;
                            }
                            "source link" => fs::hard_link(&source, launch.join("new-alias.rs"))?,
                            "ignore" => fs::write(root.join(".gitignore"), "actual.rs\n")?,
                            "recipe" => fs::write(&recipe, "version=1\n# after\n")?,
                            "destination" => fs::write(&output, "external writer change")?,
                            _ => {}
                        }
                    }
                    if step == Boundary::VerifyDestination {
                        match change {
                            "ignore appears during destination hash" => {
                                fs::write(&ignore, "actual.rs\n")?
                            }
                            "ignore changes during destination hash" => {
                                let modified = fs::metadata(&ignore)?.modified()?;
                                fs::write(&ignore, "actual.rs\n")?;
                                fs::OpenOptions::new()
                                    .write(true)
                                    .open(&ignore)?
                                    .set_modified(modified)?;
                            }
                            _ => {}
                        }
                    }
                    Ok(())
                },
                |_, _| Ok(()),
                || crate::context_delivery::check_live(&settings, &baseline.controls, &cancel),
            );
            let error = result.expect_err(change);
            assert!(
                error.to_string().contains(match change {
                    "write" => "synthetic writer",
                    "cancel" => "cancel",
                    "source" | "source link" => "changed",
                    "ignore"
                    | "ignore appears during destination hash"
                    | "ignore changes during destination hash" => "Git ignore control",
                    "recipe" => "auxiliary input",
                    "destination" => "output changed",
                    _ => unreachable!(),
                }),
                "{change}: {error}"
            );
            assert_eq!(
                fs::read_to_string(&output)?,
                if change == "destination" {
                    "external writer change"
                } else {
                    FOOTER
                }
            );
            assert!(!launch.read_dir()?.any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(TEMP_PREFIX)));
        }
        Ok(())
    }

    fn request(root_dir: PathBuf, output_path: PathBuf) -> TagGenerationRequest {
        TagGenerationRequest {
            root_dir,
            selection: legacy(false, Vec::new()),
            output_path,
            additional_commands: String::new(),
            preset_texts: Vec::new(),
            composed_instructions: None,
            copy_to_clipboard: false,
            open_after: false,
        }
    }

    fn legacy(recursive: bool, ignored_folders: Vec<String>) -> SelectionPolicy {
        SelectionPolicy::LegacyExtensions {
            extensions: vec!["rs".to_string()],
            recursive,
            ignored_folders,
        }
    }

    fn selected(name: &str) -> Selection {
        Selection {
            key: RelativeKey::new(Path::new(name)).unwrap(),
            coverage: Coverage::Full,
            detail: None,
        }
    }

    fn package_fixture(mode: crate::project_summary::Mode) -> PackageOptions {
        use crate::catalog::{Entry, EntryKind, EntryState};
        let rows = [
            ("a.rs", EntryState::Admitted, EntryKind::File),
            ("b.rs", EntryState::Admitted, EntryKind::File),
            ("c.rs", EntryState::Admitted, EntryKind::File),
            ("Cargo.toml", EntryState::Admitted, EntryKind::File),
            ("package.json", EntryState::Admitted, EntryKind::File),
            ("node_modules", EntryState::Pruned, EntryKind::Directory),
            ("bad.rs", EntryState::Admitted, EntryKind::File),
        ]
        .into_iter()
        .map(|(name, state, kind)| Entry {
            key: selected(name).key,
            kind,
            state,
            reason: crate::catalog_policy::Reason::Ordinary,
            bytes: None,
            modified: None,
            identity: None,
            detection: Default::default(),
        })
        .collect();
        PackageOptions {
            ai_text_plan_complete: None,
            mode,
            facts: Arc::new(crate::project_summary::CatalogFacts {
                rows,
                detection: Default::default(),
            }),
            detect_duplicates: true,
            omit_duplicates: false,
            representatives: Default::default(),
            require_representative_equivalence: false,
        }
    }

    #[test]
    fn ai_text_disabled_summary_crlf_collisions_and_publication() -> io::Result<()> {
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?;
        let output = root.join("out.txt");
        let rust = "// π\r\n[End Source]\r\n</a.rs>";
        let js = "export const x = 1;\r\n";
        fs::write(root.join("a.rs"), rust)?;
        fs::write(root.join("alias.rs"), rust)?;
        fs::write(root.join("bad.rs"), [0xff])?;
        fs::write(root.join("web.js"), js)?;
        let mut req = request(root, output.clone());
        req.selection = SelectionPolicy::Explicit {
            files: ["web.js", "alias.rs", "bad.rs", "a.rs"]
                .map(selected)
                .to_vec(),
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        req.composed_instructions = Some("Explain π.".into());
        let cancel = Cancellation::default();
        let mut package = package_fixture(crate::project_summary::Mode::Disabled);
        package.omit_duplicates = true;
        let mut plan = prepare_bound_plan(&req, &cancel, |_| {}, None, Some(package))?;
        plan.use_ai_text(crate::ai_text::Options {
            overview: vec!["[End Project overview]".into()],
            plan_complete: true,
        })?;
        let mut bytes = Vec::new();
        let rendered = render_plan(&plan, &mut bytes, &cancel, |_| {})?;
        let expected = format!(
            concat!(
                "{}[Project overview: 22]\n[End Project overview]\n[End Project overview]\n",
                "[Source: \"a.rs\" {}]\n{}\n[End Source]\n",
                "[Source: \"web.js\" {}]\n{}\n[End Source]\n",
                "[Delivery]\n",
                "{{\"aliases\":1,\"complete\":false,\"frames\":2,\"incomplete_manifests\":0,\"manifest_evidence_capped\":false,\"original_line_numbers\":false,\"path_only\":0,\"plan_complete\":true,\"selected\":4,\"skips\":1}}\n",
                "{{\"actual\":\"Full source\",\"excerpt_ranges\":null,\"fallback\":null,\"omitted_bytes\":0,\"path\":\"a.rs\",\"requested\":\"Full source\",\"source_bytes\":{},\"source_lines\":3}}\n",
                "{{\"alias\":\"a.rs\",\"path\":\"alias.rs\"}}\n",
                "{{\"path\":\"bad.rs\",\"skip\":\"unsupported encoding\"}}\n",
                "{{\"actual\":\"Full source\",\"excerpt_ranges\":null,\"fallback\":null,\"omitted_bytes\":0,\"path\":\"web.js\",\"requested\":\"Full source\",\"source_bytes\":{},\"source_lines\":1}}\n",
                "[End Delivery]\n[Task instructions: 11]\nExplain π.\n[End Task instructions]\n{}"
            ),
            crate::ai_text::GUIDE, rust.len(), rust, js.len(), js, rust.len(), js.len(), crate::ai_text::END,
        );
        assert_eq!(bytes, expected.as_bytes());
        assert_eq!(
            rendered.detail.after.bytes + rendered.detail.overhead_bytes,
            bytes.len()
        );
        assert!(crate::file_ops::replaceable_wrapper(&bytes));
        publish_plan(plan, &cancel, |_| {}, |_| Ok(()))?;
        assert_eq!(fs::read(output)?, bytes);
        Ok(())
    }

    #[test]
    fn ai_text_checked_in_golden_with_summary_and_omissions() -> io::Result<()> {
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?.join("example");
        fs::create_dir(&root)?;
        fs::write(root.join("a.rs"), "// π\n[End Source]\n</a.rs>")?;
        fs::copy(root.join("a.rs"), root.join("alias.rs"))?;
        fs::write(root.join("notes.md"), "Not delivered.\n")?;
        fs::write(root.join("web.js"), "export const x = 1;\n")?;
        let mut path_only = selected("notes.md");
        path_only.detail = Some(Detail::PathOnly);
        let mut req = request(root.clone(), root.join("out.txt"));
        req.selection = SelectionPolicy::Explicit {
            files: vec![
                selected("web.js"),
                path_only,
                selected("alias.rs"),
                selected("a.rs"),
            ],
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        req.composed_instructions = Some("Explain π.".into());
        let cancel = Cancellation::default();
        let mut package = package_fixture(crate::project_summary::Mode::Compact);
        package.omit_duplicates = true;
        let facts = Arc::get_mut(&mut package.facts).unwrap();
        facts.detection.languages.extend([
            crate::detection::LanguageKind::Rust,
            crate::detection::LanguageKind::JavaScript,
        ]);
        facts
            .detection
            .projects
            .insert(crate::detection::ProjectKind::RustCargo);
        let mut plan = prepare_bound_plan(&req, &cancel, |_| {}, None, Some(package))?;
        plan.use_ai_text(crate::ai_text::Options {
            overview: vec!["[End Project overview]".into()],
            plan_complete: true,
        })?;
        let mut bytes = Vec::new();
        render_plan(&plan, &mut bytes, &cancel, |_| {})?;
        assert!(crate::file_ops::replaceable_wrapper(&bytes));
        assert_eq!(
            String::from_utf8(bytes).map_err(Error::other)?,
            include_str!("../tests/fixtures/ai-context-v2.txt"),
        );
        Ok(())
    }

    #[test]
    fn summary_modes_and_paged_preview_equal_safe_export() -> io::Result<()> {
        use crate::project_summary::{Mode, START};
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?;
        let output = root.join("out.txt");
        fs::write(root.join("a.rs"), "fn a() {}\r\n")?;
        fs::write(root.join("bad.rs"), [0xff])?;
        fs::write(root.join("Cargo.toml"), "[dependencies]\nhere = { path = '/not-in-metadata' }\n[workspace.dependencies]\nserde = '1'")?;
        fs::write(
            root.join("package.json"),
            r#"{"dependencies":{"tool":"workspace:*","sample":"syntheticOpaqueOnlyValue"}}"#,
        )?;
        let mut request = request(root.clone(), output.clone());
        request.selection = SelectionPolicy::Explicit {
            files: vec![selected("a.rs"), selected("bad.rs")],
            default_detail: Detail::Full,
            annotate_original_lines: true,
        };
        request.additional_commands = "Synthetic instruction".into();
        let cancel = Cancellation::default();
        let identity = DirectoryChain::capture(&root)?.leaf();
        for mode in Mode::ALL {
            let options = package_fixture(mode);
            let preview = crate::assembled_preview::load(
                request.clone(),
                options.clone(),
                identity,
                &cancel,
            )?;
            let plan =
                prepare_bound_plan(&request, &cancel, |_| {}, Some(identity), Some(options))?;
            let mut stream = Vec::new();
            let frozen = render_plan(&plan, &mut stream, &cancel, |_| {})?;
            assert_eq!(frozen.detail.package_bytes, preview.total_bytes);
            let saved = publish_plan(plan, &cancel, |_| {}, |_| Ok(()))?;
            let exported = fs::read_to_string(&output)?;
            assert_eq!(preview.pages.concat(), exported);
            assert_eq!(stream, exported.as_bytes());
            assert_eq!(preview.skipped, 1);
            assert!(verified_wrapper(exported.as_bytes()));
            assert!(
                crate::file_ops::replaceable_wrapper(exported.as_bytes()),
                "{mode:?}: {exported:?}"
            );
            assert!(!exported.contains("syntheticOpaqueOnlyValue"));
            assert_eq!(saved.detail.selected, 2);
            assert_eq!(saved.counts.files_written, 1);
            assert_eq!(
                saved.detail.skips.get(&selected("bad.rs").key),
                Some(&"unsupported encoding")
            );
            assert_eq!(exported.contains(START), mode != Mode::Disabled);
            assert_eq!(
                exported.contains("Included: \"a.rs\""),
                mode == Mode::Compact
            );
            assert_eq!(
                exported.contains("descendant contents and count unknown"),
                matches!(mode, Mode::Standard | Mode::Detailed)
            );
            assert_eq!(
                exported.contains("selected; skipped / not supplied"),
                matches!(mode, Mode::Standard | Mode::Detailed)
            );
            assert_eq!(
                exported.contains("path declaration (unresolved)"),
                mode == Mode::Detailed
            );
            assert_eq!(
                exported.contains("workspace declaration (unresolved)"),
                mode == Mode::Detailed
            );
            assert!(!exported.contains("/not-in-metadata"));
            assert!(!exported.contains(&*root.to_string_lossy()));
        }
        Ok(())
    }

    #[test]
    fn exact_aliases_require_equivalent_coverage_and_selected_representative() -> io::Result<()> {
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?;
        let output = root.join("out.txt");
        let bytes = b"fn a() {}\r\nfn b() {}\r\n";
        for name in ["a.rs", "b.rs", "c.rs", "d.rs", "e.txt", "unselected.rs"] {
            fs::write(root.join(name), bytes)?;
        }
        let mut excerpt = selected("c.rs");
        excerpt.coverage = Coverage::Excerpts {
            revision: ContentRevision(fingerprint(&bytes[..])?),
            lines: vec![crate::source_span::range(1, 1)],
        };
        let mut outline = selected("d.rs");
        outline.detail = Some(Detail::Outline);
        let mut fallback = selected("e.txt");
        fallback.detail = Some(Detail::Outline);
        let mut request = request(root.clone(), output.clone());
        request.selection = SelectionPolicy::Explicit {
            files: vec![
                selected("a.rs"),
                selected("b.rs"),
                excerpt,
                outline,
                fallback,
            ],
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        let cancel = Cancellation::default();
        let identity = DirectoryChain::capture(&root)?.leaf();
        let mut options = package_fixture(crate::project_summary::Mode::Disabled);
        let detection_only = generate_with_progress(
            request.clone(),
            &cancel,
            |_| {},
            Some(identity),
            Some(options.clone()),
            || {},
        )?;
        assert_eq!(detection_only.counts.files_written, 5);
        assert!(detection_only.detail.aliases.is_empty());
        options.omit_duplicates = true;
        options.representatives = [selected("b.rs").key, selected("unselected.rs").key]
            .into_iter()
            .collect();
        let generate = || {
            generate_with_progress(
                request.clone(),
                &cancel,
                |_| {},
                Some(identity),
                Some(options.clone()),
                || {},
            )
        };
        let first = generate()?;
        assert_eq!(
            first.detail.duplicate_groups,
            vec![vec![
                selected("a.rs").key,
                selected("b.rs").key,
                selected("c.rs").key,
                selected("d.rs").key,
                selected("e.txt").key,
            ]]
        );
        assert_eq!(first.counts.files_written, 4);
        assert!(first.detail.files[&selected("e.txt").key]
            .fallback
            .is_some());
        assert_eq!(
            first.detail.aliases,
            BTreeMap::from([(selected("a.rs").key, selected("b.rs").key)])
        );
        let text = fs::read_to_string(&output)?;
        assert!(text.contains("Alias \"a.rs\" -> \"b.rs\""));
        assert!(crate::file_ops::replaceable_wrapper(text.as_bytes()));
        assert!(text.contains("<b.rs>") && text.contains("<c.rs>"));
        assert!(!text.contains("<a.rs>") && !text.contains("Project types:"));
        fs::write(root.join("b.rs"), b"changed")?;
        let second = generate()?;
        assert!(second.detail.aliases.is_empty());
        assert_eq!(second.counts.files_written, 5);
        fs::write(root.join("c.rs"), b"stale excerpt")?;
        let prior = fs::read(&output)?;
        assert!(generate().unwrap_err().to_string().contains("stale"));
        assert_eq!(fs::read(&output)?, prior);
        Ok(())
    }

    #[test]
    fn input_changed_between_duplicate_passes_does_not_publish() -> io::Result<()> {
        let dir = tempdir()?;
        let root = dir.path().canonicalize()?;
        let output = root.join("out.txt");
        fs::write(root.join("a.rs"), "original")?;
        fs::write(root.join("b.rs"), "original")?;
        let mut request = request(root.clone(), output.clone());
        request.selection = SelectionPolicy::Explicit {
            files: vec![selected("a.rs"), selected("b.rs")],
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        generate_tag_output(request.clone())?;
        let saved = fs::read(&output)?;
        let cancel = Cancellation::default();
        let mut options = package_fixture(crate::project_summary::Mode::Disabled);
        options.omit_duplicates = true;
        let mut starts = 0;
        let error = generate_with_progress(
            request,
            &cancel,
            |progress| {
                if matches!(
                    progress,
                    Progress::Analyzing { processed: 0, .. }
                        | Progress::Rendering { processed: 0, .. }
                ) {
                    starts += 1;
                    if starts == 2 {
                        fs::write(root.join("b.rs"), "different").unwrap();
                    }
                }
            },
            None,
            Some(options),
            || {},
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("changed during duplicate analysis"));
        assert_eq!(fs::read(&output)?, saved);
        assert_eq!(fs::read_dir(&root)?.count(), 3);
        Ok(())
    }

    #[test]
    fn explicit_plan_is_exact_sorted_frozen_and_cannot_truncate() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let hidden = ".hidden/日本語";
        fs::create_dir(root.join(".hidden"))?;
        for file in ["README", "sibling.rs", hidden] {
            fs::write(root.join(file), "synthetic")?;
        }
        let output = root.join("existing.txt");
        let mut request = request(root.to_owned(), output.clone());
        let mut readme = selected("README");
        readme.detail = Some(Detail::Full);
        request.selection = SelectionPolicy::Explicit {
            files: vec![readme.clone(), selected(hidden), readme],
            default_detail: Detail::Compact,
            annotate_original_lines: false,
        };
        let plan = prepare_plan(&request, &Cancellation::default(), |_| {})?;
        fs::write(root.join("added.rs"), "not selected")?;
        let keys: Vec<_> = plan.entries.keys().map(RelativeKey::as_path).collect();
        assert_eq!(keys, [Path::new(hidden), Path::new("README")]);
        assert_eq!(plan.entries[&selected("README").key].detail, Detail::Full);
        assert_eq!(plan.entries[&selected(hidden).key].detail, Detail::Compact);
        let summary = generate_tag_output(request)?;
        let fallback = &summary.detail.files[&selected(hidden).key];
        assert_eq!(fallback.actual, Detail::Full);
        assert!(fallback.fallback.unwrap().contains("No syntax adapter"));
        assert_eq!(summary.counts.files_written, 2);
        let saved = fs::read_to_string(output)?;
        assert!(saved.contains("Compact source; using Full source"));
        assert!(!saved.contains("added.rs") && !saved.contains("sibling.rs"));
        Ok(())
    }

    #[test]
    fn explicit_empty_and_conflicting_coverage_or_revisions_are_invalid() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        fs::write(root.join("README"), "line")?;
        let full = selected("README");
        let excerpt = |fingerprint| Selection {
            coverage: Coverage::Excerpts {
                revision: ContentRevision([fingerprint; 32]),
                lines: vec![OriginalLines {
                    first: 1usize.try_into().unwrap(),
                    last: 1usize.try_into().unwrap(),
                }],
            },
            ..full.clone()
        };
        let mut request = request(root.to_owned(), root.join("result.txt"));
        for files in [
            vec![],
            vec![full.clone(), excerpt(1)],
            vec![excerpt(1), excerpt(2)],
        ] {
            request.selection = SelectionPolicy::Explicit {
                files,
                default_detail: Detail::Full,
                annotate_original_lines: false,
            };
            assert_eq!(
                prepare_plan(&request, &Cancellation::default(), |_| {})
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );
        }
        request.selection = SelectionPolicy::Explicit {
            files: vec![excerpt(1), excerpt(1)],
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        let plan = prepare_plan(&request, &Cancellation::default(), |_| {})?;
        assert_eq!(plan.entries[&full.key].coverage, excerpt(1).coverage);
        assert!(generate_tag_output(request)
            .unwrap_err()
            .to_string()
            .contains("stored fingerprint"));
        Ok(())
    }

    #[test]
    fn planning_stops_on_cancel_and_blocks_git_internals() -> io::Result<()> {
        let temp = tempdir()?;
        let git = temp.path().join(".git");
        fs::create_dir(&git)?;
        fs::write(git.join("secret.rs"), "fixture")?;
        let mut request = request(temp.path().to_owned(), temp.path().join("result.txt"));
        request.selection = SelectionPolicy::Explicit {
            files: vec![selected(".git/secret.rs")],
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        let cancel = Cancellation::default();
        assert_eq!(
            prepare_plan(&request, &cancel, |_| {}).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        request.root_dir = git;
        assert_eq!(
            prepare_plan(&request, &cancel, |_| {}).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        cancel.clone().cancel();
        assert_eq!(
            prepare_plan(&request, &cancel, |_| {}).unwrap_err().kind(),
            ErrorKind::Interrupted
        );
        Ok(())
    }

    #[test]
    fn summary_retains_identity_and_digest_from_the_committed_output_handle() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().canonicalize()?;
        let output = root.join("published-context.txt");
        fs::write(root.join("source.rs"), "fn synthetic_published() {}")?;

        let summary = generate_tag_output(request(root, output))?;
        let evidence = summary
            .published_artifact
            .expect("successful publication must retain handle evidence");
        assert!(evidence.path.is_absolute());
        let committed = crate::publication::open_file(&summary.output_path)?;
        let stamp = inspect(&committed)?;
        assert_eq!(evidence.path, summary.output_path);
        assert_eq!(evidence.identity, stamp.identity);
        assert_eq!(evidence.size, stamp.size);
        assert_eq!(evidence.fingerprint, fingerprint(&committed)?);
        Ok(())
    }

    #[test]
    fn progress_reports_unknown_discovery_and_measured_plan_analyze_and_write_counts(
    ) -> io::Result<()> {
        use crate::project_summary::Mode;

        let temp = tempdir()?;
        let root = temp.path().canonicalize()?;
        fs::write(root.join("a.rs"), "fn synthetic_a() {}")?;
        fs::write(root.join("b.rs"), "fn synthetic_b() {}")?;

        let legacy_request = request(root.clone(), root.join("legacy-output.txt"));
        let mut legacy_progress = Vec::new();
        let wall_started = Instant::now();
        let legacy_summary = generate_with_progress(
            legacy_request,
            &Cancellation::default(),
            |progress| legacy_progress.push(progress),
            None,
            None,
            || {},
        )?;
        assert!(legacy_summary.elapsed <= wall_started.elapsed());
        assert_eq!(
            legacy_progress
                .iter()
                .filter_map(|progress| match progress {
                    Progress::Planning { processed, total } => Some((*processed, *total)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(1, None), (2, None)]
        );
        assert_eq!(
            legacy_progress
                .iter()
                .filter_map(|progress| match progress {
                    Progress::Rendering { processed, total } => Some((*processed, *total)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(0, 2), (1, 2), (2, 2)]
        );

        let mut explicit_request = request(root.clone(), root.join("explicit-output.txt"));
        explicit_request.selection = SelectionPolicy::Explicit {
            files: vec![selected("a.rs"), selected("b.rs")],
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        let identity = DirectoryChain::capture(&root)?.leaf();
        let mut package = package_fixture(Mode::Disabled);
        package.omit_duplicates = true;
        let mut explicit_progress = Vec::new();
        generate_with_progress(
            explicit_request,
            &Cancellation::default(),
            |progress| explicit_progress.push(progress),
            Some(identity),
            Some(package),
            || {},
        )?;
        assert_eq!(
            explicit_progress
                .iter()
                .filter_map(|progress| match progress {
                    Progress::Planning { processed, total } => Some((*processed, *total)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(1, Some(2)), (2, Some(2))]
        );
        assert_eq!(
            explicit_progress
                .iter()
                .filter_map(|progress| match progress {
                    Progress::Analyzing { processed, total } => Some((*processed, *total)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(0, 2), (1, 2), (2, 2)]
        );
        assert_eq!(
            explicit_progress
                .iter()
                .filter_map(|progress| match progress {
                    Progress::Rendering { processed, total } => Some((*processed, *total)),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [(0, 2), (1, 2), (2, 2)]
        );
        assert_eq!(explicit_progress.last(), Some(&Progress::Publishing));
        Ok(())
    }

    #[test]
    fn cancellation_immediately_after_publication_keeps_saved_file_status() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().canonicalize()?;
        let output = root.join("result.txt");
        fs::write(root.join("source.rs"), "fn synthetic_after_publish() {}")?;
        let mut request = request(root, output.clone());
        request.copy_to_clipboard = true;
        let cancel = Cancellation::default();
        let wall_started = Instant::now();

        let result =
            generate_with_progress(request, &cancel, |_| {}, None, None, || cancel.cancel())?;
        assert_eq!(result.counts.files_written, 1);
        assert_eq!(
            result.clipboard,
            SecondaryStatus::Failed("context operation cancelled".into())
        );
        assert!(result.elapsed <= wall_started.elapsed());
        assert!(fs::read_to_string(output)?.contains("synthetic_after_publish"));
        Ok(())
    }

    #[test]
    fn generate_and_copy_rejects_a_replacement_at_the_published_path() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().canonicalize()?;
        let output = root.join("result.txt");
        let moved = root.join("published-before-replacement.txt");
        fs::write(root.join("source.rs"), "fn synthetic_copy() {}")?;
        let mut request = request(root, output.clone());
        request.copy_to_clipboard = true;

        let result = generate_with_progress(
            request,
            &Cancellation::default(),
            |_| {},
            None,
            None,
            || {
                fs::rename(&output, &moved).unwrap();
                fs::write(&output, "synthetic replacement").unwrap();
            },
        )?;
        assert_eq!(
            result.counts.files_written, 1,
            "the committed export remains successful"
        );
        assert!(matches!(
            result.clipboard,
            SecondaryStatus::Failed(ref error) if error.contains("replaced")
        ));
        assert_eq!(fs::read_to_string(&output)?, "synthetic replacement");
        assert!(fs::read_to_string(moved)?.contains("synthetic_copy"));
        Ok(())
    }

    const FOOTER: &str = concat!(
        "* The above is the current state of my project.\n",
        "* Each node above is an XML-wrapped code snippet using relative Windows-style file path tags.\n",
        "* Provide context above and below code changes to be explicit on where any change should occur.\n",
        "* Under text under [Additional Commands] should be read very carefully and followed absolutely\n",
    );

    #[test]
    fn legacy_no_match_and_all_invalid_utf8_keep_footer_only() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let output = root.join("result.txt");
        fs::write(root.join("upper.RS"), "excluded")?;
        let summary = generate_tag_output(request(root.to_owned(), output.clone()))?;
        assert_eq!(
            (summary.counts.files_written, summary.counts.files_skipped),
            (0, 0)
        );
        assert_eq!(fs::read(&output)?, FOOTER.as_bytes());

        fs::write(root.join("bad.rs"), [0xff])?;
        let summary = generate_tag_output(request(root.to_owned(), output.clone()))?;
        assert_eq!(
            (
                summary.counts.files_written,
                summary.counts.files_skipped,
                summary.counts.skipped_non_utf8_files
            ),
            (0, 1, 1)
        );
        assert_eq!(fs::read(output)?, FOOTER.as_bytes());
        Ok(())
    }

    #[test]
    fn legacy_preserves_native_tags_body_bytes_and_instruction_order() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        for dir in ["src", ".hidden", "src/TaRgEt"] {
            fs::create_dir(root.join(dir))?;
        }
        for name in [
            ".hidden/private.rs",
            "src/TaRgEt/ignored.rs",
            "src/upper.RS",
        ] {
            fs::write(root.join(name), "not included")?;
        }
        fs::write(root.join("src/日本語.rs"), "body\r\n")?;
        fs::write(root.join("src/a.rs"), "second")?;
        let commands = root.join("commands.txt");
        fs::write(&commands, "from file")?;
        let output = root.join("result.txt");
        let mut request = request(root.to_owned(), output.clone());
        request.selection = legacy(true, vec!["target".into()]);
        request.preset_texts = vec![" preset ".into()];
        request.additional_commands =
            crate::cli::resolve_additional_commands(Some(&commands), Some("inline")).unwrap();
        assert_eq!(generate_tag_output(request)?.counts.files_written, 2);
        let a = Path::new("src").join("a.rs");
        let unicode = Path::new("src").join("日本語.rs");
        let expected = format!(
            "<{a}>\nsecond\n</{a}>\n\n<{u}>\nbody\r\n\n</{u}>\n\n{FOOTER}\n[Additional Commands]\n\npreset\n\nfrom file\ninline\n\n\n",
            a = a.to_str().unwrap(),
            u = unicode.to_str().unwrap(),
        );
        assert_eq!(fs::read(output)?, expected.as_bytes());
        Ok(())
    }

    #[test]
    fn generate_tag_output_uses_custom_output_path_without_tags_output_txt() -> std::io::Result<()>
    {
        let temp = tempdir()?;
        let project = temp.path().join("project");
        fs::create_dir_all(project.join("src"))?;
        fs::write(project.join("src").join("main.rs"), "fn main() {}")?;
        let output_path = temp.path().join("project_context.txt");
        let mut request = request(project.clone(), output_path.clone());
        request.selection = legacy(true, Vec::new());

        let summary = generate_tag_output(request)?;

        assert_eq!(summary.output_path, output_path);
        assert_eq!(summary.counts.files_written, 1);
        assert_eq!(summary.counts.files_skipped, 0);
        assert!(output_path.exists());
        assert!(!temp.path().join("tags_output.txt").exists());
        assert!(!project.join("tags_output.txt").exists());
        let output = fs::read_to_string(output_path)?;
        assert!(output.contains("main.rs"));
        assert!(output.contains("fn main() {}"));

        Ok(())
    }

    #[test]
    fn generate_tag_output_honors_recursive_and_ignore_options() -> std::io::Result<()> {
        let temp = tempdir()?;
        let project = temp.path().join("project");
        fs::create_dir_all(project.join("src"))?;
        fs::write(project.join("src").join("main.rs"), "fn main() {}")?;
        fs::write(project.join("src").join("lib.rs"), "pub fn lib() {}")?;
        fs::create_dir_all(project.join("target"))?;
        fs::write(
            project.join("target").join("generated.rs"),
            "pub fn generated() {}",
        )?;
        let output_path = temp.path().join("context.txt");
        let mut request = request(project, output_path.clone());
        request.selection = legacy(true, vec!["target".to_string()]);

        let summary = generate_tag_output(request)?;

        assert_eq!(summary.counts.files_written, 2);
        assert!(summary.recursive);
        let output = fs::read_to_string(output_path)?;
        assert!(output.contains("main.rs"));
        assert!(output.contains("lib.rs"));
        assert!(!output.contains("generated.rs"));
        assert!(!output.contains("pub fn generated() {}"));

        Ok(())
    }

    #[test]
    fn preset_text_appears_before_additional_commands() -> std::io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().to_path_buf();
        fs::write(root.join("lib.rs"), "pub fn lib() {}")?;
        let output_path = root.join("ordered-tags.txt");
        let mut request = request(root, output_path.clone());
        request.preset_texts = vec!["preset instructions".to_string()];
        request.additional_commands = "manual instructions".to_string();

        generate_tag_output(request)?;

        let output = fs::read_to_string(output_path)?;
        let preset_index = output
            .find("preset instructions")
            .expect("preset text exists");
        let manual_index = output
            .find("manual instructions")
            .expect("manual command text exists");
        assert!(preset_index < manual_index);

        Ok(())
    }

    #[test]
    fn empty_additional_and_preset_text_does_not_add_additional_commands_block(
    ) -> std::io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().to_path_buf();
        fs::write(root.join("lib.rs"), "pub fn lib() {}")?;
        let output_path = root.join("no-extra-block.txt");
        let mut request = request(root, output_path.clone());
        request.preset_texts = vec!["   ".to_string(), "\n".to_string()];
        request.additional_commands = " \n\t ".to_string();

        generate_tag_output(request)?;

        let output = fs::read_to_string(output_path)?;
        assert_eq!(output.matches("[Additional Commands]").count(), 1);

        Ok(())
    }

    #[test]
    fn invalid_root_directory_returns_error() -> std::io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("missing");
        let output_path = temp.path().join("output.txt");

        let error = generate_tag_output(request(root, output_path)).expect_err("expected error");

        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        let file = temp.path().join("file");
        let output = temp.path().join("output.txt");
        fs::write(&file, "not a directory")?;
        assert_eq!(
            generate_tag_output(request(file, output.clone()))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert!(!output.exists());

        Ok(())
    }

    #[test]
    fn malformed_v1_metadata_never_authorizes_in_root_replacement() -> io::Result<()> {
        use crate::project_summary::{END, START};
        let temp = tempdir()?;
        let root = temp.path();
        fs::write(root.join("selected.rs"), "selected")?;
        let output = root.join("output.txt");
        for metadata in [
            "  Project: arbitrary loose metadata\n",
            "  Alias \"alias.rs\" -> \"absent.rs\"\n",
            "  Alias \"selected.rs\" -> \"selected.rs\"\n",
            "  Alias \"../escape.rs\" -> \"selected.rs\"\n",
            "  Project: \"sample\"\n  Project types: \n  Detected languages: \n  Selected: 2; emitted bodies: 1; aliases: 1; selected not delivered: 0\n",
            "  Project: \"sample\"\n  Project types: \n  Detected languages: \n  Selected: 1; emitted bodies: 1; aliases: 0; selected not delivered: 0\n  \"selected.rs\" — supplied Full source (whole-file selection)\n  \"../escape.rs\" — unselected; not supplied\n",
        ] {
            let fake = format!("<selected.rs>\nsource\n</selected.rs>\n\n{START}{metadata}{END}{FOOTER}");
            fs::write(&output, &fake)?;
            assert!(verified_wrapper(fake.as_bytes()), "old exclusion heuristic accepted {metadata}");
            assert!(!crate::file_ops::replaceable_wrapper(fake.as_bytes()));
            assert!(generate_tag_output(request(root.to_owned(), output.clone())).unwrap_err().to_string().contains("not a verified wrapper artifact"));
            assert_eq!(fs::read_to_string(&output)?, fake);
        }
        Ok(())
    }

    #[test]
    fn arbitrary_in_root_destination_is_not_evidence_of_previous_export() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        fs::write(root.join("selected.rs"), "selected")?;
        for dir in ["ignored", ".pruned"] {
            fs::create_dir(root.join(dir))?;
        }
        for name in [
            "unselected.txt",
            "ignored/file.rs",
            ".pruned/file.rs",
            "selected.rs",
        ] {
            let output = root.join(name);
            let forged = format!("ordinary source\n{FOOTER}");
            fs::write(&output, &forged)?;
            let mut req = request(root.into(), output.clone());
            req.selection = legacy(true, vec!["ignored".into()]);
            assert_eq!(
                generate_tag_output(req).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
            assert_eq!(fs::read_to_string(output)?, forged);
        }
        Ok(())
    }

    #[test]
    fn directory_only_output_spellings_cannot_replace_existing_outside_file() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let output = temp.path().join("outside.txt");
        fs::write(&output, "keep original outside file")?;
        for suffix in ["/", "/."].into_iter().chain(
            if cfg!(windows) {
                &["\\", "\\."][..]
            } else {
                &[]
            }
            .iter()
            .copied(),
        ) {
            let mut raw = output.as_os_str().to_owned();
            raw.push(suffix);
            let err = generate_tag_output(request(root.clone(), raw.into())).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::InvalidInput);
            assert_eq!(fs::read(&output)?, b"keep original outside file");
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_parent_alias_neither_bypasses_classification_nor_reexports_output() -> io::Result<()>
    {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("source.rs"), "keep")?;
        let created = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J", "alias", "project"])
            .current_dir(temp.path())
            .output()?;
        assert!(created.status.success(), "{created:?}");
        let alias = temp.path().join("alias");
        let err = generate_tag_output(request(root.clone(), alias.join("source.rs"))).unwrap_err();
        assert!(err.to_string().contains("not a verified wrapper artifact"));
        assert_eq!(fs::read(root.join("source.rs"))?, b"keep");

        let req = request(root.clone(), alias.join("context.rs"));
        generate_tag_output(req.clone())?;
        assert_eq!(generate_tag_output(req)?.counts.files_written, 1);
        assert_eq!(
            fs::read(root.join("context.rs"))?,
            format!("<source.rs>\nkeep\n</source.rs>\n\n{FOOTER}").as_bytes()
        );
        fs::remove_dir(alias)?;
        Ok(())
    }

    #[test]
    fn same_length_temp_tampering_with_restored_mtime_preserves_prior_output() -> io::Result<()> {
        use std::fs::{FileTimes, OpenOptions};
        let temp = tempdir()?;
        let root = temp.path();
        let output = root.join("context.txt");
        let req = request(root.into(), output.clone());
        generate_tag_output(req.clone())?;
        fs::write(root.join("source.rs"), "new content")?;
        let cancel = Cancellation::default();
        let plan = prepare_plan(&req, &cancel, |_| {})?;
        let err = publish_plan(
            plan,
            &cancel,
            |_| {},
            |step| {
                if step == Boundary::Publish {
                    let sibling = fs::read_dir(root)?
                        .filter_map(Result::ok)
                        .find(|entry| {
                            entry
                                .file_name()
                                .as_encoded_bytes()
                                .starts_with(TEMP_PREFIX.as_bytes())
                        })
                        .expect("expected a live temporary sibling");
                    let mut tamper = OpenOptions::new().write(true).open(sibling.path())?;
                    let original = tamper.metadata()?;
                    tamper.write_all(b"!")?;
                    tamper.set_times(FileTimes::new().set_modified(original.modified()?))?;
                    assert_eq!(tamper.metadata()?.len(), original.len());
                    assert_eq!(tamper.metadata()?.modified()?, original.modified()?);
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("content changed after rendering"),
            "{err}"
        );
        assert_eq!(fs::read(output)?, FOOTER.as_bytes());
        assert_eq!(fs::read_dir(root)?.count(), 2);
        Ok(())
    }

    #[test]
    fn ambiguous_source_body_refuses_in_root_but_preserves_legacy_bytes_outside() -> io::Result<()>
    {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let output = root.join("context.txt");
        let req = request(root.clone(), output.clone());
        generate_tag_output(req.clone())?;
        for body in ["first\n</source.rs>\n\nlast", "first\n</source.rs>\n"] {
            fs::write(root.join("source.rs"), body)?;
            let err = generate_tag_output(req.clone()).unwrap_err();
            assert!(err
                .to_string()
                .contains("choose an output path outside the project"));
            assert_eq!(fs::read(&output)?, FOOTER.as_bytes());
            let outside = temp.path().join("outside.txt");
            generate_tag_output(request(root.clone(), outside.clone()))?;
            assert_eq!(
                fs::read(outside)?,
                format!("<source.rs>\n{body}\n</source.rs>\n\n{FOOTER}").as_bytes()
            );
        }
        assert_eq!(fs::read_dir(root)?.count(), 2);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unrecognizable_path_refuses_in_root_but_keeps_native_bytes_outside() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let name = "angle>bracket.rs";
        fs::write(root.join(name), "body")?;
        let output = root.join("context.txt");
        let err = generate_tag_output(request(root.clone(), output.clone())).unwrap_err();
        assert!(err
            .to_string()
            .contains("choose an output path outside the project"));
        assert!(!output.exists());
        let outside = temp.path().join("outside.txt");
        generate_tag_output(request(root, outside.clone()))?;
        assert_eq!(
            fs::read(outside)?,
            format!("<{name}>\nbody\n</{name}>\n\n{FOOTER}").as_bytes()
        );
        Ok(())
    }

    #[test]
    fn outside_hardlink_to_pruned_source_is_refused() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir_all(root.join(".pruned"))?;
        let source = root.join(".pruned/source.rs");
        fs::write(&source, "keep")?;
        let output = temp.path().join("outside.txt");
        fs::hard_link(&source, &output)?;
        assert_eq!(
            generate_tag_output(request(root, output.clone()))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(fs::read(&source)?, b"keep");
        assert_eq!(fs::read(&output)?, b"keep");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuses_output_symlink_even_outside_project() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let source = root.join("source.rs");
        fs::write(&source, "keep")?;
        let output = temp.path().join("alias.txt");
        std::os::unix::fs::symlink(&source, &output)?;
        assert_eq!(
            generate_tag_output(request(root, output.clone()))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert!(fs::symlink_metadata(output)?.is_symlink());
        assert_eq!(fs::read(source)?, b"keep");
        Ok(())
    }

    #[test]
    fn replacement_excludes_current_other_and_temporary_artifacts() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let output = root.join("context.rs");
        let previous = root.join("previous.rs");
        fs::write(root.join("source.rs"), "original")?;
        generate_tag_output(request(root.into(), output.clone()))?;
        fs::rename(&output, &previous)?;
        generate_tag_output(request(root.into(), output.clone()))?;
        fs::write(root.join(".cfw-export-abandoned.rs"), "abandoned")?;
        fs::write(root.join("source.rs"), "edited")?;
        let req = request(root.into(), output.clone());
        let cancel = Cancellation::default();
        let plan = prepare_plan(&req, &cancel, |_| {})?;
        let mut preview = Vec::new();
        assert_eq!(
            render_plan(&plan, &mut preview, &cancel, |_| {})?
                .counts
                .files_written,
            1
        );
        let result = publish_plan(plan, &cancel, |_| {}, |_| Ok(()))?;
        assert_eq!(result.counts.files_written, 1);
        assert_eq!(fs::read(&output)?, preview);
        assert_eq!(
            preview,
            format!("<source.rs>\nedited\n</source.rs>\n\n{FOOTER}").as_bytes()
        );
        assert!(fs::read_to_string(previous)?.contains("original"));
        Ok(())
    }

    #[test]
    fn explicit_full_exports_extensionless_but_no_usable_entry_preserves_previous() -> io::Result<()>
    {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let output = temp.path().join("outside.txt");
        fs::write(&output, "intentional replacement")?;
        fs::write(root.join("README"), "support")?;
        let mut req = request(root.clone(), output.clone());
        req.selection = SelectionPolicy::Explicit {
            files: vec![selected("README")],
            default_detail: Detail::Full,
            annotate_original_lines: false,
        };
        assert_eq!(generate_tag_output(req.clone())?.counts.files_written, 1);
        let saved = fs::read(&output)?;
        fs::write(root.join("README"), [0xff])?;
        assert!(generate_tag_output(req)
            .unwrap_err()
            .to_string()
            .contains("no usable"));
        assert_eq!(fs::read(output)?, saved);
        Ok(())
    }

    #[test]
    fn explicit_detail_output_accounts_for_every_byte_without_editing_source() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        let path = root.join("lib.rs");
        let output = root.join("out.txt");
        let source = "/// π\r\npub fn a() {42;}\r\n";
        fs::write(&path, source)?;
        let before = fingerprint(fs::read(&path)?.as_slice())?;
        let mut req = request(root, output.clone());
        req.additional_commands = "Synthetic instruction".into();
        for annotate_original_lines in [false, true] {
            req.selection = SelectionPolicy::Explicit {
                files: vec![selected("lib.rs")],
                default_detail: Detail::Outline,
                annotate_original_lines,
            };
            let summary = generate_tag_output(req.clone())?;
            let contents = fs::read_to_string(&output)?;
            let view = &summary.detail.files[&selected("lib.rs").key];
            assert_eq!(view.actual, Detail::Outline);
            assert_eq!(
                view.before,
                SourceSize {
                    bytes: source.len(),
                    lines: 2
                }
            );
            assert_eq!(
                view.after,
                SourceSize {
                    bytes: source.len() - 3,
                    lines: 2
                }
            );
            assert_eq!(
                summary.detail.after.bytes + summary.detail.overhead_bytes,
                contents.len()
            );
            let first = if annotate_original_lines {
                "[L1] /// π\r\n"
            } else {
                "/// π\r\n"
            };
            assert!(contents.starts_with(&format!("<lib.rs>\n{first}")));
            assert!(contents.contains("\n[lib.rs: omitted implementation (original lines 2-2)]\n"));
            assert_eq!(fingerprint(fs::read(&path)?.as_slice())?, before);
        }
        Ok(())
    }

    #[test]
    fn incompatible_excerpt_rejected_and_path_only_still_checks_revision() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().join("project");
        fs::create_dir(&root)?;
        fs::write(root.join("lib.rs"), "fn changed() {}")?;
        let mut req = request(root, temp.path().join("out.txt"));
        let mut file = selected("lib.rs");
        file.coverage = Coverage::Excerpts {
            revision: ContentRevision([0; 32]),
            lines: vec![crate::source_span::range(1, 1)],
        };
        for mode in [Detail::Outline, Detail::PublicInterface, Detail::PathOnly] {
            req.selection = SelectionPolicy::Explicit {
                files: vec![file.clone()],
                default_detail: mode,
                annotate_original_lines: true,
            };
            let error = generate_tag_output(req.clone()).unwrap_err();
            if mode == Detail::PathOnly {
                assert!(error.to_string().contains("stale or unusable"));
            } else {
                assert_eq!(error.kind(), ErrorKind::InvalidInput);
                assert!(error.to_string().contains("explicit whole-file coverage"));
            }
            assert!(!req.output_path.exists());
        }
        Ok(())
    }

    #[test]
    fn prepublication_failures_and_cancellation_preserve_output() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let output = root.join("context.rs");
        fs::write(root.join("source.rs"), "original")?;
        let req = request(root.into(), output.clone());
        generate_tag_output(req.clone())?;
        let saved = fs::read(&output)?;
        fs::write(root.join("source.rs"), "edited")?;
        for failure in [Boundary::Write, Boundary::Finalize, Boundary::Publish] {
            let cancel = Cancellation::default();
            let plan = prepare_plan(&req, &cancel, |_| {})?;
            let error = publish_plan(
                plan,
                &cancel,
                |_| {},
                |step| {
                    if step == failure {
                        if step == Boundary::Publish {
                            cancel.cancel();
                        } else {
                            return Err(Error::other("injected I/O failure"));
                        }
                    }
                    Ok(())
                },
            )
            .unwrap_err();
            assert_eq!(
                error.kind(),
                if failure == Boundary::Publish {
                    ErrorKind::Interrupted
                } else {
                    ErrorKind::Other
                }
            );
            assert_eq!(fs::read(&output)?, saved);
            assert_eq!(fs::read_dir(root)?.count(), 2);
        }
        let cancel = Cancellation::default();
        let plan = prepare_plan(&req, &cancel, |_| {})?;
        let result = publish_plan(
            plan,
            &cancel,
            |_| {},
            |step| {
                if step == Boundary::Committed {
                    cancel.cancel();
                }
                Ok(())
            },
        )?;
        assert_eq!(result.counts.files_written, 1);
        assert!(fs::read_to_string(output)?.contains("edited"));
        Ok(())
    }

    #[test]
    fn cancel_during_temp_verification_preserves_prior_output_and_cleans_temp() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let output = root.join("context.txt");
        fs::write(root.join("source.rs"), "original")?;
        let req = request(root.into(), output.clone());
        generate_tag_output(req.clone())?;
        let saved = fs::read(&output)?;

        fs::write(root.join("source.rs"), "x".repeat(64 * 1024))?;
        let cancel = Cancellation::default();
        let plan = prepare_plan(&req, &cancel, |_| {})?;
        let mut cancelled_during_verification = false;
        let error = publish_plan(
            plan,
            &cancel,
            |_| {},
            |step| {
                if step == Boundary::VerifyTemporary {
                    cancelled_during_verification = true;
                    cancel.cancel();
                }
                Ok(())
            },
        )
        .unwrap_err();

        assert!(
            cancelled_during_verification,
            "temporary verification hook was not reached"
        );
        assert_eq!(error.kind(), ErrorKind::Interrupted);
        assert_eq!(fs::read(&output)?, saved);
        assert_eq!(fs::read_dir(root)?.count(), 2, "temporary sibling leaked");
        Ok(())
    }

    #[test]
    fn destination_changed_during_temporary_verification_is_not_clobbered() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let output = root.join("context.txt");
        let moved = root.join("previous.txt");
        let req = request(root.into(), output.clone());
        generate_tag_output(req.clone())?;
        fs::write(root.join("source.rs"), "new context")?;
        let cancel = Cancellation::default();
        let plan = prepare_plan(&req, &cancel, |_| {})?;
        let error = publish_plan(
            plan,
            &cancel,
            |_| {},
            |step| {
                if step == Boundary::VerifyTemporary {
                    fs::rename(&output, &moved)?;
                    fs::write(&output, "external replacement")?;
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("output changed since planning"),
            "{error}"
        );
        assert_eq!(fs::read(&output)?, b"external replacement");
        assert_eq!(fs::read(&moved)?, FOOTER.as_bytes());
        assert_eq!(fs::read_dir(root)?.count(), 3);
        Ok(())
    }

    #[test]
    fn destination_changed_before_publish_is_not_clobbered() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let output = root.join("context.txt");
        let req = request(root.into(), output.clone());
        let cancel = Cancellation::default();
        for existed in [false, true] {
            if existed {
                generate_tag_output(req.clone())?;
            }
            let plan = prepare_plan(&req, &cancel, |_| {})?;
            let error = publish_plan(
                plan,
                &cancel,
                |_| {},
                |step| {
                    if step == Boundary::Publish {
                        if existed {
                            fs::rename(&output, root.join("moved.txt"))?;
                        }
                        fs::write(&output, "externally created source")?;
                    }
                    Ok(())
                },
            )
            .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
            assert_eq!(fs::read(&output)?, b"externally created source");
            fs::remove_file(&output)?;
        }
        assert_eq!(fs::read(root.join("moved.txt"))?, FOOTER.as_bytes());
        Ok(())
    }

    #[test]
    fn source_changed_after_render_does_not_replace_previous_output() -> io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path();
        let source = root.join("source.rs");
        let output = root.join("context.txt");
        fs::write(&source, "original")?;
        let req = request(root.into(), output.clone());
        generate_tag_output(req.clone())?;
        let saved = fs::read(&output)?;
        let cancel = Cancellation::default();
        let plan = prepare_plan(&req, &cancel, |_| {})?;
        let err = publish_plan(
            plan,
            &cancel,
            |_| {},
            |step| {
                if step == Boundary::Publish {
                    fs::write(&source, "external edit")?;
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("changed; refresh"));
        assert_eq!(fs::read(&output)?, saved);
        Ok(())
    }

    #[test]
    fn output_path_pointing_at_existing_directory_returns_error() -> std::io::Result<()> {
        let temp = tempdir()?;
        let root = temp.path().to_path_buf();
        let output_dir = root.join("output-dir");
        fs::create_dir(&output_dir)?;

        let error = generate_tag_output(request(root, output_dir)).expect_err("expected error");

        assert_eq!(error.kind(), ErrorKind::InvalidInput);

        Ok(())
    }
}
