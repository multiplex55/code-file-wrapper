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
    fingerprint, inspect, Destination, DirectoryChain, Fingerprint, Stamp, TEMP_PREFIX,
};
use crate::utils::copy_to_clipboard;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, BufWriter, Error, ErrorKind, Read, Write};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

/// Request data needed to generate a tagged output file.
#[derive(Debug, Clone)]
pub struct TagGenerationRequest {
    pub root_dir: PathBuf,
    pub selection: SelectionPolicy,
    pub output_path: PathBuf,
    pub additional_commands: String,
    pub preset_texts: Vec<String>,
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

pub(crate) fn prepare_plan(
    request: &TagGenerationRequest,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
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
    let destination = Destination::classify(&root_chain, &request.output_path)?;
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
                        candidates: entries.len(),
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
            for (index, key) in entries.keys().enumerate() {
                cancel.check()?;
                source_path(&root, key).map_err(|error| match entries[key].coverage {
                    Coverage::Excerpts { .. } => excerpt_error(key, error),
                    Coverage::Full => error,
                })?;
                progress(Progress::Planning {
                    candidates: index + 1,
                });
            }
            None
        }
    };
    cancel.check()?;
    Ok(ExportPlan {
        root,
        root_chain,
        entries,
        legacy_recursive,
        annotate_original_lines,
        destination,
        output_path: request.output_path.clone(),
        instructions: combine_additional_commands(
            request.preset_texts.iter().map(String::as_str),
            &request.additional_commands,
        ),
    })
}

/// Summary returned after tagged output generation completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationSummary {
    pub output_path: PathBuf,
    pub counts: WriteFolderTagsSummary,
    pub recursive: bool,
    pub clipboard: SecondaryStatus,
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
}

/// Generates tagged output for a request without displaying GUI dialogs.
pub fn generate_tag_output(request: TagGenerationRequest) -> io::Result<GenerationSummary> {
    generate_with_progress(request, &Cancellation::default(), |_| {}, None, || {})
}

