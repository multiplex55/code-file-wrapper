//! Shared native path and selection contracts. A key is not a filesystem identity.
#![allow(dead_code)] // The explicit/catalog consumers land in subsequent milestones.

use std::io::{self, Error, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RelativeKey(PathBuf);

impl RelativeKey {
    pub fn new(path: &Path) -> io::Result<Self> {
        let mut key = PathBuf::new();
        for component in path.components() {
            let Component::Normal(name) = component else {
                return Err(invalid_key());
            };
            let bytes = name.as_encoded_bytes();
            if bytes.contains(&0) {
                return Err(invalid_key());
            }
            // Reject alternate streams, device syntax and Win32 name normalization.
            #[cfg(windows)]
            if bytes.contains(&b':') || bytes.ends_with(b".") || bytes.ends_with(b" ") {
                return Err(invalid_key());
            }
            key.push(name);
        }
        if key.as_os_str().is_empty() {
            return Err(invalid_key());
        }
        Ok(Self(key))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

fn invalid_key() -> Error {
    Error::new(
        ErrorKind::InvalidInput,
        "expected a nonempty native relative file key without traversal",
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    Eligible,
    Excluded { reason: String, overridable: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionOverride {
    Inherit,
    Include,
    Exclude,
}

pub fn is_selected(
    eligibility: &Eligibility,
    recommended: bool,
    choice: SelectionOverride,
) -> bool {
    match (eligibility, choice) {
        (Eligibility::Eligible, SelectionOverride::Inherit) => recommended,
        (
            Eligibility::Eligible
            | Eligibility::Excluded {
                overridable: true, ..
            },
            SelectionOverride::Include,
        ) => true,
        _ => false,
    }
}

/// Opaque content fingerprint supplied by the producer of original source ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentRevision(pub [u8; 32]);

/// One-based inclusive original source line coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginalLines {
    pub first: std::num::NonZeroUsize,
    pub last: std::num::NonZeroUsize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coverage {
    Full,
    Excerpts {
        revision: ContentRevision,
        lines: Vec<OriginalLines>,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    #[default]
    Full,
    Compact,
    Outline,
    PublicInterface,
    PathOnly,
}

impl Detail {
    pub const ALL: [Self; 5] = [
        Self::Full,
        Self::Compact,
        Self::Outline,
        Self::PublicInterface,
        Self::PathOnly,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "Full source",
            Self::Compact => "Compact source",
            Self::Outline => "Code outline",
            Self::PublicInterface => "Public interface",
            Self::PathOnly => "Path only",
        }
    }

    pub fn accepts_excerpts(self) -> bool {
        !matches!(self, Self::Outline | Self::PublicInterface)
    }

    pub fn requires_rust(self) -> bool {
        matches!(self, Self::Compact | Self::Outline | Self::PublicInterface)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub key: RelativeKey,
    pub coverage: Coverage,
    /// None inherits the request default.
    pub detail: Option<Detail>,
}

#[derive(Debug, Clone)]
pub enum SelectionPolicy {
    Explicit {
        files: Vec<Selection>,
        default_detail: Detail,
        annotate_original_lines: bool,
    },
    LegacyExtensions {
        extensions: Vec<String>,
        recursive: bool,
        ignored_folders: Vec<String>,
    },
}

#[derive(Debug, Default, Clone)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> io::Result<()> {
        if self.is_cancelled() {
            return Err(Error::new(
                ErrorKind::Interrupted,
                "context operation cancelled",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Planning {
        processed: usize,
        total: Option<usize>,
    },
    Analyzing {
        processed: usize,
        total: usize,
    },
    Rendering {
        processed: usize,
        total: usize,
    },
    Publishing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecondaryStatus {
    NotRequested,
    Succeeded,
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_keys_reject_escapes_and_normalize_native_components() {
        for invalid in [
            "",
            ".",
            "..",
            "/rooted",
            "in/../../out",
            "a/../b",
            "nul\0name",
        ] {
            assert!(RelativeKey::new(Path::new(invalid)).is_err(), "{invalid:?}");
        }
        #[cfg(windows)]
        for invalid in [
            r"C:\file",
            r"C:file",
            r"\\server\share\file",
            "dir/file:stream",
            ".git./config",
        ] {
            assert!(RelativeKey::new(Path::new(invalid)).is_err(), "{invalid:?}");
        }
        assert_eq!(
            RelativeKey::new(Path::new("src//./日本語.rs"))
                .unwrap()
                .as_path(),
            Path::new("src").join("日本語.rs")
        );
    }

    #[test]
    fn explicit_choice_overrides_recommendation_but_not_protection() {
        let soft = Eligibility::Excluded {
            reason: "ignored".into(),
            overridable: true,
        };
        let hard = Eligibility::Excluded {
            reason: "protected".into(),
            overridable: false,
        };
        assert!(is_selected(
            &Eligibility::Eligible,
            true,
            SelectionOverride::Inherit
        ));
        assert!(!is_selected(
            &Eligibility::Eligible,
            true,
            SelectionOverride::Exclude
        ));
        assert!(is_selected(&soft, false, SelectionOverride::Include));
        assert!(!is_selected(&soft, true, SelectionOverride::Inherit));
        assert!(!is_selected(&hard, true, SelectionOverride::Include));
    }
}
