//! # Presets Module
//!
//! Manages user-defined command presets that can be selected and inserted via the GUI.
//!
//! # Purpose
//! - Stores reusable instruction blocks or command templates.
//! - Allows users to quickly insert structured guidance into the generated output.
//! - Supports editing, saving, and restoring presets across sessions.
//!
//! # Key Components
//! - [`PresetCommand`]: The core data structure representing each preset.
//! - [`get_presets`]: Loads presets from `presets.json` or returns built-in defaults.
//! - [`save_presets`]: Saves the current list of presets to disk.
//!
//! # File Behavior
//! - Presets are saved as JSON in a file called `presets.json`.
//! - If the file is missing, legacy defaults are returned; invalid stores are not overwritten.
//! - The GUI reports load/save failures and disables saving after a failed load.
//!
//! # Format
//! Each preset is stored as:
//! ```json
//! { "name": "Create Readme", "text": "..." }
//! ```
//!
//! # Notes
//! - Preset names are not required to be unique, but duplicates may confuse the UI.
//! - Presets can be managed entirely through the GUI (added, deleted, renamed).
use std::{
    fs,
    io::{self, Error, ErrorKind, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

pub(crate) const PRESET_FILE: &str = "presets.json";

/// Represents a user-defined command preset used within the application.
///
/// # Fields
/// - `name`: A short, descriptive label for the preset (e.g., `"Create Readme"`).
///   - Displayed in the GUI dropdown and preset manager.
///   - Must be unique if deduplication is desired (not enforced).
///
/// - `text`: The actual command or instruction content associated with the preset.
///   - Can span multiple lines.
///   - Inserted into the output file and/or used in clipboard content.
///
/// # Derives
/// - `Debug`: For printing and logging.
/// - `Clone`: Enables duplication, necessary for UI operations and internal mutation.
/// - `Serialize` / `Deserialize`: Enables reading from and writing to `presets.json` via `serde`.
///
/// # Usage
/// - Used throughout the preset manager GUI for viewing, editing, and saving presets.
/// - Stored in a persistent JSON file (`presets.json`) and reloaded on startup via `get_presets()`.
///
/// # Example
/// ```rust
/// let preset = PresetCommand {
///     name: "Add License Header".to_string(),
///     text: "Insert a license header at the top of each source file.".to_string(),
/// };
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetCommand {
    pub name: String,
    pub text: String,
}

pub(crate) struct PresetLoad {
    pub presets: Vec<PresetCommand>,
    pub can_edit: bool,
    pub can_save: bool,
    pub issue: Option<String>,
}

/// Loads preset command definitions from `presets.json` or creates and returns a default set if the file is missing.
///
/// # Returns
/// - `Vec<PresetCommand>`: A vector of preset commands, where each preset contains:
///   - `name`: A short descriptive label (e.g., `"Create Function Documentation"`).
///   - `text`: A detailed command or instruction associated with that preset.
///
/// # Behavior
/// - Checks if the `presets.json` file exists in the current working directory.
/// - If it exists:
///   - Reads and deserializes its contents using `serde_json`.
///   - Returns the parsed presets, or an empty list if deserialization fails.
/// - If it does not exist:
///   - Constructs a default set of hardcoded presets (currently 5).
///   - Immediately saves them to `presets.json` using `save_presets()`.
///   - Returns the default list.
///
/// # Panics
/// - This function does **not** panic explicitly.
/// - All I/O and deserialization errors are gracefully handled and default to fallback behavior.
///
/// # File Format
/// The `presets.json` file should contain an array of serialized `PresetCommand` objects like:
/// ```json
/// [
///   { "name": "Create Readme", "text": "I want you to update the readme.md file..." }
/// ]
/// ```
///
/// # Notes
/// - If the file exists but contains invalid JSON, the function will silently fall back to an empty vector.
/// - Presets are user-editable outside of the app (e.g., manually modifying `presets.json`).
/// - Default presets include commands like:
///   - `"Create Function Documentation"`
///   - `"Create Readme"`
///   - `"Button 3"` through `"Button 5"` (placeholders).
///
/// # Example
/// ```rust
/// let presets = get_presets();
/// for preset in presets {
///     println!("{} => {}", preset.name, preset.text);
/// }
/// ```
pub fn get_presets() -> Vec<PresetCommand> {
    load_presets(true)
}

pub(crate) fn load_presets(write_defaults: bool) -> Vec<PresetCommand> {
    if Path::new(PRESET_FILE).exists() {
        load_presets_from_path(Path::new(PRESET_FILE))
    } else {
        let default_presets = default_presets();
        if write_defaults {
            let _ = save_presets(&default_presets);
        }
        default_presets
    }
}

fn default_presets() -> Vec<PresetCommand> {
    vec![
            PresetCommand {
                name: "Create Function Documentation".to_string(),
                text: r#"for each function, create very detailed documentation for that function, only respond with a single function and even still only respond with the documentation  and not the contents of the function itself. After providing the documentation, prompt for the next function.

provide information such as panics, parameters, all the interesting stuff about that function

write the documentation as code blocks that appear above the function, similar to how other proper documentated rust functions are with code blocks

prompt with the name of the function, do not respond with the code body of the function, only the documentation
start with the main function

use "///" for the function blocks"#.to_string(),
            },
            PresetCommand {
                name: "Create Readme".to_string(),
                text: r#"I want you to update the readme.md file. I want this readme to be the most fancy readme possible with as many fancy emojis, information, examples, and other interesting things.
any sort of flowcharts, sequence diagrams, or other things that would look really good on a public facing github page are welcome
"#.to_string(),
            },
            PresetCommand { name: "Button 3".to_string(), text: "tbd".to_string() },
            PresetCommand { name: "Button 4".to_string(), text: "tbd".to_string() },
            PresetCommand { name: "Button 5".to_string(), text: "tbd".to_string() },
    ]
}

pub(crate) fn checked_presets(text: Option<&str>) -> Result<Vec<PresetCommand>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        name: String,
        text: String,
    }
    let Some(text) = text else {
        return Ok(default_presets());
    };
    let entries: Vec<Entry> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut names = std::collections::HashSet::new();
    entries
        .into_iter()
        .map(|Entry { name, text }| {
            if name.trim().is_empty() || !names.insert(name.to_ascii_lowercase()) {
                return Err("empty or ambiguous preset name".into());
            }
            Ok(PresetCommand { name, text })
        })
        .collect()
}

