//! GUI-only, versioned per-user settings. Never writes the legacy stores.
use serde::{Deserialize, Serialize};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

const LIMIT: usize = 20;
const VERSION: u32 = 1;
const DEFAULT_SIZE: [f32; 2] = [950.0, 700.0];
const MIN_SIZE: [f32; 2] = [540.0, 420.0];
const MAX_SIZE: [f32; 2] = [1920.0, 1200.0];

#[derive(Deserialize, Serialize)]
pub(crate) struct Preferences {
    version: u32,
    #[serde(skip)]
    writable_path: Option<PathBuf>,
    #[serde(with = "native_paths")]
    pub recent: Vec<PathBuf>,
    pub size: [f32; 2],
    pub settings_width: f32,
    #[serde(default = "default_tree_width")]
    pub tree_width: f32,
    #[serde(default = "default_output_height")]
    pub output_height: f32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: VERSION,
            writable_path: None,
            recent: vec![],
            size: DEFAULT_SIZE,
            settings_width: 280.,
            tree_width: default_tree_width(),
            output_height: default_output_height(),
        }
    }
}

fn default_tree_width() -> f32 {
    360.0
}

fn default_output_height() -> f32 {
    180.0
}

fn bounded(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

fn user_config_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    Some(base.filter(|p| p.is_absolute())?.join("code-file-wrapper"))
}

pub(crate) fn location() -> Option<PathBuf> {
    Some(user_config_directory()?.join("gui-v1.json"))
}

/// Rich task templates deliberately use a separate versioned file so their
/// evolution cannot change the existing GUI preferences or legacy CLI stores.
pub(crate) fn rich_templates_location() -> Option<PathBuf> {
    Some(user_config_directory()?.join("rich-templates-v1.json"))
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let a: Vec<_> = a.as_os_str().encode_wide().collect();
        let b: Vec<_> = b.as_os_str().encode_wide().collect();
        unsafe { windows::Win32::Globalization::CompareStringOrdinal(&a, &b, true).0 == 2 }
    }
    #[cfg(not(windows))]
    false
}

impl Preferences {
    pub fn load(path: &Path) -> io::Result<Self> {
        let mut settings: Self = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // A dangling link or another existing but unreadable entry is
                // not a new preferences store.
                match fs::symlink_metadata(path) {
                    Err(missing) if missing.kind() == io::ErrorKind::NotFound => Self::default(),
                    Err(other) => return Err(other),
                    Ok(_) => return Err(e),
                }
            }
            Err(e) => return Err(e),
        };
        if settings.version != VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported GUI preferences version",
            ));
        }
        let recent = std::mem::take(&mut settings.recent);
        for path in recent.into_iter().rev() {
            settings.remember(path);
        }
        settings.size = [
            bounded(settings.size[0], DEFAULT_SIZE[0], MIN_SIZE[0], MAX_SIZE[0]),
            bounded(settings.size[1], DEFAULT_SIZE[1], MIN_SIZE[1], MAX_SIZE[1]),
        ];
        settings.settings_width = bounded(settings.settings_width, 280., 220., 440.);
        settings.tree_width = bounded(settings.tree_width, default_tree_width(), 250., 520.);
        settings.output_height =
            bounded(settings.output_height, default_output_height(), 120., 360.);
        settings.writable_path = Some(path.to_owned());
        Ok(settings)
    }

    pub fn remember_window_size(&mut self, size: [f32; 2]) {
        self.size = [
            bounded(size[0], self.size[0], MIN_SIZE[0], MAX_SIZE[0]),
            bounded(size[1], self.size[1], MIN_SIZE[1], MAX_SIZE[1]),
        ];
    }

    pub fn remember_panel_widths(&mut self, tree: f32, settings: f32) {
        self.tree_width = bounded(tree, self.tree_width, 250., 520.);
        self.settings_width = bounded(settings, self.settings_width, 220., 440.);
    }

    pub fn remember_output_height(&mut self, height: f32) {
        self.output_height = bounded(height, self.output_height, 120., 360.);
    }

    /// Only a successful read (including a missing file) authorizes saving.
    /// A default constructed after a failed read is session-only.
    pub fn save_session(&self, path: &Path) -> io::Result<()> {
        if self.writable_path.as_deref() != Some(path) {
            return Ok(());
        }
        self.save(path)
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing settings directory"))?;
        let bytes = serde_json::to_vec_pretty(self)?;
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut temp, &bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|err| err.error)?;
        Ok(())
    }

    pub fn remove(&mut self, path: &Path) {
        self.recent.retain(|old| !same_path(old, path));
    }

    pub fn remember(&mut self, path: PathBuf) {
        if !path.is_absolute() {
            return;
        }
        self.remove(&path);
        self.recent.insert(0, path);
        self.recent.truncate(LIMIT);
    }
}

