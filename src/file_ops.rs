//! Filesystem source selection and the legacy native-path output format.

use crate::context::{Cancellation, RelativeKey};
use crate::generation::ExportPlan;
use std::fs::{read_dir, symlink_metadata, File, Metadata};
use std::io::{self, Error, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

pub(crate) fn is_git_component(component: Component<'_>) -> bool {
    matches!(component, Component::Normal(name) if name.as_encoded_bytes().eq_ignore_ascii_case(b".git"))
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT includes junctions and mount points.
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

pub(crate) fn source_path(root: &Path, key: &RelativeKey) -> io::Result<PathBuf> {
    checked_path(root, key, false)
}

fn checked_path(root: &Path, key: &RelativeKey, directory: bool) -> io::Result<PathBuf> {
    let blocked = || {
        Error::new(
            ErrorKind::InvalidInput,
            format!("unsafe or unexpected source type {:?}", key.as_path()),
        )
    };
    if key.as_path().components().any(is_git_component) {
        return Err(blocked());
    }
    let mut path = root.to_path_buf();
    let mut components = key.as_path().components().peekable();
    while let Some(component) = components.next() {
        path.push(component);
        let metadata = symlink_metadata(&path)?;
        let expected_type = if directory || components.peek().is_some() {
            metadata.is_dir()
        } else {
            metadata.is_file()
        };
        if is_link(&metadata) || !expected_type {
            return Err(blocked());
        }
        // Short-name aliases must not hide protected names on Windows.
        #[cfg(windows)]
        {
            let resolved = path.canonicalize()?;
            if !resolved.starts_with(root) || resolved.components().any(is_git_component) {
                return Err(blocked());
            }
        }
    }
    Ok(path)
}

pub(crate) fn discover_legacy(
    root: &Path,
    valid_exts: &[String],
    recursive: bool,
    ignored_folders: &[String],
    cancel: &Cancellation,
    mut found: impl FnMut(RelativeKey),
) -> io::Result<()> {
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        cancel.check()?;
        if directory != root {
            let relative = directory.strip_prefix(root).map_err(io::Error::other)?;
            let Some(key) = legacy_key(relative, "directory") else {
                continue;
            };
            match checked_path(root, &key, true) {
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::InvalidInput => continue,
                Err(err) => return Err(err),
            }
        }
        for entry in read_dir(directory)? {
            cancel.check()?;
            let entry = entry?;
            let name = entry.file_name();
            let name_bytes = name.as_encoded_bytes();
            if name_bytes.eq_ignore_ascii_case(b".git") {
                continue;
            }
            let path = entry.path();
            let metadata = symlink_metadata(&path)?;
            if is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                if recursive
                    && !name_bytes.starts_with(b".")
                    && !ignored_folders
                        .iter()
                        .any(|ignored| name_bytes.eq_ignore_ascii_case(ignored.as_bytes()))
                {
                    directories.push(path);
                }
            } else if metadata.is_file() && is_human_readable(&path, valid_exts) {
                let relative = path.strip_prefix(root).map_err(io::Error::other)?;
                if let Some(key) = legacy_key(relative, "file") {
                    found(key);
                }
            }
        }
    }
    Ok(())
}

fn legacy_key(relative: &Path, kind: &str) -> Option<RelativeKey> {
    match RelativeKey::new(relative) {
        Ok(key) => Some(key),
        Err(err) => {
            eprintln!("⚠️ Skipping unsupported {kind} path {relative:?}: {err}");
            None
        }
    }
}

/// Summary of files included and skipped while generating tagged folder output.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WriteFolderTagsSummary {
    /// Number of matching files whose contents were successfully written.
    pub files_written: usize,
    /// Number of matching files skipped because their contents could not be read.
    pub files_skipped: usize,
    /// Number of skipped files that failed specifically because they were not valid UTF-8.
    pub skipped_non_utf8_files: usize,
    pub skipped_non_utf8_paths: usize,
}