fn load_presets_from_path(path: &Path) -> Vec<PresetCommand> {
    let data = fs::read_to_string(path).unwrap_or_default();
    serde_json::from_str(&data).unwrap_or_default()
}

pub(crate) fn load_presets_for_gui() -> PresetLoad {
    load_presets_for_gui_at(Path::new(PRESET_FILE))
}

fn load_presets_for_gui_at(path: &Path) -> PresetLoad {
    let linked = match path_has_link_component(path) {
        Ok(linked) => linked,
        Err(error) => {
            return PresetLoad {
                presets: Vec::new(),
                can_edit: false,
                can_save: false,
                issue: Some(format!(
                    "Could not inspect {}: {error}. Legacy presets are read-only until the store can be checked.",
                    path.display()
                )),
            };
        }
    };
    if linked {
        match fs::metadata(path) {
            Ok(metadata) if !metadata.is_file() => {
                return PresetLoad {
                    presets: Vec::new(),
                    can_edit: false,
                    can_save: false,
                    issue: Some(format!(
                        "{} traverses a symbolic link or reparse point whose target is not a regular file. GUI preset mutations are disabled.",
                        path.display()
                    )),
                };
            }
            Ok(_) => {}
            Err(error) => {
                return PresetLoad {
                    presets: Vec::new(),
                    can_edit: false,
                    can_save: false,
                    issue: Some(format!(
                        "{} traverses a symbolic link or reparse point and could not be read: {error}. GUI preset mutations are disabled.",
                        path.display()
                    )),
                };
            }
        }
    } else if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.is_file() {
            return PresetLoad {
                presets: Vec::new(),
                can_edit: false,
                can_save: false,
                issue: Some(format!(
                    "Could not load {}: the preset store must be a regular file; the original entry is preserved.",
                    path.display()
                )),
            };
        }
    }

    match fs::read_to_string(path) {
        Ok(data) => match serde_json::from_str(&data) {
            Ok(presets) if linked => PresetLoad {
                presets,
                can_edit: false,
                can_save: false,
                issue: Some(read_only_link_reason(path)),
            },
            Ok(presets) => PresetLoad {
                presets,
                can_edit: true,
                can_save: true,
                issue: None,
            },
            Err(error) => PresetLoad {
                presets: Vec::new(),
                can_edit: false,
                can_save: false,
                issue: Some(if linked {
                    format!(
                        "{} Could not parse linked preset data: {error}. The original target is preserved.",
                        read_only_link_reason(path)
                    )
                } else {
                    format!(
                        "Could not load {}: {error}. The original file is preserved; repair it before saving.",
                        path.display()
                    )
                }),
            },
        },
        Err(error) if error.kind() == ErrorKind::NotFound => PresetLoad {
            // The actual GUI uses the default working-directory store, so keep
            // its legacy built-ins. An isolated missing test path is empty.
            presets: if path == Path::new(PRESET_FILE) {
                load_presets(false)
            } else {
                Vec::new()
            },
            can_edit: !linked,
            can_save: !linked,
            issue: linked.then(|| {
                format!(
                    "{} No preset file exists at the linked location.",
                    read_only_link_reason(path)
                )
            }),
        },
        Err(error) => PresetLoad {
            presets: Vec::new(),
            can_edit: false,
            can_save: false,
            issue: Some(if linked {
                format!(
                    "{} Could not read linked preset data: {error}. The original target is preserved.",
                    read_only_link_reason(path)
                )
            } else {
                format!(
                    "Could not load {}: {error}. The original file is preserved; repair it before saving.",
                    path.display()
                )
            }),
        },
    }
}

