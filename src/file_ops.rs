//! Filesystem source selection and the legacy native-path output format.

use crate::context::{Cancellation, RelativeKey};
use std::fs::{read_dir, symlink_metadata, Metadata};
use std::io::{self, Error, ErrorKind};
use std::path::{Component, Path, PathBuf};

pub(crate) fn is_git_component(component: Component<'_>) -> bool {
    matches!(component, Component::Normal(name) if name.as_encoded_bytes().eq_ignore_ascii_case(b".git"))
}

pub(crate) fn is_link(metadata: &Metadata) -> bool {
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
            if name_bytes.eq_ignore_ascii_case(b".git")
                || name_bytes.starts_with(crate::publication::TEMP_PREFIX.as_bytes())
            {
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

pub(crate) const FOOTER: &str = concat!(
    "* The above is the current state of my project.\n",
    "* Each node above is an XML-wrapped code snippet using relative Windows-style file path tags.\n",
    "* Provide context above and below code changes to be explicit on where any change should occur.\n",
    "* Under text under [Additional Commands] should be read very carefully and followed absolutely\n",
);

pub(crate) fn valid_frame_tag(tag: &str) -> bool {
    !tag.contains(['<', '>', '\n', '\r'])
}

fn closing_frame(tag: &str) -> String {
    format!("\n</{tag}>\n\n")
}

pub(crate) fn unambiguous_frame(tag: &str, contents: &str) -> bool {
    let closing = closing_frame(tag);
    valid_frame_tag(tag)
        && !contents.contains(&closing)
        // A trailing partial delimiter can consume the renderer's next LF.
        && !contents.ends_with(&closing[..closing.len() - 1])
}

/// Conservative legacy recognition: parse the entire framing, not a footer
/// substring. The byte format has no authentication or escaping; ambiguous
/// framing is deliberately not proof of provenance.
pub(crate) fn verified_wrapper(bytes: &[u8]) -> bool {
    bytes.starts_with(crate::ai_text::MARKER.as_bytes()) || classify_wrapper(bytes, false)
}

/// Artifact exclusion is not authority to overwrite a destination.
pub(crate) fn replaceable_wrapper(bytes: &[u8]) -> bool {
    if bytes.starts_with(crate::ai_text::MARKER.as_bytes()) {
        return std::str::from_utf8(bytes).is_ok_and(crate::ai_text::recognizes);
    }
    classify_wrapper(bytes, true)
}

fn classify_wrapper(bytes: &[u8], authorize: bool) -> bool {
    let Ok(mut rest) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut previous = None;
    let mut emitted = std::collections::BTreeSet::new();
    while let Some(opening) = rest.strip_prefix('<') {
        let Some((tag, body)) = opening.split_once(">\n") else {
            return false;
        };
        let Ok(key) = RelativeKey::new(Path::new(tag)) else {
            return false;
        };
        if !valid_frame_tag(tag)
            || key.as_path().as_os_str() != tag
            || key.as_path().components().any(is_git_component)
            || previous.as_ref().is_some_and(|old| old >= &key)
        {
            return false;
        }
        let closing = closing_frame(tag);
        let Some((_, next)) = body.split_once(&closing) else {
            return false;
        };
        if authorize {
            emitted.insert(key.clone());
        }
        previous = Some(key);
        rest = next;
    }
    if let Some(metadata) = rest.strip_prefix(crate::project_summary::START) {
        let Some((body, next)) = metadata.split_once(crate::project_summary::END) else {
            return false;
        };
        if (authorize && !crate::project_summary::valid_records(body, &emitted))
            || previous.is_none()
            || body.is_empty()
            || !body.ends_with('\n')
            || !(body.starts_with("  Project: ") || body.starts_with("  Alias "))
            || !body.lines().all(|line| line.starts_with("  "))
        {
            return false;
        }
        rest = next;
    }
    let Some(tail) = rest.strip_prefix(FOOTER) else {
        return false;
    };
    tail.is_empty()
        || tail
            .strip_prefix("\n[Additional Commands]\n\n")
            .and_then(|instructions| instructions.strip_suffix("\n\n\n"))
            .is_some_and(|instructions| !instructions.trim().is_empty())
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
    use crate::generation::{generate_tag_output, TagGenerationRequest};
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
        composed_instructions: None,
        copy_to_clipboard: false,
        open_after: false,
    };
    generate_tag_output(request).map(|result| result.counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn legacy_recognition_does_not_authorize_framing_characters_or_a_footer_suffix() {
        for tag in ["bad<.rs", "bad>.rs", "bad\n.rs", "bad\r.rs"] {
            assert!(!unambiguous_frame(tag, "body"));
            assert!(!verified_wrapper(
                format!("<{tag}>\nbody\n</{tag}>\n\n{FOOTER}").as_bytes()
            ));
        }
        assert!(!verified_wrapper(
            format!("source text\n{FOOTER}").as_bytes()
        ));
        assert!(verified_wrapper(
            format!("<ok.rs>\nbody\n</ok.rs>\n\n{FOOTER}").as_bytes()
        ));
    }

    #[test]
    fn v1_manifest_evidence_requires_unique_native_key_order_for_replacement() -> io::Result<()> {
        use crate::project_summary::{path, END, START};
        let (_temp, root) = project_fixture()?;
        fs::write(root.join("ok.rs"), "fresh source")?;
        let destination = root.join("output.txt");
        let mut keys = [
            RelativeKey::new(Path::new("a-/Cargo.toml"))?,
            RelativeKey::new(Path::new("a/Cargo.toml"))?,
        ];
        keys.sort();
        let [first, second] = keys.each_ref().map(path);
        let package = |evidence: &[&str]| {
            let declarations: String = evidence
                .iter()
                .map(|key| {
                    format!("  Evidence: {key}\n    No supported dependency declarations found\n")
                })
                .collect();
            format!(
                concat!(
                    "<ok.rs>\nold source\n</ok.rs>\n\n{}",
                    "  Project: \"project\"\n",
                    "  Project types: \n  Detected languages: \n",
                    "  Selected: 1; emitted bodies: 1; aliases: 0; selected not delivered: 0\n",
                    "  \"ok.rs\" — supplied Full source (whole-file selection)\n",
                    "    {} — unselected; not supplied\n",
                    "    {} — unselected; not supplied\n",
                    "  Manifest declarations only (not resolved; other ecosystems unsupported):\n",
                    "{}{}{}"
                ),
                START, first, second, declarations, END, FOOTER
            )
        };
        let replace = || write_folder_tags(&root, &valid_exts(), false, &[], &destination);
        for evidence in [
            &[first.as_str(), first.as_str()],
            &[second.as_str(), first.as_str()],
        ] {
            let malformed = package(evidence);
            fs::write(&destination, &malformed)?;
            assert!(verified_wrapper(malformed.as_bytes()));
            assert!(!replaceable_wrapper(malformed.as_bytes()));
            assert!(replace()
                .unwrap_err()
                .to_string()
                .contains("not a verified wrapper artifact"));
            assert_eq!(fs::read(&destination)?, malformed.as_bytes());
        }
        let ordered = package(&[&first, &second]);
        assert!(replaceable_wrapper(ordered.as_bytes()));
        fs::write(&destination, ordered)?;
        assert_eq!(replace()?.files_written, 1);
        assert!(fs::read_to_string(destination)?.contains("fresh source"));
        Ok(())
    }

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
