//! Shared output generation orchestration.
//!
//! This module is the single generation path used by both GUI and CLI entry points. Each
//! caller translates user input into a [`TagGenerationRequest`] and then calls
//! [`generate_tag_output`] to scan files, write tagged output, append preset/manual text,
//! and optionally copy the result to the clipboard.
//!
//! # Architecture Notes
//! - GUI and CLI flows should build requests instead of generating output independently.
//! - [`generate_tag_output`] validates generation-level inputs such as the root directory and output path.
//! - `file_ops.rs` remains limited to scanning and writing files; it does not own defaults or UI/CLI behavior.
//! - Output paths are caller-selected: both current entry points default to `tags_output.txt`, but both can override it.
//! - Callers remain responsible for presenting dialogs, printing summaries, or opening generated files.

use crate::context::{Cancellation, Coverage, Detail, Progress, RelativeKey, SelectionPolicy};
use crate::file_ops::{
    append_additional_commands, discover_legacy, source_path, write_legacy_plan,
};
use crate::utils::copy_to_clipboard;
use std::collections::BTreeMap;
use std::io::{self, Error, ErrorKind};
use std::path::{Path, PathBuf};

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
    entries: BTreeMap<RelativeKey, Representation>,
    legacy_recursive: Option<bool>,
    output: PathBuf,
    instructions: String,
}

impl ExportPlan {
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn entries(&self) -> &BTreeMap<RelativeKey, Representation> {
        &self.entries
    }

    pub(crate) fn output(&self) -> &Path {
        &self.output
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
    let mut entries = BTreeMap::new();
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
        } => {
            if files.is_empty() {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "explicit selection is empty",
                ));
            }
            for file in files {
                cancel.check()?;
                if let Coverage::Excerpts { lines, .. } = &file.coverage {
                    if lines.is_empty() || lines.iter().any(|line| line.first > line.last) {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            "invalid original excerpt ranges",
                        ));
                    }
                }
                let representation = Representation {
                    coverage: file.coverage.clone(),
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
                source_path(&root, key)?;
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
        entries,
        legacy_recursive,
        output: request.output_path.clone(),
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
    pub files_written: usize,
    pub files_skipped: usize,
    pub skipped_non_utf8_files: usize,
    pub skipped_non_utf8_paths: usize,
    pub recursive: bool,
}

/// Generates tagged output for a request without displaying GUI dialogs.
pub fn generate_tag_output(request: TagGenerationRequest) -> std::io::Result<GenerationSummary> {
    let plan = prepare_plan(&request, &Cancellation::default(), |_| {})?;
    let recursive = plan.legacy_recursive().ok_or_else(|| {
        Error::new(ErrorKind::Unsupported, "explicit export (including excerpt and detail rendering) is not supported by the legacy writer")
    })?;

    if request.output_path.is_dir() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "output_path must not point to an existing directory",
        ));
    }

    let write_summary = write_legacy_plan(&plan)?;

    if !plan.instructions.trim().is_empty() {
        append_additional_commands(plan.output(), &plan.instructions)?;
    }

    if request.copy_to_clipboard {
        let output_path_string = request.output_path.to_string_lossy();
        copy_to_clipboard(&output_path_string)?;
    }

    let _ = request.open_after;

    Ok(GenerationSummary {
        output_path: request.output_path,
        files_written: write_summary.files_written,
        files_skipped: write_summary.files_skipped,
        skipped_non_utf8_files: write_summary.skipped_non_utf8_files,
        skipped_non_utf8_paths: write_summary.skipped_non_utf8_paths,
        recursive,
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
        fs::create_dir(root.join(".hidden"))?;
        for file in ["README", "sibling.rs", ".hidden/日本語"] {
            fs::write(root.join(file), "synthetic")?;
        }
        let output = root.join("existing.txt");
        fs::write(&output, "keep me")?;
        let mut request = request(root.to_owned(), output.clone());
        let mut readme = selected("README");
        readme.detail = Some(Detail::Full);
        request.selection = SelectionPolicy::Explicit {
            files: vec![readme.clone(), selected(".hidden/日本語"), readme],
            default_detail: Detail::Reduced,
        };
        let plan = prepare_plan(&request, &Cancellation::default(), |_| {})?;
        fs::write(root.join("added.rs"), "not selected")?;
        let keys: Vec<_> = plan.entries().keys().map(RelativeKey::as_path).collect();
        assert_eq!(keys, [Path::new(".hidden/日本語"), Path::new("README")]);
        assert_eq!(plan.entries()[&selected("README").key].detail, Detail::Full);
        assert_eq!(
            plan.entries()[&selected(".hidden/日本語").key].detail,
            Detail::Reduced
        );
        assert_eq!(
            write_legacy_plan(&plan).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            generate_tag_output(request).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(fs::read(output)?, b"keep me");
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
        };
        let plan = prepare_plan(&request, &Cancellation::default(), |_| {})?;
        assert_eq!(plan.entries()[&full.key].coverage, excerpt(1).coverage);
        assert_eq!(
            generate_tag_output(request).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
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
        assert_eq!((summary.files_written, summary.files_skipped), (0, 0));
        assert_eq!(fs::read(&output)?, FOOTER.as_bytes());

        fs::write(root.join("bad.rs"), [0xff])?;
        let summary = generate_tag_output(request(root.to_owned(), output.clone()))?;
        assert_eq!(
            (
                summary.files_written,
                summary.files_skipped,
                summary.skipped_non_utf8_files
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
        assert_eq!(generate_tag_output(request)?.files_written, 2);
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
        assert_eq!(summary.files_written, 1);
        assert_eq!(summary.files_skipped, 0);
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

        assert_eq!(summary.files_written, 2);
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
