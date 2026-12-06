use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Error, ErrorKind, Write},
    path::Path,
};

pub(crate) const FILETYPES_FILE: &str = "filetypes.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileTypeGroup {
    pub name: String,
    pub extensions: Vec<String>,
}

pub(crate) struct FileTypeLoad {
    pub groups: Vec<FileTypeGroup>,
    pub can_save: bool,
    pub issue: Option<String>,
}

/// Finds a file type group by name using case-insensitive exact matching.
///
/// This helper intentionally does not perform fuzzy or partial matching so CLI
/// callers can resolve explicit presets without surprising ambiguity.
pub fn find_filetype_group<'a>(
    groups: &'a [FileTypeGroup],
    name: &str,
) -> Option<&'a FileTypeGroup> {
    groups
        .iter()
        .find(|group| group.name.eq_ignore_ascii_case(name))
}

/// Formats available file type group names for user-facing error messages.
///
/// Each group name is rendered on its own line as `- Name`.
pub fn format_available_filetype_groups(groups: &[FileTypeGroup]) -> String {
    groups
        .iter()
        .map(|group| format!("- {}", group.name))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Loads file type groups from `filetypes.json` or initializes with a default set if the file is missing.
///
/// # Purpose
/// Enables dynamic extension filtering by loading user-defined file type groups (e.g., Rust, JSON, Lua).
/// Falls back to a predefined set and persists it to disk if the config file does not yet exist.
///
/// # Behavior
/// - Checks for the existence of `filetypes.json` in the current working directory.
/// - If the file exists:
///   - Attempts to read and deserialize its contents into a `Vec<FileTypeGroup>`.
///   - Returns an empty list if deserialization fails (malformed or incompatible structure).
/// - If the file does not exist:
///   - Constructs a default list of file type groups:
///     - "Rust": `["rs"]`
///     - "JSON": `["json"]`
///     - "Lua": `["lua"]`
///   - Saves this default list immediately to `filetypes.json`.
///   - Returns the default list.
///
/// # Returns
/// A list of `FileTypeGroup` instances representing user-configured or default file type groups.
///
/// # Side Effects
/// - May create or overwrite `filetypes.json` with default values if it does not exist.
///
/// # Panics
/// - This function does not panic.
/// - Errors during file read/deserialize result in graceful fallback to empty or default state.
///
/// # File Format
/// ```json
/// [
///   { "name": "Rust", "extensions": ["rs"] },
///   { "name": "JSON", "extensions": ["json"] },
///   { "name": "Lua", "extensions": ["lua"] }
/// ]
/// ```
///
/// # Example
/// ```rust
/// let groups = get_filetypes();
/// for group in groups {
///     println!("{}: {:?}", group.name, group.extensions);
/// }
/// ```
///
/// # See Also
/// - [`save_filetypes`]: Used internally to persist defaults if the file is missing.
/// - [`FileTypeGroup`]: The core struct representing each group.
pub fn get_filetypes() -> Vec<FileTypeGroup> {
    load_filetypes(true)
}

pub(crate) fn load_filetypes(write_defaults: bool) -> Vec<FileTypeGroup> {
    match read_filetypes(Path::new(FILETYPES_FILE)) {
        Ok(Some(groups)) => groups,
        Ok(None) => {
            let defaults = default_filetypes();
            if write_defaults {
                let _ = save_filetypes(&defaults);
            }
            defaults
        }
        // Preserve the legacy CLI fallback for an existing invalid store.
        // The GUI has a checked loader that also disables replacement.
        Err(_) => Vec::new(),
    }
}

pub(crate) fn load_filetypes_for_gui() -> FileTypeLoad {
    load_filetypes_for_gui_at(Path::new(FILETYPES_FILE))
}

fn load_filetypes_for_gui_at(path: &Path) -> FileTypeLoad {
    match read_filetypes(path) {
        Ok(Some(groups)) => FileTypeLoad {
            groups,
            can_save: true,
            issue: None,
        },
        Ok(None) => FileTypeLoad {
            groups: default_filetypes(),
            can_save: true,
            issue: None,
        },
        Err(error) => FileTypeLoad {
            groups: default_filetypes(),
            can_save: false,
            issue: Some(format!(
                "Could not load {}: {error}. These defaults are session-only; repair the file before saving.",
                path.display()
            )),
        },
    }
}

fn read_filetypes(path: &Path) -> io::Result<Option<Vec<FileTypeGroup>>> {
    match fs::read_to_string(path) {
        Ok(data) => serde_json::from_str(&data)
            .map(Some)
            .map_err(io::Error::from),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn checked_groups(text: Option<&str>) -> Result<Vec<FileTypeGroup>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        name: String,
        extensions: Vec<String>,
    }
    let Some(text) = text else {
        return Ok(default_filetypes());
    };
    let entries: Vec<Entry> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut names = std::collections::HashSet::new();
    entries
        .into_iter()
        .map(|Entry { name, extensions }| {
            if name.trim().is_empty() || !names.insert(name.to_ascii_lowercase()) {
                return Err("empty or ambiguous file-type group name".into());
            }
            if extensions.is_empty()
                || extensions.iter().any(|ext| {
                    ext.trim_start_matches('.').is_empty()
                        || ext.contains(['/', '\\', ':', '\0'])
                        || ext.chars().any(char::is_whitespace)
                })
            {
                return Err("empty or invalid extensions in file-type group".into());
            }
            Ok(FileTypeGroup { name, extensions })
        })
        .collect()
}

fn default_filetypes() -> Vec<FileTypeGroup> {
    vec![
        FileTypeGroup {
            name: "Rust".into(),
            extensions: vec!["rs".into()],
        },
        FileTypeGroup {
            name: "JSON".into(),
            extensions: vec!["json".into()],
        },
        FileTypeGroup {
            name: "Lua".into(),
            extensions: vec!["lua".into()],
        },
    ]
}

/// Saves the current list of file type groups to `filetypes.json` in a human-readable format.
///
/// # Purpose
/// Persists user-defined or default file extension groups so they can be reloaded in future sessions.
/// This allows customization of which file types the application should process (e.g., Rust, Lua, JSON).
///
/// # Parameters
/// - `groups`: A slice of `FileTypeGroup` instances representing each group of related extensions to save.
///   - Each group includes:
///     - `name`: A descriptive label (e.g., `"Rust"`, `"Web"`).
///     - `extensions`: A list of associated file extensions, e.g., `["rs", "ron"]`.
///
/// # Behavior
/// - Serializes the list into pretty-printed JSON using `serde_json`.
/// - Publishes the result through a temporary sibling file in the current working directory.
/// - Returns serialization and I/O errors instead of silently replacing the store with empty data.
///
/// # File Format
/// ```json
/// [
///   {
///     "name": "Rust",
///     "extensions": ["rs"]
///   },
///   {
///     "name": "JSON",
///     "extensions": ["json"]
///   }
/// ]
/// ```
///
/// # Side Effects
/// - Overwrites `filetypes.json` completely with the new contents.
/// - Does not perform deduplication or validation of extensions — this is the caller’s responsibility.
///
/// # Panics
/// - This function does not panic.
/// - A failed save leaves the previous file in place.
///
/// # Limitations
/// - The output is UTF-8 encoded, but non-string extension types or invalid Unicode values will cause serialization failure.
/// - Extension validation and deduplication remain the caller’s responsibility.
///
/// # Example
/// ```rust
/// let groups = vec![
///     FileTypeGroup {
///         name: "Web".to_string(),
///         extensions: vec!["html".to_string(), "css".to_string(), "js".to_string()],
///     }
/// ];
/// save_filetypes(&groups).unwrap();
/// ```
pub fn save_filetypes(groups: &[FileTypeGroup]) -> io::Result<()> {
    save_filetypes_at(Path::new(FILETYPES_FILE), groups)
}

fn save_filetypes_at(path: &Path, groups: &[FileTypeGroup]) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(groups)?;
    atomic_replace(path, &bytes)
}

