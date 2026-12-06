//! Catalog-only precedence; never consult this policy to authorize publication.
#![allow(dead_code)]

use crate::context::{RelativeKey, SelectionOverride};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub(crate) struct CatalogPolicy {
    pub recursive: bool,
    /// The headless adapter has no protected-file confirmation UI.
    pub headless: bool,
    pub smart: bool,
    pub gitignore: bool,
    pub patterns: Vec<String>,
    pub choices: BTreeMap<RelativeKey, SelectionOverride>,
    pub acknowledged: BTreeSet<RelativeKey>,
}

impl Default for CatalogPolicy {
    fn default() -> Self {
        Self {
            recursive: true,
            headless: false,
            smart: true,
            gitignore: true,
            patterns: Vec::new(),
            choices: BTreeMap::new(),
            acknowledged: BTreeSet::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reason {
    Safety(&'static str),
    Artifact,
    Protected,
    NonRecursive,
    Exact,
    UserPattern {
        pattern: String,
        included: bool,
    },
    GitRule {
        file: PathBuf,
        pattern: String,
        included: bool,
    },
    Smart(&'static str),
    Ordinary,
    Unreadable,
}

pub(crate) fn protected(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.as_encoded_bytes().to_ascii_lowercase();
    let env = name == b".env" || name.starts_with(b".env.");
    let example = [".example", ".sample", ".template", ".dist"]
        .iter()
        .any(|suffix| name.ends_with(suffix.as_bytes()));
    (env && !example)
        || matches!(
            name.as_slice(),
            b"id_rsa"
                | b"id_ed25519"
                | b"id_ecdsa"
                | b"id_dsa"
                | b".netrc"
                | b"_netrc"
                | b".npmrc"
                | b".pypirc"
                | b"credentials.json"
        )
        || [".pem", ".key", ".pfx", ".p12", ".ppk"]
            .iter()
            .any(|suffix| name.ends_with(suffix.as_bytes()))
}

pub(crate) fn matcher<'a>(
    base: &Path,
    from: Option<PathBuf>,
    lines: impl IntoIterator<Item = &'a str>,
) -> (Option<Gitignore>, usize) {
    compile_matcher(base, from, lines, false)
}

pub(crate) fn scoped_matcher<'a>(
    base: &Path,
    from: PathBuf,
    lines: impl IntoIterator<Item = &'a str>,
    headless: bool,
) -> (Option<Gitignore>, usize) {
    compile_matcher(base, Some(from), lines, headless)
}

fn compile_matcher<'a>(
    base: &Path,
    from: Option<PathBuf>,
    lines: impl IntoIterator<Item = &'a str>,
    strict: bool,
) -> (Option<Gitignore>, usize) {
    let mut builder = GitignoreBuilder::new(base);
    if strict {
        builder.allow_unclosed_class(false);
    }
    let mut errors = 0;
    for line in lines {
        if line.len() > 4096
            || (strict && line.contains('\0'))
            || builder.add_line(from.clone(), line).is_err()
        {
            errors += 1;
        }
    }
    match builder.build() {
        Ok(result) => (Some(result), errors),
        Err(_) => (None, errors + 1),
    }
}

/// Slash-separated root-relative globs. A trailing slash matches directories
/// only. A bare name matches at the root; use `**/name` for any depth.
pub(crate) fn headless_matcher<'a>(
    root: &Path,
    patterns: impl IntoIterator<Item = &'a str>,
) -> Result<Gitignore, String> {
    let mut builder = GitignoreBuilder::new(root);
    builder.allow_unclosed_class(false);
    for (index, pattern) in patterns.into_iter().enumerate() {
        if index >= 1024 {
            return Err("too many glob rules (maximum 1024)".into());
        }
        if pattern.len() > 4096
            || pattern.starts_with('!')
            || pattern.ends_with(char::is_whitespace)
            || pattern.contains(['\\', '\n', '\r', '\0'])
            || pattern
                .strip_suffix('/')
                .unwrap_or(pattern)
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
            || RelativeKey::new(Path::new(pattern)).is_err()
        {
            return Err(format!(
                "invalid root-relative glob {pattern:?}; use '/' separators"
            ));
        }
        builder
            .add_line(None, &format!("/{pattern}"))
            .map_err(|e| e.to_string())?;
    }
    builder.build().map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Evidence {
    pub cargo: bool,
    pub node: bool,
    pub python: bool,
    pub cmake: bool,
    pub java: bool,
    pub dotnet: bool,
}

impl CatalogPolicy {
    pub fn decide<'a>(
        &self,
        key: &RelativeKey,
        absolute: &Path,
        directory: bool,
        user: Option<&Gitignore>,
        git: impl DoubleEndedIterator<Item = &'a Gitignore>,
        evidence: Evidence,
    ) -> (bool, Reason) {
        let choice = self.choices.get(key);
        if self.headless && protected(key.as_path()) {
            return (false, Reason::Protected);
        }
        if !directory
            && protected(key.as_path())
            && !(self.acknowledged.contains(key) && choice == Some(&SelectionOverride::Include))
        {
            return (false, Reason::Protected);
        }
        match choice {
            Some(SelectionOverride::Include) => return (true, Reason::Exact),
            Some(SelectionOverride::Exclude) => return (false, Reason::Exact),
            _ => {}
        }
        if let Some(user) = user {
            if let Some(glob) = user.matched(absolute, directory).inner() {
                let included = glob.is_whitelist();
                return (
                    included,
                    Reason::UserPattern {
                        pattern: glob.original().into(),
                        included,
                    },
                );
            }
        }
        for scope in git.rev() {
            if let Some(glob) = scope.matched(absolute, directory).inner() {
                let included = glob.is_whitelist();
                return (
                    included,
                    Reason::GitRule {
                        file: glob.from().expect("scoped ignore provenance").to_owned(),
                        pattern: glob.original().into(),
                        included,
                    },
                );
            }
        }
        let name = key
            .as_path()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let name = name.to_ascii_lowercase();
        let smart = if directory {
            match name.as_str() {
                "node_modules" => Some("Node dependency directory"),
                "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" => {
                    Some("Python cache")
                }
                ".cache" => Some("cache directory"),
                "target" if evidence.cargo || evidence.java => Some("project build output"),
                ".venv" | "venv" if evidence.python => Some("Python environment"),
                "dist" if evidence.node || evidence.python => Some("distribution output"),
                "build" if evidence.cmake || evidence.java => Some("project build output"),
                "bin" | "obj" if evidence.dotnet => Some(".NET build output"),
                _ => None,
            }
        } else {
            match key
                .as_path()
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some(
                    "exe" | "dll" | "so" | "dylib" | "o" | "obj" | "a" | "lib" | "class" | "pyc"
                    | "bin" | "jar" | "zip" | "png" | "jpg" | "pdf",
                ) => Some("binary filename"),
                Some("tmp" | "swp" | "cache") => Some("temporary/cache filename"),
                _ => None,
            }
        };
        match smart.filter(|_| self.smart) {
            Some(reason) => (false, Reason::Smart(reason)),
            None => (true, Reason::Ordinary),
        }
    }
}