mod native_paths {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::PathBuf;

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Text(String),
        #[cfg(unix)]
        Unix {
            unix_bytes: Vec<u8>,
        },
        #[cfg(windows)]
        Windows {
            windows_wide: Vec<u16>,
        },
    }

    pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
        paths
            .iter()
            .map(|path| {
                if let Some(text) = path.to_str() {
                    return Stored::Text(text.to_owned());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    Stored::Unix {
                        unix_bytes: path.as_os_str().as_bytes().to_vec(),
                    }
                }
                #[cfg(windows)]
                {
                    use std::os::windows::ffi::OsStrExt;
                    Stored::Windows {
                        windows_wide: path.as_os_str().encode_wide().collect(),
                    }
                }
            })
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<Stored>::deserialize(deserializer)?
            .into_iter()
            .map(|stored| match stored {
                Stored::Text(text) => PathBuf::from(text),
                #[cfg(unix)]
                Stored::Unix { unix_bytes } => {
                    use std::os::unix::ffi::OsStringExt;
                    std::ffi::OsString::from_vec(unix_bytes).into()
                }
                #[cfg(windows)]
                Stored::Windows { windows_wide } => {
                    use std::os::windows::ffi::OsStringExt;
                    std::ffi::OsString::from_wide(&windows_wide).into()
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_save_cannot_overwrite_a_failed_load() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("gui-v1.json");
        let legacy = dir.path().join("presets.json");
        fs::write(&legacy, "untouched")?;
        for original in [
            &b"{\"version\":17,\"recent\":[],\"size\":[900,600],\"settings_width\":280}"[..],
            &b"invalid preferences \xff"[..],
        ] {
            fs::write(&path, original)?;
            let mut fallback = Preferences::load(&path).unwrap_or_default();
            fallback.remember(dir.path().to_owned());
            fallback.size = [600., 450.];
            fallback.save_session(&path)?;
            assert_eq!(fs::read(&path)?, original);
        }
        let unreadable = dir.path().join("not-a-file");
        fs::create_dir(&unreadable)?;
        fs::write(unreadable.join("sentinel"), "untouched")?;
        assert!(Preferences::load(&unreadable).is_err());
        Preferences::default().save_session(&unreadable)?;
        assert_eq!(
            fs::read_to_string(unreadable.join("sentinel"))?,
            "untouched"
        );
        assert_eq!(fs::read_to_string(&legacy)?, "untouched");

        fs::remove_file(&path)?;
        let mut loaded = Preferences::load(&path)?;
        loaded.remember(dir.path().to_owned());
        loaded.save_session(&path)?;
        assert_eq!(Preferences::load(&path)?.recent, vec![dir.path()]);
        Ok(())
    }

    #[test]
    fn bounded_recent_roundtrip_and_unknown_version() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("gui-v1.json");
        let legacy = dir.path().join("presets.json");
        fs::write(&legacy, "untouched")?;
        let mut settings = Preferences::default();
        for i in 0..25 {
            settings.remember(dir.path().join(i.to_string()));
        }
        settings.remember(dir.path().join("10"));
        settings.save(&file)?;
        let mut loaded = Preferences::load(&file)?;
        assert_eq!(loaded.recent.len(), 20);
        assert_eq!(loaded.recent[0], dir.path().join("10"));
        loaded.remove(&dir.path().join("10"));
        assert_eq!(loaded.recent.len(), 19);
        assert!(loaded.save(dir.path()).is_err());
        fs::write(
            &file,
            r#"{"version":17,"recent":[],"size":[900,600],"settings_width":280}"#,
        )?;
        assert!(Preferences::load(&file).is_err());
        assert_eq!(fs::read_to_string(legacy)?, "untouched");
        Ok(())
    }

    #[test]
    fn restored_and_live_panel_dimensions_are_sanitized_without_position_state() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("gui-v1.json");
        fs::write(
            &file,
            r#"{"version":1,"recent":[],"size":[9000,10],"settings_width":900,"tree_width":900,"output_height":10}"#,
        )?;
        let mut prefs = Preferences::load(&file)?;
        assert_eq!(prefs.size, [1920., 420.]);
        assert_eq!(prefs.settings_width, 440.);
        assert_eq!(prefs.tree_width, 520.);
        assert_eq!(prefs.output_height, 120.);

        prefs.remember_window_size([f32::NAN, 9000.]);
        prefs.remember_panel_widths(f32::INFINITY, 100.);
        prefs.remember_output_height(f32::NAN);
        assert_eq!(prefs.size, [1920., 1200.]);
        assert_eq!(prefs.tree_width, 520.);
        assert_eq!(prefs.settings_width, 220.);
        assert_eq!(prefs.output_height, 120.);
        Ok(())
    }

    #[test]
    fn old_version_one_preferences_default_new_panel_dimensions() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("gui-v1.json");
        fs::write(
            &file,
            r#"{"version":1,"recent":[],"size":[900,600],"settings_width":280}"#,
        )?;
        let prefs = Preferences::load(&file)?;
        assert_eq!(prefs.tree_width, default_tree_width());
        assert_eq!(prefs.output_height, default_output_height());
        Ok(())
    }
}