/// Writes a frozen legacy plan using the existing truncate-first writer.
///
/// # Output Format
/// Each file is wrapped in tags representing its relative path:
/// ```xml
/// <src\main.rs>
/// // file contents here...
/// </src\main.rs>
/// ```
///
/// # Footer
/// After all files are written, an instructional block is appended to the file that:
/// - Explains the output format and purpose.
/// - Instructs users to carefully review appended command blocks.
/// - Prepares the result for downstream AI-assisted editing or transformation.
///
/// # Behavior
/// - All matching files are assumed to be UTF-8.
/// - Files with unreadable contents (non-UTF8 or access errors) are skipped with a warning to `stderr`.
/// - Uses native path separators; the historical footer wording is retained verbatim.
///
/// # Errors
/// Returns `Err(std::io::Error)` if:
/// - The plan is explicit, not legacy.
/// - The output file cannot be created or written.
pub(crate) fn write_legacy_plan(plan: &ExportPlan) -> io::Result<WriteFolderTagsSummary> {
    if plan.legacy_recursive().is_none() {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "legacy writer requires a legacy plan",
        ));
    }
    let mut output = File::create(plan.output())?;
    let mut summary = WriteFolderTagsSummary::default();

    for key in plan.entries().keys() {
        let Some(tag) = key.as_path().to_str() else {
            summary.files_skipped += 1;
            summary.skipped_non_utf8_paths += 1;
            eprintln!("⚠️ Skipping non-UTF-8 path {:?}", key.as_path());
            continue;
        };
        match source_path(plan.root(), key).and_then(std::fs::read_to_string) {
            Ok(contents) => {
                writeln!(output, "<{tag}>")?;
                writeln!(output, "{contents}")?;
                writeln!(output, "</{tag}>\n")?;
                summary.files_written += 1;
            }
            Err(e) => {
                summary.files_skipped += 1;
                if e.kind() == ErrorKind::InvalidData {
                    summary.skipped_non_utf8_files += 1;
                }
                eprintln!("⚠️ Skipping {:?}: {}", key.as_path(), e);
            }
        }
    }

    // Append instructional text
    writeln!(output, "* The above is the current state of my project.")?;
    writeln!(output, "* Each node above is an XML-wrapped code snippet using relative Windows-style file path tags.")?;
    writeln!(output, "* Provide context above and below code changes to be explicit on where any change should occur.")?;
    writeln!(
        output,
        "* Under text under [Additional Commands] should be read very carefully and followed absolutely"
    )?;

    Ok(summary)
}

/// Determines whether a file should be processed based on its extension.
///
/// # Purpose
/// Acts as a simple filter to determine whether a file is eligible for inclusion in output generation,
/// based solely on its extension. Used to avoid processing binary, unsupported, or irrelevant file types.
///
/// # Parameters
/// - `path`: A reference to the [`Path`] representing the file to evaluate.
/// - `valid_exts`: A slice of valid file extensions (`&[String]`), such as `["rs", "json", "toml"]`.
///   Extensions **must not** include leading dots (e.g., `"rs"`, not `".rs"`).
///
/// # Returns
/// - `true` if the file has a valid extension (case-sensitive match).
/// - `false` if:
///   - The file has no extension,
///   - The extension cannot be interpreted as UTF-8,
///   - Or the extension is not in the list of `valid_exts`.
///
/// # Behavior
/// - Extracts the file extension using `Path::extension()`.
/// - Converts the extension to a string using `.to_str()`.
/// - Performs an exact string match against `valid_exts`.
///
/// # Panics
/// This function does **not** panic under normal conditions.
///
/// # Limitations
/// - Does not distinguish between binary/text content.
/// - Case-sensitive by design: `"RS"` is treated differently than `"rs"`.
/// - Does not inspect the actual content of the file or its MIME type.
///
/// # Use Cases
/// - Filtering which files should be read and wrapped in output.
/// - Used in both recursive and non-recursive modes for consistency.
///
/// # Example
/// ```rust
/// let path = Path::new("src/main.rs");
/// assert!(is_human_readable(path, &["rs".to_string(), "txt".to_string()]));
///
/// let path = Path::new("README");
/// assert!(!is_human_readable(path, &["md".to_string()])); // has no extension
/// ```
///
/// # Future Enhancements
/// - Optionally support case-insensitive matching.
/// - Add content-based filtering (e.g., UTF-8 check or printable character ratio).
fn is_human_readable(path: &Path, valid_exts: &[String]) -> bool {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        return valid_exts.iter().any(|valid_ext| valid_ext == ext);
    }
    false
}

/// Appends a block of custom user-provided text to the end of the output file,
/// under a `[Additional Commands]` header.
///
/// # Purpose
/// Allows users to supplement a tagged output file with additional
/// instructions, prompts, or commands that should be interpreted after the code sections.
///
/// # Parameters
/// - `file_path`: Path to the caller-selected output file to append to.
/// - `additional_commands`: Multiline string of user-defined commands or instructions to include.
///
/// # Behavior
/// - Opens the file in append mode, creating it if it does not exist.
/// - Writes a new section labeled `[Additional Commands]` followed by the content of `additional_commands`.
/// - Ensures newline padding before and after for readability and visual separation.
///
/// # Output Format
/// The appended section will resemble:
/// ```text
/// [Additional Commands]
/// user instructions...
/// ```
///
/// # Returns
/// - `Ok(())` if writing was successful.
/// - `Err(std::io::Error)` if the file could not be opened or written to.
///
/// # Panics
/// - This function does not panic. All I/O operations are fallible and propagated using `?`.
///
/// # Notes
/// - If `additional_commands` is empty, the section is still written unless filtered externally.
/// - Multiple calls will result in multiple `[Additional Commands]` sections unless deduplicated by the caller.
/// - No sanitization or validation is performed on the `additional_commands` text.
///
/// # Use Cases
/// - Appending detailed user instructions to aid post-processing of the file.
/// - Integrating command prompts or AI instructions for tools like ChatGPT.
///
/// # Example
/// ```rust
/// append_additional_commands("project_context.txt", "TODO: Review all unwrap() usages.")?;
/// ```
///
/// # See Also
/// - [`write_legacy_plan`]: Creates the initial tagged output file.
pub fn append_additional_commands(
    file_path: impl AsRef<Path>,
    additional_commands: &str,
) -> std::io::Result<()> {
    let mut file = File::options().create(true).append(true).open(file_path)?;

    writeln!(file, "\n[Additional Commands]")?;
    writeln!(file, "{}\n", additional_commands)?;

    Ok(())
}