fn read_only_link_reason(path: &Path) -> String {
    format!(
        "Legacy presets at {} are reached through a symbolic link or Windows reparse point and are read-only in the GUI. They remain selectable; GUI store mutations are disabled and CLI linked reads are unchanged.",
        path.display()
    )
}

fn path_has_link_component(path: &Path) -> io::Result<bool> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut ancestors: Vec<_> = absolute.ancestors().collect();
    ancestors.reverse();
    for ancestor in ancestors {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) if crate::file_ops::is_link(&metadata) => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// Saves a list of preset commands to `presets.json` in the current working directory.
///
/// # Parameters
/// - `presets`: A slice of `PresetCommand` structs representing the presets to be saved.
///   - Each preset includes:
///     - `name`: A user-visible label.
///     - `text`: The command or instruction content.
///
/// # Behavior
/// - Serializes the provided `presets` list into pretty-formatted JSON using `serde_json`.
/// - Publishes through a temporary sibling file, preserving the previous store on failure.
/// - Returns serialization and I/O errors to the caller.
///
/// # Panics
/// - This function does not explicitly panic.
/// - A failed save leaves the previous file in place.
///
/// # File Format
/// ```json
/// [
///   {
///     "name": "Create Function Documentation",
///     "text": "for each function, create very detailed documentation..."
///   },
///   {
///     "name": "Create Readme",
///     "text": "I want you to update the readme.md file..."
///   }
/// ]
/// ```
///
/// # Notes
/// - The output file is UTF-8 encoded and human-readable.
/// - No backup or deduplication is performed; a successful save replaces the file.
/// - Used by the preset manager UI when saving changes or creating new presets.
///
/// # Example
/// ```rust
/// let presets = vec![
///     PresetCommand { name: "Test".into(), text: "echo Hello".into() }
/// ];
/// save_presets(&presets).unwrap();
/// ```
pub fn save_presets(presets: &[PresetCommand]) -> io::Result<()> {
    save_presets_at(Path::new(PRESET_FILE), presets)
}