fn atomic_replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match fs::symlink_metadata(path) {
        Ok(metadata) if crate::file_ops::is_link(&metadata) || !metadata.is_file() => {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "configuration target must be a regular, unlinked file",
            ))
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        find_filetype_group, format_available_filetype_groups, load_filetypes_for_gui_at,
        save_filetypes_at, FileTypeGroup,
    };
    use std::{fs, io};

    fn group(name: &str) -> FileTypeGroup {
        FileTypeGroup {
            name: name.to_string(),
            extensions: vec![name.to_lowercase()],
        }
    }

    #[test]
    fn find_filetype_group_matches_exact_name_case_insensitively() {
        let groups = vec![group("Rust")];

        assert_eq!(
            find_filetype_group(&groups, "Rust").map(|g| g.name.as_str()),
            Some("Rust")
        );
        assert_eq!(
            find_filetype_group(&groups, "rust").map(|g| g.name.as_str()),
            Some("Rust")
        );
        assert_eq!(
            find_filetype_group(&groups, "RUST").map(|g| g.name.as_str()),
            Some("Rust")
        );
    }

    #[test]
    fn find_filetype_group_returns_none_for_unknown_name() {
        let groups = vec![group("Rust")];

        assert!(find_filetype_group(&groups, "Go").is_none());
    }

    #[test]
    fn find_filetype_group_does_not_match_partial_names() {
        let groups = vec![group("Rust")];

        assert!(find_filetype_group(&groups, "Ru").is_none());
    }

    #[test]
    fn find_filetype_group_does_not_select_prefix_group() {
        let groups = vec![group("Ruby"), group("Rust")];

        assert_eq!(
            find_filetype_group(&groups, "Rust").map(|g| g.name.as_str()),
            Some("Rust")
        );
        assert!(find_filetype_group(&groups, "Ru").is_none());
    }

    #[test]
    fn format_available_filetype_groups_lists_each_name_on_own_line() {
        let groups = vec![group("Rust"), group("JSON"), group("Lua")];

        assert_eq!(
            format_available_filetype_groups(&groups),
            "- Rust\n- JSON\n- Lua"
        );
    }

    #[test]
    fn invalid_group_settings_are_session_only_and_failed_saves_preserve_targets() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("filetypes.json");
        let invalid = b"not valid JSON";
        fs::write(&path, invalid)?;

        let loaded = load_filetypes_for_gui_at(&path);
        assert!(!loaded.can_save);
        assert!(loaded.issue.is_some());
        assert_eq!(fs::read(&path)?, invalid);

        let target_directory = temp.path().join("target-directory");
        fs::create_dir(&target_directory)?;
        fs::write(target_directory.join("sentinel"), "untouched")?;
        assert!(save_filetypes_at(&target_directory, &loaded.groups).is_err());
        assert_eq!(
            fs::read_to_string(target_directory.join("sentinel"))?,
            "untouched"
        );
        assert_eq!(fs::read(&path)?, invalid);
        Ok(())
    }

    #[test]
    fn group_store_roundtrips_and_missing_file_remains_saveable() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("filetypes.json");
        let loaded = load_filetypes_for_gui_at(&path);
        assert!(loaded.can_save);
        assert!(loaded.issue.is_none());
        save_filetypes_at(&path, &loaded.groups)?;
        let reloaded = load_filetypes_for_gui_at(&path);
        assert!(reloaded.can_save);
        assert_eq!(reloaded.groups.len(), 3);
        assert!(path.is_file());
        Ok(())
    }
}