/// GUI and CLI share the same planner and publication path. A GUI snapshot
/// additionally binds the catalog's validated directory identity.
pub(crate) fn generate_with_progress(
    request: TagGenerationRequest,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
    expected_root: Option<crate::publication::Identity>,
    copying: impl FnOnce(),
) -> io::Result<GenerationSummary> {
    let mut plan = prepare_plan(&request, cancel, &mut progress)?;
    if expected_root.is_some_and(|id| id != plan.root_chain.leaf()) {
        return Err(Error::other(
            "project directory changed; reload it before exporting",
        ));
    }
    if expected_root.is_some() {
        plan.output_path = plan.destination.path().to_owned();
    }
    let mut result = publish_plan(plan, cancel, progress, |_| Ok(()))?;
    if request.copy_to_clipboard {
        copying();
        result.clipboard = match cancel
            .check()
            .and_then(|()| copy_to_clipboard(&result.output_path.to_string_lossy()))
        {
            Ok(_) => SecondaryStatus::Succeeded,
            Err(err) => SecondaryStatus::Failed(err.to_string()),
        };
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Write,
    Finalize,
    Publish,
    VerifyTemporary,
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
    mut progress: impl FnMut(Progress),
    mut boundary: impl FnMut(Boundary) -> io::Result<()>,
) -> io::Result<GenerationSummary> {
    cancel.check()?;
    let mut temporary = plan.destination.temporary()?;
    let (rendered, expected_bytes) = {
        let mut writer = HashingWriter {
            sink: BufWriter::new(temporary.file_mut()),
            hash: Sha256::new(),
        };
        let rendered = render_plan(&plan, &mut writer, cancel, &mut progress)?;
        boundary(Boundary::Write)?;
        writer.flush()?;
        (rendered, writer.hash.finalize().into())
    };
    boundary(Boundary::Finalize)?;
    temporary.file().sync_all()?;
    let finalized = inspect(temporary.file())?;
    progress(Progress::Publishing);
    boundary(Boundary::Publish)?;
    plan.root_chain.check()?;
    for (key, stamp, digest) in &rendered.sources {
        cancel.check()?;
        let mut file = plan.root_chain.open_source(&plan.root, key)?;
        if inspect(&file)? != *stamp
            || fingerprint(&mut file)? != *digest
            || inspect(&file)? != *stamp
            || inspect(&plan.root_chain.open_source(&plan.root, key)?)? != *stamp
        {
            return Err(Error::other(format!(
                "source {:?} changed; refresh and retry",
                key.as_path()
            )));
        }
    }
    let counts = rendered.counts;
    let detail = rendered.detail;
    plan.destination
        .publish(temporary, finalized, expected_bytes, cancel, || {
            boundary(Boundary::VerifyTemporary)
        })?;
    // The publication syscall is the commit point, not the caller's next poll.
    let _ = boundary(Boundary::Committed);
    Ok(GenerationSummary {
        output_path: plan.output_path.clone(),
        counts,
        recursive: plan.legacy_recursive.unwrap_or(false),
        clipboard: SecondaryStatus::NotRequested,
        detail,
    })
}

#[derive(Debug)]
pub(crate) struct Rendered<'a> {
    pub(crate) counts: WriteFolderTagsSummary,
    sources: Vec<(&'a RelativeKey, Stamp, Fingerprint)>,
    pub(crate) detail: PackageDetail,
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
    mut output: impl Write,
    cancel: &Cancellation,
    mut progress: impl FnMut(Progress),
) -> io::Result<Rendered<'a>> {
    let mut counts = WriteFolderTagsSummary::default();
    let mut sources = Vec::new();
    let mut detail = PackageDetail::default();
    for (index, (key, representation)) in plan.entries.iter().enumerate() {
        progress(Progress::Rendering {
            processed: index,
            total: plan.entries.len(),
        });
        cancel.check()?;
        let excerpt = matches!(representation.coverage, Coverage::Excerpts { .. });
        let Some(tag) = key.as_path().to_str() else {
            if excerpt {
                return Err(excerpt_error(key, "path is not UTF-8"));
            }
            counts.files_skipped += 1;
            counts.skipped_non_utf8_paths += 1;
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
            continue;
        }
        let mut file = match plan.root_chain.open_source(&plan.root, key) {
            Ok(file) => file,
            Err(err) if excerpt => return Err(excerpt_error(key, err)),
            Err(err) if err.kind() != ErrorKind::InvalidInput => {
                counts.files_skipped += 1;
                eprintln!("Skipping {:?}: {err}", key.as_path());
                continue;
            }
            Err(err) => return Err(err),
        };
        let stamp = inspect(&file)?;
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
        let mut contents = String::new();
        let read = if excerpt {
            (&mut file)
                .take((crate::search::RETRY_LIMIT + 1) as u64)
                .read_to_string(&mut contents)
        } else {
            file.read_to_string(&mut contents)
        };
        if inspect(&file)? != stamp
            || inspect(&plan.root_chain.open_source(&plan.root, key)?)? != stamp
        {
            return Err(Error::other(format!(
                "source {:?} changed while reading; refresh and retry",
                key.as_path()
            )));
        }
        if let Err(err) = read {
            if excerpt {
                return Err(excerpt_error(key, err));
            }
            counts.files_skipped += 1;
            counts.skipped_non_utf8_files += usize::from(err.kind() == ErrorKind::InvalidData);
            eprintln!("Skipping {:?}: {err}", key.as_path());
            continue;
        }
        if verified_wrapper(contents.as_bytes()) {
            if excerpt {
                return Err(excerpt_error(key, "source is a wrapper artifact"));
            }
            continue;
        }
        let digest = fingerprint(contents.as_bytes())?;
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
        let rendered;
        let frame_bytes = 2 * tag.len() + "<>\n\n</>\n\n".len();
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
            rendered = file.render(&contents, plan.annotate_original_lines, cancel)?;
            file.stats.overhead_bytes = rendered.len() - file.stats.after.bytes + frame_bytes;
            detail.overhead_bytes += file.stats.overhead_bytes;
            detail.before.bytes += file.stats.before.bytes;
            detail.before.lines += file.stats.before.lines;
            detail.after.bytes += file.stats.after.bytes;
            detail.after.lines += file.stats.after.lines;
            detail.files.insert(key.clone(), file.stats);
            rendered.as_ref()
        };
        if plan.destination.is_in_root() && !unambiguous_frame(tag, body) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "legacy framing for {:?} cannot be recognized reliably; choose an output path outside the project",
                    key.as_path()
                ),
            ));
        }
        writeln!(output, "<{tag}>\n{body}\n</{tag}>\n")?;
        counts.files_written += 1;
        sources.push((key, stamp, digest));
    }
    cancel.check()?;
    if plan.legacy_recursive.is_none() && counts.files_written == 0 {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "explicit selection has no usable files",
        ));
    }
    output.write_all(FOOTER.as_bytes())?;
    detail.overhead_bytes += FOOTER.len();
    if !plan.instructions.trim().is_empty() {
        writeln!(output, "\n[Additional Commands]\n{}\n", plan.instructions)?;
        detail.overhead_bytes += "\n[Additional Commands]\n\n\n".len() + plan.instructions.len();
    }
    Ok(Rendered {
        counts,
        sources,
        detail,
    })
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

    fn request(root_dir: PathBuf, output_path: PathBuf) -> TagGenerationRequest {
        TagGenerationRequest {
            root_dir,
            selection: legacy(false, Vec::new()),
            output_path,
            additional_commands: String::new(),
            preset_texts: Vec::new(),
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