/// Test adapter through the same planner and writer as production.
#[cfg(test)]
fn write_folder_tags(
    dir: &Path,
    valid_exts: &[String],
    recursive: bool,
    ignored_folders: &[String],
    output_path: &Path,
) -> io::Result<WriteFolderTagsSummary> {
    use crate::context::SelectionPolicy;
    use crate::generation::{prepare_plan, TagGenerationRequest};
    let request = TagGenerationRequest {
        root_dir: dir.to_owned(),
        selection: SelectionPolicy::LegacyExtensions {
            extensions: valid_exts.to_vec(),
            recursive,
            ignored_folders: ignored_folders.to_vec(),
        },
        output_path: output_path.to_owned(),
        additional_commands: String::new(),
        preset_texts: Vec::new(),
        copy_to_clipboard: false,
        open_after: false,
    };
    write_legacy_plan(&prepare_plan(&request, &Cancellation::default(), |_| {})?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn valid_exts() -> Vec<String> {
        vec!["rs".to_string()]
    }

    fn ignored_folders() -> Vec<String> {
        vec!["target".to_string(), ".git".to_string()]
    }

    fn project_fixture() -> std::io::Result<(tempfile::TempDir, std::path::PathBuf)> {
        let temp = tempdir()?;
        let project = temp.path().join("project");
        fs::create_dir_all(&project)?;
        Ok((temp, project))
    }

    fn tag_for(relative_path: impl AsRef<Path>) -> String {
        relative_path.as_ref().to_str().unwrap().to_owned()
    }

    #[cfg(windows)]
    #[test]
    fn legacy_skips_unsupported_verbatim_paths_but_exports_valid_siblings() -> io::Result<()> {
        let (temp, project) = project_fixture()?;
        // canonicalize supplies the verbatim prefix so Win32 does not trim these names.
        let root = project.canonicalize()?;
        let unsupported_dir = root.join("trailing-dot.");
        fs::create_dir(&unsupported_dir)?;
        fs::write(unsupported_dir.join("nested.rs"), "pruned directory")?;
        fs::write(root.join("trailing-space.rs "), "skipped file")?;
        fs::write(root.join("ordinary.rs"), "valid sibling")?;
        let mut extensions = valid_exts();
        // Make the unsupported file a candidate so this tests key rejection, not filtering.
        extensions.push("rs ".into());

        let output = temp.path().join("output.txt");
        let summary = write_folder_tags(&root, &extensions, true, &[], &output)?;
        assert_eq!(summary.files_written, 1);
        let text = fs::read_to_string(output)?;
        assert!(text.contains("<ordinary.rs>\nvalid sibling\n</ordinary.rs>"));
        assert!(!text.contains("pruned directory"));
        assert!(!text.contains("skipped file"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_native_name_is_skipped_and_counted() -> io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let (temp, project) = project_fixture()?;
        let name = std::ffi::OsStr::from_bytes(b"file\xff.rs");
        let key = RelativeKey::new(Path::new(name))?;
        assert_eq!(key.as_path().as_os_str(), name);
        fs::write(project.join(name), "must not render")?;
        let output = temp.path().join("output.txt");
        let summary = write_folder_tags(&project, &valid_exts(), false, &[], &output)?;
        assert_eq!(
            (
                summary.files_written,
                summary.files_skipped,
                summary.skipped_non_utf8_paths
            ),
            (0, 1, 1)
        );
        assert!(!fs::read_to_string(output)?.contains("must not render"));
        Ok(())
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn traversal_and_direct_lookup_refuse_directory_links() -> io::Result<()> {
        let (temp, project) = project_fixture()?;
        let outside = temp.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("foreign.rs"), "not project content")?;
        let link = project.join("alias");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, &link)?;
            std::os::unix::fs::symlink(outside.join("foreign.rs"), project.join("alias.rs"))?;
        }
        #[cfg(windows)]
        {
            let created = std::process::Command::new("cmd.exe")
                .args(["/D", "/C", "mklink", "/J", "alias", r"..\outside"])
                .current_dir(&project)
                .output()?;
            assert!(created.status.success(), "{created:?}");
        }

        let key = RelativeKey::new(Path::new("alias/foreign.rs"))?;
        assert_eq!(
            source_path(&project.canonicalize()?, &key)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        let output = temp.path().join("output.txt");
        let summary = write_folder_tags(&project, &valid_exts(), true, &[], &output)?;
        assert_eq!(summary.files_written, 0);
        assert!(!fs::read_to_string(output)?.contains("not project content"));
        #[cfg(windows)]
        fs::remove_dir(link)?;
        Ok(())
    }

    #[test]
    fn custom_output_path_creates_requested_file_without_tags_output_txt() -> std::io::Result<()> {
        let (temp, project) = project_fixture()?;
        fs::create_dir_all(project.join("src"))?;
        fs::write(project.join("src").join("main.rs"), "fn main() {}")?;
        let output_path = temp.path().join("project_context.txt");

        let summary = write_folder_tags(&project, &valid_exts(), true, &[], &output_path)?;

        assert!(output_path.exists());
        assert!(!temp.path().join("tags_output.txt").exists());
        assert!(!project.join("tags_output.txt").exists());
        assert_eq!(summary.files_written, 1);
        let output = fs::read_to_string(output_path)?;
        let main_tag = tag_for(Path::new("src").join("main.rs"));
        assert!(output.contains(&format!("<{main_tag}>")));
        assert!(output.contains("fn main() {}"));

        Ok(())
    }

    #[test]
    fn recursive_search_includes_all_nested_matching_files() -> std::io::Result<()> {
        let (temp, project) = project_fixture()?;
        fs::create_dir_all(project.join("src"))?;
        fs::write(project.join("src").join("main.rs"), "fn main() {}")?;
        fs::write(project.join("src").join("lib.rs"), "pub fn lib() {}")?;
        let output_path = temp.path().join("recursive_output.txt");

        let summary = write_folder_tags(&project, &valid_exts(), true, &[], &output_path)?;

        assert_eq!(summary.files_written, 2);
        let output = fs::read_to_string(output_path)?;
        let main_tag = tag_for(Path::new("src").join("main.rs"));
        let lib_tag = tag_for(Path::new("src").join("lib.rs"));
        assert!(output.contains(&format!("<{main_tag}>")));
        assert!(output.contains(&format!("<{lib_tag}>")));
        assert!(output.contains("fn main() {}"));
        assert!(output.contains("pub fn lib() {}"));

        Ok(())
    }

    #[test]
    fn non_recursive_search_includes_only_top_level_matching_files() -> std::io::Result<()> {
        let (temp, project) = project_fixture()?;
        fs::write(project.join("main.rs"), "fn main() {}")?;
        fs::create_dir_all(project.join("src"))?;
        fs::write(project.join("src").join("lib.rs"), "pub fn lib() {}")?;
        let output_path = temp.path().join("non_recursive_output.txt");

        let summary = write_folder_tags(&project, &valid_exts(), false, &[], &output_path)?;

        assert_eq!(summary.files_written, 1);
        let output = fs::read_to_string(output_path)?;
        assert!(output.contains("<main.rs>"));
        assert!(output.contains("fn main() {}"));
        assert!(!output.contains("pub fn lib() {}"));
        assert!(!output.contains(&tag_for(Path::new("src").join("lib.rs"))));

        Ok(())
    }

    #[test]
    fn ignored_folders_are_skipped_during_recursive_search() -> std::io::Result<()> {
        let (temp, project) = project_fixture()?;
        fs::create_dir_all(project.join("src"))?;
        fs::write(project.join("src").join("main.rs"), "fn main() {}")?;
        fs::create_dir_all(project.join("target"))?;
        fs::write(
            project.join("target").join("generated.rs"),
            "pub fn generated() {}",
        )?;
        fs::create_dir_all(project.join(".git"))?;
        fs::write(project.join(".git").join("config"), "[core]")?;
        let output_path = temp.path().join("ignored_output.txt");

        let summary = write_folder_tags(
            &project,
            &valid_exts(),
            true,
            &ignored_folders(),
            &output_path,
        )?;

        assert_eq!(summary.files_written, 1);
        let output = fs::read_to_string(output_path)?;
        let main_tag = tag_for(Path::new("src").join("main.rs"));
        assert!(output.contains(&format!("<{main_tag}>")));
        assert!(output.contains("fn main() {}"));
        assert!(!output.contains("pub fn generated() {}"));
        assert!(!output.contains("target"));
        assert!(!output.contains(".git"));
        assert!(!output.contains("[core]"));

        Ok(())
    }
}