fn save_presets_at(path: &Path, presets: &[PresetCommand]) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(presets)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if path_has_link_component(path)? {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "configuration path must not traverse a symbolic link or reparse point",
        ));
    }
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
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{load_presets_for_gui_at, load_presets_from_path, save_presets_at, PresetCommand};
    use std::{fs, io};

    #[test]
    fn invalid_preset_store_is_not_overwritten_and_failed_save_preserves_target() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let path = root.join("presets.json");
        let invalid = b"invalid preset data";
        fs::write(&path, invalid)?;

        let loaded = load_presets_for_gui_at(&path);
        assert!(!loaded.can_edit);
        assert!(!loaded.can_save);
        assert!(loaded.issue.is_some());
        assert_eq!(fs::read(&path)?, invalid);

        let target_directory = root.join("target-directory");
        fs::create_dir(&target_directory)?;
        fs::write(target_directory.join("sentinel"), "untouched")?;
        assert!(save_presets_at(&target_directory, &loaded.presets).is_err());
        assert_eq!(
            fs::read_to_string(target_directory.join("sentinel"))?,
            "untouched"
        );
        assert_eq!(fs::read(&path)?, invalid);
        Ok(())
    }

    #[test]
    fn missing_preset_store_is_saveable_and_roundtrips_literal_text() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let path = root.join("presets.json");
        let loaded = load_presets_for_gui_at(&path);
        assert!(loaded.can_edit);
        assert!(loaded.can_save);
        save_presets_at(&path, &loaded.presets)?;

        let literal = vec![PresetCommand {
            name: "Literal".into(),
            text: "{{KEEP_LITERAL}} and 'text'".into(),
        }];
        save_presets_at(&path, &literal)?;
        let reloaded = load_presets_for_gui_at(&path);
        assert!(reloaded.can_edit);
        assert!(reloaded.can_save);
        assert_eq!(reloaded.presets.len(), 1);
        assert_eq!(reloaded.presets[0].text, "{{KEEP_LITERAL}} and 'text'");
        Ok(())
    }

    #[test]
    fn deliberate_legacy_edits_roundtrip_duplicate_names_and_keep_cli_schema() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let path = root.join("presets.json");
        let original = vec![
            PresetCommand {
                name: "Duplicate".into(),
                text: "{{PROJECT_NAME}} remains literal".into(),
            },
            PresetCommand {
                name: "Duplicate".into(),
                text: "second arbitrary body".into(),
            },
        ];
        save_presets_at(&path, &original)?;

        let mut edited = load_presets_for_gui_at(&path).presets;
        edited[0].name = "Renamed".into();
        edited.remove(1);
        save_presets_at(&path, &edited)?;

        let reloaded = load_presets_for_gui_at(&path);
        assert!(reloaded.can_edit);
        assert!(reloaded.can_save);
        assert_eq!(reloaded.presets.len(), 1);
        assert_eq!(reloaded.presets[0].name, "Renamed");
        assert_eq!(reloaded.presets[0].text, "{{PROJECT_NAME}} remains literal");
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        let entry = json.as_array().unwrap()[0].as_object().unwrap();
        assert_eq!(entry.len(), 2);
        assert_eq!(
            entry.get("name").and_then(|value| value.as_str()),
            Some("Renamed")
        );
        assert_eq!(
            entry.get("text").and_then(|value| value.as_str()),
            Some("{{PROJECT_NAME}} remains literal")
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_legacy_file_is_selectable_but_read_only_and_untouched() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let target = root.join("shared-presets.json");
        let link = root.join("presets.json");
        let original = vec![PresetCommand {
            name: "Linked template".into(),
            text: "linked literal body".into(),
        }];
        save_presets_at(&target, &original)?;
        symlink(&target, &link)?;
        let target_bytes = fs::read(&target)?;

        let loaded = load_presets_for_gui_at(&link);
        assert!(!loaded.can_edit);
        assert!(!loaded.can_save);
        assert!(loaded
            .issue
            .as_deref()
            .is_some_and(|reason| reason.contains("read-only")));
        assert_eq!(loaded.presets.len(), 1);
        assert_eq!(loaded.presets[0].name, "Linked template");
        assert_eq!(loaded.presets[0].text, "linked literal body");
        assert_eq!(load_presets_from_path(&link)[0].text, "linked literal body");

        // Read-only legacy entries remain usable in an ordered composition.
        let legacy = crate::instruction_templates::LegacyTemplateSet::from_presets(loaded.presets);
        let selected = [crate::instruction_templates::TemplateSelection {
            id: crate::instruction_templates::TemplateId::Legacy(legacy.entries()[0].id),
            expand_legacy: false,
        }];
        let composed = crate::instruction_templates::compose_templates(
            &legacy.definitions(),
            &selected,
            &crate::instruction_templates::TemplateVariables::default(),
        );
        assert_eq!(composed.text, "linked literal body");

        assert!(save_presets_at(&link, &original).is_err());
        assert_eq!(fs::read(&target)?, target_bytes);
        assert!(fs::symlink_metadata(&link)?.file_type().is_symlink());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn linked_legacy_junction_is_selectable_but_read_only_and_untouched() -> io::Result<()> {
        use std::process::Command;

        let temp = tempfile::tempdir()?;
        let root = temp.path().to_owned();
        let target_dir = root.join("preset-target");
        fs::create_dir(&target_dir)?;
        let target = target_dir.join("presets.json");
        let original = vec![PresetCommand {
            name: "Junction template".into(),
            text: "junction literal body".into(),
        }];
        save_presets_at(&target, &original)?;

        let junction = root.join("linked");
        let result = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target_dir)
            .output()?;
        assert!(result.status.success(), "{result:?}");
        let linked_path = junction.join("presets.json");
        let target_bytes = fs::read(&target)?;

        let loaded = load_presets_for_gui_at(&linked_path);
        assert!(!loaded.can_edit);
        assert!(!loaded.can_save);
        assert!(
            loaded
                .issue
                .as_deref()
                .is_some_and(|reason| reason.contains("read-only")),
            "{:?}; junction metadata: {:?}; link detected: {:?}",
            loaded.issue,
            fs::symlink_metadata(&junction)?,
            super::path_has_link_component(&linked_path)
        );
        assert_eq!(loaded.presets.len(), 1);
        assert_eq!(loaded.presets[0].name, "Junction template");
        assert_eq!(loaded.presets[0].text, "junction literal body");
        assert_eq!(
            load_presets_from_path(&linked_path)[0].text,
            "junction literal body"
        );

        let legacy = crate::instruction_templates::LegacyTemplateSet::from_presets(loaded.presets);
        let selected = [crate::instruction_templates::TemplateSelection {
            id: crate::instruction_templates::TemplateId::Legacy(legacy.entries()[0].id),
            expand_legacy: false,
        }];
        let composed = crate::instruction_templates::compose_templates(
            &legacy.definitions(),
            &selected,
            &crate::instruction_templates::TemplateVariables::default(),
        );
        assert_eq!(composed.text, "junction literal body");

        assert!(save_presets_at(&linked_path, &original).is_err());
        assert_eq!(fs::read(&target)?, target_bytes);
        assert!(crate::file_ops::is_link(&fs::symlink_metadata(&junction)?));
        Ok(())
    }
}
