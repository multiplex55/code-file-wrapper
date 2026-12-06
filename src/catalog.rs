//! Metadata-only catalog, except for scoped control files and bounded artifact probes.
//! Directory traversal is pathname-based: checks reduce, but cannot eliminate,
//! races with concurrent renames/replacements. This is not an export authorization.
#![allow(dead_code)]

use crate::catalog_policy::{matcher, protected, scoped_matcher, CatalogPolicy, Evidence, Reason};
use crate::context::{Cancellation, RelativeKey};
use crate::detection::{
    DetectionAccumulator, DetectionReport, ManifestObservation, RowDetection, MANIFEST_LIMIT,
};
use crate::file_ops::{is_git_component, is_link, verified_wrapper, FOOTER};
use crate::publication::{
    fingerprint, fingerprint_checked, inspect, open_file, DirectoryChain, Fingerprint, Identity,
    Stamp, TEMP_PREFIX,
};
use ignore::gitignore::Gitignore;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Error, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

pub(crate) type Revision = u64;
pub(crate) const BATCH_SIZE: usize = 64;
const MAX_DEPTH: usize = 64;
const IGNORE_LIMIT: usize = 64 * 1024;
const WRAPPER_LIMIT: u64 = 4 * 1024 * 1024;
const TAIL_LIMIT: u64 = 8192;

#[derive(Debug, Clone)]
pub(crate) struct ResolvedRoot {
    pub path: PathBuf,
    pub identity: Identity,
}

#[derive(Debug, Clone)]
pub(crate) enum ScanRoot {
    /// Relative candidates require an explicit absolute base supplied by the adapter.
    Candidate {
        path: PathBuf,
        base: PathBuf,
    },
    Refresh(ResolvedRoot),
}

#[derive(Debug, Clone)]
pub(crate) struct ScanRequest {
    pub revision: Revision,
    pub root: ScanRoot,
    pub policy: CatalogPolicy,
    /// Absolute, or relative to the resolved project root. Include the current
    /// output and any known past/temporary artifact paths.
    pub artifacts: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    File,
    Directory,
    Other,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryState {
    Admitted,
    Excluded,
    Pruned,
    Unreadable,
}

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub key: RelativeKey,
    pub kind: EntryKind,
    pub state: EntryState,
    pub reason: Reason,
    pub bytes: Option<u64>,
    pub modified: Option<SystemTime>,
    pub identity: Option<Identity>,
    pub detection: RowDetection,
}

/// Consumers merge incrementally by native key, not by filesystem iteration order.
pub(crate) type Entries = BTreeMap<RelativeKey, Entry>;

#[derive(Debug, Clone)]
pub(crate) struct Diagnostic {
    pub key: Option<RelativeKey>,
    pub operation: &'static str,
    pub error: ErrorKind,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Counts {
    /// Objects actually reached by discovery, not descendants of pruned roots.
    /// For a cancelled scan these may include work not delivered in a batch.
    pub observed: usize,
    pub admitted_files: usize,
    pub pruned_directories: usize,
    pub unreadable: usize,
    pub diagnostics: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Complete,
    Partial,
    Rejected,
    Cancelled,
}

#[derive(Debug)]
pub(crate) enum ScanUpdate {
    Validated(ResolvedRoot),
    Rejected(Diagnostic),
    Batch {
        entries: Vec<Entry>,
        diagnostics: Vec<Diagnostic>,
        counts: Counts,
    },
    Finished {
        outcome: Outcome,
        counts: Counts,
        detection: DetectionReport,
    },
}

#[derive(Debug)]
pub(crate) struct ScanEvent {
    pub revision: Revision,
    pub update: ScanUpdate,
}

fn unsafe_name(path: &Path) -> bool {
    path.components().any(|component| {
        if is_git_component(component) {
            return true;
        }
        #[cfg(windows)]
        if let Component::Prefix(prefix) = component {
            use std::path::Prefix;
            return !matches!(
                prefix.kind(),
                Prefix::Disk(_)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::UNC(..)
                    | Prefix::VerbatimUNC(..)
            );
        }
        #[cfg(windows)]
        if let Component::Normal(name) = component {
            let name = name.to_string_lossy();
            let stem = name
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            return name.ends_with(['.', ' '])
                || name.contains([':', '*', '?', '"', '<', '>', '|'])
                || name.chars().any(|c| c < ' ')
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                || ["COM", "LPT"].iter().any(|prefix| {
                    stem.strip_prefix(prefix).is_some_and(|n| {
                        matches!(
                            n,
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                    })
                });
        }
        false
    })
}

fn invalid(message: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

fn resolve(root: &ScanRoot) -> io::Result<(ResolvedRoot, DirectoryChain)> {
    let path = match root {
        ScanRoot::Refresh(root) => root.path.clone(),
        ScanRoot::Candidate { path, base } if !path.as_os_str().is_empty() => {
            if path.is_absolute() {
                path.clone()
            } else if base.is_absolute()
                && !path.has_root()
                && !matches!(path.components().next(), Some(Component::Prefix(_)))
            {
                base.join(path)
            } else {
                return Err(invalid("relative candidate requires an absolute base"));
            }
        }
        _ => return Err(invalid("empty project candidate")),
    };
    if !path.is_absolute()
        || unsafe_name(&path)
        || path.components().any(|c| c == Component::ParentDir)
    {
        return Err(invalid("unsafe project candidate"));
    }
    let original = DirectoryChain::capture(&path)?;
    let path = path.canonicalize()?;
    if unsafe_name(&path) {
        return Err(invalid("unsafe resolved root"));
    }
    let chain = DirectoryChain::capture(&path)?;
    original.check()?;
    if original.leaf() != chain.leaf()
        || matches!(root, ScanRoot::Refresh(root) if root.identity != chain.leaf())
    {
        return Err(invalid("project root changed"));
    }
    Ok((
        ResolvedRoot {
            path,
            identity: chain.leaf(),
        },
        chain,
    ))
}

fn artifact_name(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.as_encoded_bytes()
            .get(..TEMP_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(TEMP_PREFIX.as_bytes()))
    })
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Globalization::CompareStringOrdinal;
        // See the path identity fallback in the scanner; compare both canonical
        // spelling and Win32 case-insensitive spelling, never via lossy Unicode.
        let a: Vec<_> = left.as_os_str().encode_wide().collect();
        let b: Vec<_> = right.as_os_str().encode_wide().collect();
        unsafe { CompareStringOrdinal(&a, &b, true) }.0 == 2
    }
    #[cfg(not(windows))]
    false
}

#[derive(Clone, Default)]
pub(crate) struct Artifacts {
    paths: Vec<PathBuf>,
    identities: Vec<Identity>,
}

impl Artifacts {
    /// Exclude paths and pinned identities already resolved by the CLI. Do
    /// not reopen inputs here and accidentally substitute newer identities.
    pub(crate) fn snapshots(paths: Vec<PathBuf>, identities: Vec<Identity>) -> Self {
        Self { paths, identities }
    }

    pub(crate) fn load(paths: &[PathBuf], root: &Path, cancel: &Cancellation) -> io::Result<Self> {
        let mut result = Self::default();
        for path in paths {
            cancel.check()?;
            let path = root.join(path);
            if unsafe_name(&path)
                || !path.is_absolute()
                || path.components().any(|c| c == Component::ParentDir)
            {
                return Err(invalid("unsafe artifact path"));
            }
            if let Some((parent, name)) = path.parent().zip(path.file_name()) {
                match DirectoryChain::capture(parent) {
                    Ok(chain) => {
                        let canonical_parent = parent.canonicalize()?;
                        if unsafe_name(&canonical_parent) {
                            return Err(invalid("unsafe resolved artifact parent"));
                        }
                        result.paths.push(canonical_parent.join(name));
                        match open_file(&path) {
                            Ok(file) => {
                                chain.check()?;
                                result.identities.push(inspect(&file)?.identity);
                                result.paths.push(path.canonicalize()?);
                            }
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    ErrorKind::NotFound | ErrorKind::InvalidInput
                                ) => {}
                            Err(error) => return Err(error),
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            result.paths.push(path);
        }
        Ok(result)
    }

    fn excludes(&self, path: &Path) -> bool {
        artifact_name(path)
            || self
                .paths
                .iter()
                .any(|candidate| same_path(path, candidate))
    }

    pub(crate) fn blocks(&self, path: &Path, identity: Identity) -> bool {
        self.excludes(path) || self.identities.contains(&identity)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Operation {
    Enumerate,
    Read,
}

type Hook<'a> = &'a dyn Fn(Operation, &Path);

enum ControlError {
    Unavailable(io::Error),
    Blocked,
    TooLarge,
    InvalidEncoding,
}

impl From<io::Error> for ControlError {
    fn from(error: io::Error) -> Self {
        Self::Unavailable(error)
    }
}

impl ControlError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Unavailable(error) => error.kind(),
            Self::Blocked => ErrorKind::PermissionDenied,
            Self::TooLarge | Self::InvalidEncoding => ErrorKind::InvalidData,
        }
    }

    fn mutation(&self) -> bool {
        matches!(self, Self::Unavailable(error) if is_mutation(error))
    }
}

#[derive(Debug)]
struct CatalogMutation(&'static str);

impl std::fmt::Display for CatalogMutation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CatalogMutation {}

fn mutation(message: &'static str) -> io::Error {
    Error::other(CatalogMutation(message))
}

fn is_mutation(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<CatalogMutation>())
}

#[derive(Debug)]
enum WrapperProbe {
    Ordinary,
    Artifact,
    Inconclusive,
}

/// Trusted active controls (including confirmed absence) for traversed scopes.
/// A blocked scope contributes no descendants and needs no commit evidence.
#[derive(Default)]
pub(crate) struct IgnoreControls(BTreeMap<RelativeKey, Option<(Stamp, Fingerprint)>>);

impl IgnoreControls {
    pub(crate) fn check(
        &self,
        root: &Path,
        chain: &DirectoryChain,
        cancel: &Cancellation,
    ) -> io::Result<()> {
        for (key, expected) in &self.0 {
            cancel.check()?;
            let path = root.join(key.as_path());
            let unchanged = match expected {
                None => fs::symlink_metadata(&path).is_err_and(|e| e.kind() == ErrorKind::NotFound),
                Some((stamp, digest)) => {
                    let mut file = chain.open_source(root, key)?;
                    inspect(&file)? == *stamp
                        && fingerprint_checked(
                            &mut (&mut file).take(IGNORE_LIMIT as u64 + 1),
                            cancel,
                            None,
                        )? == *digest
                        && inspect(&file)? == *stamp
                        && inspect(&chain.open_source(root, key)?)? == *stamp
                }
            };
            if !unchanged {
                return Err(Error::other(format!(
                    "Git ignore control {:?} changed; retry",
                    key.as_path()
                )));
            }
        }
        Ok(())
    }
}

struct Scan<'a> {
    root: &'a Path,
    chain: &'a DirectoryChain,
    request: &'a ScanRequest,
    cancel: &'a Cancellation,
    emit: &'a mut dyn FnMut(ScanUpdate) -> bool,
    hook: Hook<'a>,
    artifacts: Artifacts,
    user: Option<Gitignore>,
    git: Vec<Gitignore>,
    counts: Counts,
    detection: DetectionAccumulator,
    entries: Vec<Entry>,
    diagnostics: Vec<Diagnostic>,
    controls: Option<&'a mut IgnoreControls>,
}

impl Scan<'_> {
    fn flush(&mut self) -> io::Result<()> {
        if (!self.entries.is_empty() || !self.diagnostics.is_empty())
            && !(self.emit)(ScanUpdate::Batch {
                entries: std::mem::take(&mut self.entries),
                diagnostics: std::mem::take(&mut self.diagnostics),
                counts: self.counts,
            })
        {
            return Err(ErrorKind::Interrupted.into());
        }
        Ok(())
    }

    fn diagnostic(
        &mut self,
        key: Option<RelativeKey>,
        operation: &'static str,
        error: ErrorKind,
    ) -> io::Result<()> {
        self.counts.diagnostics += 1;
        self.diagnostics.push(Diagnostic {
            key,
            operation,
            error,
        });
        if self.diagnostics.len() >= BATCH_SIZE {
            self.flush()?;
        }
        Ok(())
    }

    fn read_text(
        &self,
        key: &RelativeKey,
        guard: &DirectoryChain,
        limit: usize,
    ) -> Result<(String, Stamp), ControlError> {
        self.cancel.check()?;
        let path = self.root.join(key.as_path());
        if self.artifacts.excludes(&path) && self.request.policy.headless {
            return Err(ControlError::Blocked);
        }
        if unsafe_name(key.as_path()) || self.artifacts.excludes(&path) || protected(key.as_path())
        {
            return Err(invalid("unsafe catalog control file").into());
        }
        guard.check()?;
        let file = self.chain.open_source(self.root, key)?;
        let before = inspect(&file)?;
        if self.artifacts.identities.contains(&before.identity) {
            if self.request.policy.headless {
                return Err(ControlError::Blocked);
            }
            return Err(invalid("artifact alias").into());
        }
        if self.request.policy.headless && before.links != 1 {
            return Err(invalid("hard-linked catalog control file").into());
        }
        (self.hook)(Operation::Read, &path);
        self.cancel.check()?;
        guard.check()?;
        let mut bytes = Vec::new();
        (&file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
        guard.check()?;
        if self.request.policy.headless {
            let current = self
                .chain
                .open_source(self.root, key)
                .and_then(|f| inspect(&f));
            if before != inspect(&file)? || !current.is_ok_and(|stamp| stamp == before) {
                return Err(mutation("catalog control file changed").into());
            }
        } else if before != inspect(&file)? {
            return Err(invalid("control file changed").into());
        }
        if bytes.len() > limit {
            return Err(ControlError::TooLarge);
        }
        String::from_utf8(bytes)
            .map(|text| (text, before))
            .map_err(|_| ControlError::InvalidEncoding)
    }

    fn wrapper(
        &self,
        mut file: &fs::File,
        key: &RelativeKey,
        parent: &DirectoryChain,
        size: u64,
    ) -> io::Result<WrapperProbe> {
        if size < crate::ai_text::MARKER.len() as u64 {
            parent.check()?;
            return Ok(WrapperProbe::Ordinary);
        }
        let before = inspect(file)?;
        self.cancel.check()?;
        (self.hook)(Operation::Read, &self.root.join(key.as_path()));
        let check = || {
            self.cancel.check()?;
            parent.check()
        };
        let result = (|| {
            check()?;
            let mut head = [0; 2];
            file.read_exact(&mut head)?;
            if head == *b"[C" {
                let mut marker = [0; crate::ai_text::MARKER.len()];
                marker[..2].copy_from_slice(&head);
                file.read_exact(&mut marker[2..])?;
                if marker == *crate::ai_text::MARKER.as_bytes() {
                    return Ok(WrapperProbe::Artifact);
                }
            }
            if size < FOOTER.len() as u64 || (size > WRAPPER_LIMIT && !self.request.policy.headless)
            {
                return Ok(WrapperProbe::Ordinary);
            }
            if !(head[0] == b'<' && head[1] != b'!' && head[1] != b'?') && head != *b"* " {
                return Ok(WrapperProbe::Ordinary);
            }
            if size > WRAPPER_LIMIT {
                // A possible header proves neither an artifact nor ordinary
                // source. A missing footer in the tail is also inconclusive:
                // arbitrary-length legacy instructions can follow the footer.
                return Ok(WrapperProbe::Inconclusive);
            }
            let mut bytes = Vec::new();
            if !self.request.policy.headless {
                let tail = size.min(TAIL_LIMIT);
                file.seek(SeekFrom::Start(size - tail))?;
                check()?;
                (&mut file).take(tail).read_to_end(&mut bytes)?;
                if !bytes
                    .windows(FOOTER.len())
                    .any(|window| window == FOOTER.as_bytes())
                {
                    return Ok(WrapperProbe::Ordinary);
                }
            }
            file.rewind()?;
            check()?;
            bytes.clear();
            (&mut file)
                .take(WRAPPER_LIMIT + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 != size {
                return Err(if self.request.policy.headless {
                    mutation("artifact candidate changed size")
                } else {
                    invalid("artifact candidate changed size")
                });
            }
            Ok(if verified_wrapper(&bytes) {
                WrapperProbe::Artifact
            } else {
                WrapperProbe::Ordinary
            })
        })();
        self.cancel.check()?;
        if self.request.policy.headless {
            let current = self
                .chain
                .open_source(self.root, key)
                .and_then(|f| inspect(&f));
            if before != inspect(file)? || !current.is_ok_and(|stamp| stamp == before) {
                return Err(mutation("artifact candidate changed"));
            }
        } else if before != inspect(file)? {
            return Err(invalid("artifact candidate changed"));
        }
        parent.check()?;
        result
    }

    /// Probe only names of project markers within a directory already admitted
    /// for enumeration. No manifest contents are needed for pruning evidence.
    fn evidence(&self, directory: &Path) -> Evidence {
        let has = |name| {
            let path = directory.join(name);
            !self.artifacts.excludes(&path)
                && fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !is_link(&m))
        };
        if !self.request.policy.smart {
            return Evidence::default();
        }
        Evidence {
            cargo: has("Cargo.toml"),
            node: has("package.json"),
            python: has("pyproject.toml") || has("requirements.txt") || has("setup.py"),
            cmake: has("CMakeLists.txt"),
            java: has("pom.xml") || has("build.gradle") || has("build.gradle.kts"),
            dotnet: has("Directory.Build.props")
                || has("Directory.Build.targets")
                || has("global.json"),
        }
    }

    fn directory(
        &mut self,
        relative: &Path,
        guard: &DirectoryChain,
        depth: usize,
    ) -> io::Result<()> {
        let items = match self.enumerate(relative, guard) {
            Ok(items) => items,
            Err(error) if self.cancel.check().is_err() => return Err(error),
            Err(error) => {
                self.counts.unreadable += 1;
                return self.diagnostic(
                    RelativeKey::new(relative).ok(),
                    "enumerate directory",
                    error.kind(),
                );
            }
        };
        self.walk(relative, guard, depth, items)
    }

    fn enumerate(&self, relative: &Path, guard: &DirectoryChain) -> io::Result<fs::ReadDir> {
        self.cancel.check()?;
        let path = self.root.join(relative);
        (self.hook)(Operation::Enumerate, &path);
        self.cancel.check()?;
        self.chain.check()?;
        guard.check()?;
        let items = fs::read_dir(&path)?;
        guard.check()?;
        Ok(items)
    }

    fn walk(
        &mut self,
        relative: &Path,
        guard: &DirectoryChain,
        depth: usize,
        items: fs::ReadDir,
    ) -> io::Result<()> {
        let path = self.root.join(relative);
        let mut evidence = self.evidence(&path);
        let mut scoped = false;
        if self.request.policy.gitignore {
            let key = RelativeKey::new(&relative.join(".gitignore"))?;
            match self.read_text(&key, guard, IGNORE_LIMIT) {
                Ok((text, stamp)) => {
                    let rules = if self.request.policy.headless {
                        // Match Git's treatment of a UTF-8 BOM at file start.
                        text.trim_start_matches('\u{feff}')
                    } else {
                        &text
                    };
                    let (compiled, errors) = scoped_matcher(
                        &path,
                        key.as_path().to_owned(),
                        rules.lines(),
                        self.request.policy.headless,
                    );
                    if errors != 0 {
                        self.diagnostic(
                            Some(key.clone()),
                            "parse Git ignore rules",
                            ErrorKind::InvalidData,
                        )?;
                        if self.request.policy.headless {
                            self.counts.unreadable += 1;
                            return Ok(());
                        }
                    }
                    if let Some(controls) = self.controls.as_mut() {
                        controls
                            .0
                            .insert(key, Some((stamp, fingerprint(text.as_bytes())?)));
                    }
                    if let Some(compiled) = compiled {
                        self.git.push(compiled);
                        scoped = true;
                    }
                }
                Err(ControlError::Blocked) => {
                    // No trusted ignore rules for this scope. Do not disclose
                    // its children, even if a later caller accepts a partial scan.
                    self.counts.unreadable += 1;
                    return self.diagnostic(
                        Some(key),
                        "Git ignore rules blocked by artifact or auxiliary input exclusion",
                        ErrorKind::PermissionDenied,
                    );
                }
                Err(error)
                    if error.kind() == ErrorKind::NotFound
                        && (!self.request.policy.headless
                            || fs::symlink_metadata(self.root.join(key.as_path()))
                                .is_err_and(|e| e.kind() == ErrorKind::NotFound)) =>
                {
                    if let Some(controls) = self.controls.as_mut() {
                        controls.0.insert(key, None);
                    }
                }
                Err(error) => {
                    self.cancel.check()?;
                    if error.mutation() {
                        self.diagnostic(
                            Some(key),
                            "Git ignore control changed during discovery",
                            ErrorKind::Other,
                        )?;
                        self.flush()?;
                        return Err(mutation("Git ignore control changed during discovery"));
                    }
                    self.diagnostic(Some(key), "read Git ignore rules", error.kind())?;
                    if self.request.policy.headless {
                        self.counts.unreadable += 1;
                        return Ok(());
                    }
                }
            }
        }
        // bin/obj need sibling project-file evidence even when the directory
        // iterator returns them first. Defer only those exact basenames (at
        // most 16 ASCII case variants), not a directory-sized snapshot.
        let mut dotnet_candidates = Vec::new();
        for item in items {
            self.cancel.check()?;
            match item {
                Ok(item) => {
                    let name = item.file_name();
                    let relative = relative.join(&name);
                    if self.request.policy.smart && !evidence.dotnet {
                        let name = name.as_encoded_bytes();
                        if name.eq_ignore_ascii_case(b"bin") || name.eq_ignore_ascii_case(b"obj") {
                            dotnet_candidates.push(relative);
                            continue;
                        }
                        let dotnet_extension = relative.extension().is_some_and(|extension| {
                            [b"csproj", b"fsproj", b"vbproj"].iter().any(|known| {
                                extension.as_encoded_bytes().eq_ignore_ascii_case(*known)
                            })
                        });
                        if dotnet_extension
                            && !self.artifacts.excludes(&self.root.join(&relative))
                            && item.file_type().is_ok_and(|kind| kind.is_file())
                        {
                            evidence.dotnet = true;
                        }
                    }
                    self.entry(&relative, guard, depth, evidence)?;
                }
                Err(error) => {
                    self.counts.unreadable += 1;
                    self.diagnostic(
                        RelativeKey::new(relative).ok(),
                        "read directory entry",
                        error.kind(),
                    )?;
                }
            }
        }
        for candidate in dotnet_candidates {
            self.cancel.check()?;
            self.entry(&candidate, guard, depth, evidence)?;
        }
        if scoped {
            self.git.pop();
        }
        Ok(())
    }

    fn entry(
        &mut self,
        relative: &Path,
        parent: &DirectoryChain,
        depth: usize,
        evidence: Evidence,
    ) -> io::Result<()> {
        self.counts.observed += 1;
        let key = match RelativeKey::new(relative) {
            Ok(key) => key,
            Err(error) => return self.diagnostic(None, "validate entry name", error.kind()),
        };
        let path = self.root.join(relative);
        let metadata = fs::symlink_metadata(&path);
        let mut entry = Entry {
            key,
            kind: EntryKind::Unknown,
            state: EntryState::Excluded,
            reason: Reason::Safety("unsafe catalog path"),
            bytes: None,
            modified: None,
            identity: None,
            detection: RowDetection::default(),
        };
        let mut child = None;
        if let Ok(metadata) = metadata.as_ref() {
            entry.kind = if is_link(metadata) {
                EntryKind::Other
            } else if metadata.is_dir() {
                EntryKind::Directory
            } else if metadata.is_file() {
                EntryKind::File
            } else {
                EntryKind::Other
            };
            entry.bytes = metadata.is_file().then_some(metadata.len());
            entry.modified = metadata.modified().ok();
            let directory = entry.kind == EntryKind::Directory;
            if entry.kind == EntryKind::Other {
                entry.reason = Reason::Safety("link, reparse point or special object");
            } else if self.request.policy.headless && relative.to_str().is_none() {
                entry.reason = Reason::Safety("non-UTF-8 path");
                self.diagnostic(
                    Some(entry.key.clone()),
                    "validate UTF-8 path",
                    ErrorKind::InvalidData,
                )?;
            } else if unsafe_name(relative)
                || (!self.request.policy.headless && directory && depth >= MAX_DEPTH)
            {
                if directory && depth >= MAX_DEPTH {
                    self.diagnostic(
                        Some(entry.key.clone()),
                        "directory depth limit",
                        ErrorKind::InvalidData,
                    )?;
                }
            } else if self.artifacts.excludes(&path) {
                entry.reason = Reason::Artifact;
            } else {
                let (admit, reason) = self.request.policy.decide(
                    &entry.key,
                    &path,
                    directory,
                    self.user.as_ref(),
                    self.git.iter(),
                    evidence,
                );
                entry.reason = reason;
                // Hidden/ignored files are not content-probed. Artifact identity
                // checks can still supersede exact inclusion and filename rules.
                if !directory && (admit || !self.artifacts.identities.is_empty()) {
                    match self.inspect_entry(&mut entry, parent, admit) {
                        Ok(()) => {}
                        Err(error) => {
                            self.cancel.check()?;
                            if is_mutation(&error) {
                                self.diagnostic(
                                    Some(entry.key.clone()),
                                    "source changed during discovery",
                                    ErrorKind::Other,
                                )?;
                                self.flush()?;
                                return Err(error);
                            }
                            if admit || !self.request.policy.headless {
                                self.unreadable(&mut entry, "inspect file", error.kind())?;
                            }
                        }
                    }
                } else if admit && directory && !self.request.policy.recursive {
                    entry.reason = Reason::NonRecursive;
                } else if admit && directory && depth >= MAX_DEPTH {
                    self.unreadable(&mut entry, "directory depth limit", ErrorKind::InvalidData)?;
                } else if admit && directory {
                    match (|| {
                        parent.check()?;
                        let guard = DirectoryChain::capture(&path)?;
                        parent.check()?;
                        let items = self.enumerate(relative, &guard)?;
                        Ok::<_, io::Error>((guard, items))
                    })() {
                        Ok((guard, items)) => {
                            entry.state = EntryState::Admitted;
                            entry.identity = Some(guard.leaf());
                            child = Some((guard, items));
                        }
                        Err(error) => {
                            self.cancel.check()?;
                            self.unreadable(&mut entry, "enumerate directory", error.kind())?;
                        }
                    }
                }
            }
            if directory && entry.state == EntryState::Excluded {
                entry.state = EntryState::Pruned;
                self.counts.pruned_directories += 1;
            }
        } else if let Err(error) = metadata {
            self.unreadable(&mut entry, "read metadata", error.kind())?;
        }
        self.entries.push(entry);
        if self.entries.len() >= BATCH_SIZE {
            self.flush()?;
        }
        if let Some((guard, items)) = child {
            self.walk(relative, &guard, depth + 1, items)?;
        }
        Ok(())
    }

    fn unreadable(
        &mut self,
        entry: &mut Entry,
        operation: &'static str,
        error: ErrorKind,
    ) -> io::Result<()> {
        entry.state = EntryState::Unreadable;
        entry.reason = Reason::Unreadable;
        self.counts.unreadable += 1;
        self.diagnostic(Some(entry.key.clone()), operation, error)
    }

    fn inspect_entry(
        &mut self,
        entry: &mut Entry,
        parent: &DirectoryChain,
        admit: bool,
    ) -> io::Result<()> {
        parent.check()?;
        let file = self.chain.open_source(self.root, &entry.key)?;
        let stamp = inspect(&file)?;
        if admit
            && self.request.policy.headless
            && (entry.bytes != Some(stamp.size) || entry.modified != Some(stamp.modified))
        {
            return Err(mutation("source metadata changed"));
        }
        entry.identity = Some(stamp.identity);
        if self.artifacts.identities.contains(&stamp.identity) {
            entry.reason = Reason::Artifact;
        } else if admit && self.request.policy.headless && stamp.links != 1 {
            entry.reason = Reason::Safety("hard-linked source may alias a protected path");
        } else if admit {
            if !protected(entry.key.as_path()) {
                match self.wrapper(&file, &entry.key, parent, entry.bytes.unwrap_or(0))? {
                    WrapperProbe::Ordinary => {}
                    WrapperProbe::Artifact => {
                        entry.reason = Reason::Artifact;
                        return Ok(());
                    }
                    WrapperProbe::Inconclusive => {
                        return self.unreadable(
                            entry,
                            "classify possible wrapper within catalog probe limit",
                            ErrorKind::FileTooLarge,
                        );
                    }
                }
            }
            entry.state = EntryState::Admitted;
            self.counts.admitted_files += 1;
            let name = entry.key.as_path().file_name().expect("nonempty file key");
            let text;
            let manifest = if self.detection.wants_manifest(name) && !protected(entry.key.as_path())
            {
                match self.read_text(&entry.key, parent, MANIFEST_LIMIT) {
                    Ok((value, _)) => {
                        text = value;
                        ManifestObservation::Text(&text)
                    }
                    Err(error) => {
                        self.cancel.check()?;
                        if error.mutation() {
                            return Err(mutation("detection manifest changed during discovery"));
                        }
                        self.diagnostic(
                            Some(entry.key.clone()),
                            "read detection manifest",
                            error.kind(),
                        )?;
                        match error {
                            ControlError::TooLarge => ManifestObservation::TooLarge,
                            ControlError::InvalidEncoding => ManifestObservation::InvalidEncoding,
                            ControlError::Unavailable(_) | ControlError::Blocked => {
                                ManifestObservation::Unavailable
                            }
                        }
                    }
                }
            } else {
                ManifestObservation::NotRequested
            };
            entry.detection = self.detection.observe(&entry.key, manifest);
        }
        Ok(())
    }
}

pub(crate) fn scan(
    request: &ScanRequest,
    cancel: &Cancellation,
    emit: &mut dyn FnMut(ScanUpdate) -> bool,
    hook: Hook<'_>,
) -> ScanUpdate {
    scan_inner(request, cancel, emit, hook, None)
}

pub(crate) fn scan_headless(
    request: &ScanRequest,
    cancel: &Cancellation,
    emit: &mut dyn FnMut(ScanUpdate) -> bool,
    hook: Hook<'_>,
    artifacts: Artifacts,
    excludes: Gitignore,
    controls: &mut IgnoreControls,
) -> ScanUpdate {
    scan_inner(
        request,
        cancel,
        emit,
        hook,
        Some((artifacts, excludes, controls)),
    )
}

fn scan_inner(
    request: &ScanRequest,
    cancel: &Cancellation,
    emit: &mut dyn FnMut(ScanUpdate) -> bool,
    hook: Hook<'_>,
    headless: Option<(Artifacts, Gitignore, &mut IgnoreControls)>,
) -> ScanUpdate {
    let empty = |outcome| ScanUpdate::Finished {
        outcome,
        counts: Counts::default(),
        detection: DetectionReport::default(),
    };
    if cancel.check().is_err() {
        return empty(Outcome::Cancelled);
    }
    let result = resolve(&request.root);
    if cancel.check().is_err() {
        return empty(Outcome::Cancelled);
    }
    let (root, chain) = match result {
        Ok(root) => root,
        Err(error) => {
            let emitted = emit(ScanUpdate::Rejected(Diagnostic {
                key: None,
                operation: "validate project root",
                error: error.kind(),
            }));
            return empty(if emitted {
                Outcome::Rejected
            } else {
                Outcome::Cancelled
            });
        }
    };
    if !emit(ScanUpdate::Validated(root.clone())) {
        return empty(Outcome::Cancelled);
    }
    let (artifacts, user, errors, controls) = match headless {
        Some((artifacts, excludes, controls)) => (Ok(artifacts), Some(excludes), 0, Some(controls)),
        None => {
            let (user, errors) = matcher(
                &root.path,
                None,
                request
                    .policy
                    .patterns
                    .iter()
                    .take(1024)
                    .map(String::as_str),
            );
            (
                Artifacts::load(&request.artifacts, &root.path, cancel),
                user,
                errors,
                None,
            )
        }
    };
    if cancel.check().is_err() {
        return empty(Outcome::Cancelled);
    }
    let artifacts = match artifacts {
        Ok(artifacts) => artifacts,
        Err(error) => {
            let counts = Counts {
                diagnostics: 1,
                ..Counts::default()
            };
            let emitted = emit(ScanUpdate::Batch {
                entries: vec![],
                diagnostics: vec![Diagnostic {
                    key: None,
                    operation: "resolve artifact exclusions",
                    error: error.kind(),
                }],
                counts,
            });
            return ScanUpdate::Finished {
                outcome: if emitted {
                    Outcome::Partial
                } else {
                    Outcome::Cancelled
                },
                counts,
                detection: DetectionReport::default(),
            };
        }
    };
    let mut scan = Scan {
        root: &root.path,
        chain: &chain,
        request,
        cancel,
        emit,
        hook,
        artifacts,
        user,
        git: vec![],
        counts: Counts::default(),
        detection: DetectionAccumulator::default(),
        entries: vec![],
        diagnostics: vec![],
        controls,
    };
    let result = (|| {
        if errors != 0 || request.policy.patterns.len() > 1024 {
            scan.diagnostic(None, "parse user ignore rules", ErrorKind::InvalidData)?;
        }
        scan.directory(Path::new(""), &chain, 0)?;
        scan.flush()
    })();
    let outcome = if cancel.check().is_err()
        || result
            .as_ref()
            .is_err_and(|e| e.kind() == ErrorKind::Interrupted)
    {
        Outcome::Cancelled
    } else if result.as_ref().is_err_and(is_mutation) {
        Outcome::Rejected
    } else if scan.counts.diagnostics != 0 || result.is_err() {
        Outcome::Partial
    } else {
        Outcome::Complete
    };
    ScanUpdate::Finished {
        outcome,
        counts: scan.counts,
        detection: scan.detection.finish(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::context::SelectionOverride;
    use std::cell::RefCell;
    use std::ffi::OsStr;

    pub(crate) fn request(path: &Path, revision: Revision) -> ScanRequest {
        ScanRequest {
            revision,
            root: ScanRoot::Candidate {
                path: path.to_owned(),
                base: PathBuf::new(),
            },
            policy: CatalogPolicy::default(),
            artifacts: vec![],
        }
    }

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    pub(crate) fn write(root: &Path, name: &str, contents: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn collect(request: &ScanRequest, hook: Hook<'_>) -> (Entries, Outcome, Counts) {
        let mut rows = Entries::new();
        let done = scan(
            request,
            &Cancellation::default(),
            &mut |event| {
                if let ScanUpdate::Batch {
                    entries,
                    diagnostics,
                    ..
                } = event
                {
                    assert!(entries.len() <= BATCH_SIZE && diagnostics.len() <= BATCH_SIZE);
                    rows.extend(entries.into_iter().map(|entry| (entry.key.clone(), entry)));
                }
                true
            },
            hook,
        );
        let ScanUpdate::Finished {
            outcome, counts, ..
        } = done
        else {
            panic!("missing terminal")
        };
        (rows, outcome, counts)
    }

    #[test]
    fn scoped_git_user_negation_and_exact_reopen_do_not_read_pruned_trees() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "pruned/keep.rs",
            "src/keep.tmp",
            "src/drop.tmp",
            "src/user.tmp",
            "src/space file",
            "src/#literal",
            "target/never/.gitignore",
            "target/never/nothing",
            ".github/workflows/check.yml",
            "build/main.rs",
            "bin/main.rs",
            "dotnet/bin/generated.dll",
            "dotnet/obj/generated.cs",
        ] {
            write(root, path, &"a".repeat(800));
        }
        write(root, "Cargo.toml", "[package]");
        write(root, "dotnet/example.csproj", "<Project />");
        write(root, ".gitignore", "pruned/\n!pruned/keep.rs\n*.tmp\n");
        write(
            root,
            "src/.gitignore",
            "!keep.tmp\n!user.tmp\nspace\\ file\n\\#literal\n",
        );
        write(root, "pruned/.gitignore", "skip.rs\n");
        write(root, "pruned/skip.rs", "skip");
        let mut request = request(root, 1);
        request.policy.patterns.push("/src/user.tmp".into());
        request
            .policy
            .choices
            .insert(key("pruned/keep.rs"), SelectionOverride::Include);
        let operations = RefCell::new(Vec::new());
        let canonical = root.canonicalize().unwrap();
        let trace = |op, path: &Path| {
            operations
                .borrow_mut()
                .push((op, path.strip_prefix(&canonical).unwrap().to_owned()));
        };
        let (rows, outcome, counts) = collect(&request, &trace);
        assert_eq!(outcome, Outcome::Complete);
        assert_eq!(counts.pruned_directories, 4);
        assert_eq!(counts.observed, rows.len());
        assert_eq!(rows[&key("pruned")].state, EntryState::Pruned);
        assert!(!rows.contains_key(&key("pruned/keep.rs")));
        assert!(
            matches!(rows[&key("src/keep.tmp")].reason, Reason::GitRule { ref file, included: true, .. } if file == key("src/.gitignore").as_path())
        );
        assert!(matches!(
            rows[&key("src/user.tmp")].reason,
            Reason::UserPattern {
                included: false,
                ..
            }
        ));
        for path in ["src/drop.tmp", "src/space file", "src/#literal"] {
            assert_eq!(rows[&key(path)].state, EntryState::Excluded, "{path}");
        }
        for path in [
            ".github/workflows/check.yml",
            "build/main.rs",
            "bin/main.rs",
        ] {
            assert_eq!(rows[&key(path)].state, EntryState::Admitted, "{path}");
        }
        assert!(operations
            .borrow()
            .iter()
            .all(|(_, p)| !p.starts_with("pruned")
                && !p.starts_with("target")
                && !p.starts_with("dotnet/bin")
                && !p.starts_with("dotnet/obj")));
        assert!(operations
            .borrow()
            .contains(&(Operation::Read, PathBuf::from(".gitignore"))));
        request
            .policy
            .choices
            .insert(key("pruned"), SelectionOverride::Include);
        let (rows, outcome, _) = collect(&request, &trace);
        assert_eq!(outcome, Outcome::Complete);
        assert_eq!(rows[&key("pruned/keep.rs")].state, EntryState::Admitted);
        assert_eq!(rows[&key("pruned/skip.rs")].state, EntryState::Excluded);
        assert!(operations
            .borrow()
            .contains(&(Operation::Enumerate, PathBuf::from("pruned"))));
    }

    #[test]
    fn acknowledgement_is_per_file_and_example_is_ordinary() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "secrets/.env",
            "secrets/.env.local",
            "secrets/.env.example",
            "secrets/private.pem",
        ] {
            write(dir.path(), name, &"X".repeat(800));
        }
        let mut request = request(dir.path(), 1);
        request
            .policy
            .choices
            .insert(key("secrets"), SelectionOverride::Include);
        request
            .policy
            .choices
            .insert(key("secrets/.env"), SelectionOverride::Include);
        request.policy.acknowledged.insert(key("secrets"));
        let trace = |operation, path: &Path| {
            assert!(operation != Operation::Read || !protected(path));
        };
        let (rows, _, _) = collect(&request, &trace);
        assert_eq!(rows[&key("secrets/.env")].reason, Reason::Protected);
        assert_eq!(
            rows[&key("secrets/.env.example")].state,
            EntryState::Admitted
        );
        request.policy.acknowledged.insert(key("secrets/.env"));
        let (rows, _, _) = collect(&request, &trace);
        assert_eq!(rows[&key("secrets/.env")].state, EntryState::Admitted);
        assert_eq!(rows[&key("secrets/.env.local")].reason, Reason::Protected);
        assert_eq!(rows[&key("secrets/private.pem")].reason, Reason::Protected);
    }

    #[test]
    fn artifacts_win_over_exact_choices_and_hard_link_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "destination.txt",
            "existing non-wrapper must not become input",
        );
        fs::hard_link(root.join("destination.txt"), root.join("alias.rs")).unwrap();
        write(root, "arbitrary.name", FOOTER);
        write(root, ".cfw-export-interrupted", "unfinished");
        write(root, "misleading.txt", &format!("<malformed\n{FOOTER}"));
        let mut request = request(root, 1);
        request.artifacts.push(PathBuf::from(if cfg!(windows) {
            "DESTINATION.TXT"
        } else {
            "destination.txt"
        }));
        for path in [
            "destination.txt",
            "alias.rs",
            "arbitrary.name",
            ".cfw-export-interrupted",
        ] {
            request
                .policy
                .choices
                .insert(key(path), SelectionOverride::Include);
        }
        let (rows, outcome, _) = collect(&request, &|_, _| {});
        assert_eq!(outcome, Outcome::Complete);
        for path in [
            "destination.txt",
            "alias.rs",
            "arbitrary.name",
            ".cfw-export-interrupted",
        ] {
            assert_eq!(rows[&key(path)].reason, Reason::Artifact, "{path}");
        }
        assert_eq!(rows[&key("misleading.txt")].state, EntryState::Admitted);
    }

    #[test]
    fn root_rejection_refresh_identity_and_disappearing_directory_are_truthful() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "gone/child", "gone");
        write(root, "sibling", "kept");
        let request = request(root, 1);
        let resolved = resolve(&request.root).unwrap().0;
        let (rows, outcome, counts) = collect(&request, &|operation, path| {
            if operation == Operation::Enumerate && path.ends_with("gone") {
                fs::remove_dir_all(path).unwrap();
            }
        });
        assert_eq!(outcome, Outcome::Partial);
        assert_eq!(counts.unreadable, 1);
        assert_eq!(rows[&key("gone")].state, EntryState::Unreadable);
        assert_eq!(rows[&key("sibling")].state, EntryState::Admitted);
        assert_eq!(
            collect(&super::tests::request(&root.join("missing"), 2), &|_, _| {}).1,
            Outcome::Rejected
        );
        let mut refresh = request.clone();
        refresh.root = ScanRoot::Refresh(resolved);
        assert_eq!(collect(&refresh, &|_, _| {}).1, Outcome::Complete);

        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let relative = ScanRoot::Candidate {
            path: PathBuf::from("project"),
            base: root.to_owned(),
        };
        let resolved = resolve(&relative).unwrap().0;
        fs::rename(&project, root.join("old-project")).unwrap();
        fs::create_dir(&project).unwrap();
        refresh.root = ScanRoot::Refresh(resolved);
        assert_eq!(collect(&refresh, &|_, _| {}).1, Outcome::Rejected);
    }

    #[cfg(windows)]
    #[test]
    fn junctions_never_enumerated_and_device_aliases_rejected() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        write(&root, ".git/config", "not source");
        let other = dir.path().join("outside");
        write(&other, "file", "outside");
        let junction = root.join("alias");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&other)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        let (rows, outcome, _) = collect(&request(&root, 1), &|_, path| {
            assert!(!path.ends_with("alias") && !path.ends_with(".git"));
        });
        assert_eq!(outcome, Outcome::Complete);
        assert_eq!(rows[&key("alias")].kind, EntryKind::Other);
        assert_eq!(rows[&key(".git")].state, EntryState::Pruned);
        assert_eq!(
            collect(&request(&junction, 2), &|_, _| {}).1,
            Outcome::Rejected
        );
        assert!(unsafe_name(Path::new("dir/CoM¹.txt")));
        assert!(unsafe_name(Path::new("dir/.git.")));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_cycle_protected_alias_and_linked_ignore_are_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".env", "private");
        write(root, "rules", "*.rs\n");
        write(root, "valid.rs", "keep");
        symlink(root, root.join("cycle")).unwrap();
        symlink(".env", root.join("alias.rs")).unwrap();
        symlink("rules", root.join(".gitignore")).unwrap();
        let (rows, outcome, _) = collect(&request(root, 1), &|op, path| {
            assert!(op != Operation::Read || !path.ends_with(".gitignore"));
            assert!(!path.ends_with("cycle") && !path.ends_with("alias.rs"));
        });
        assert_eq!(outcome, Outcome::Partial);
        assert_eq!(rows[&key("cycle")].kind, EntryKind::Other);
        assert_eq!(rows[&key("alias.rs")].kind, EntryKind::Other);
        assert_eq!(rows[&key("valid.rs")].state, EntryState::Admitted);
    }

    #[test]
    fn detection_uses_admitted_files_not_excluded_protected_or_generated_paths() {
        use crate::detection::{LanguageKind, ProjectKind, RecommendationReason};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Cargo.toml", "[package]\nname = \"synthetic\"\n");
        write(root, ".gitignore", "excluded.py\n");
        write(root, "src/main.rs", "fn main() {}\n");
        write(root, "src/unselected.ts", "export const value = 1;\n");
        write(root, "excluded.py", "print('ignored')\n");
        write(root, "target/poison.py", "print('generated')\n");
        write(root, "private.pem", "synthetic protected fixture\n");
        write(root, ".env", "SYNTHETIC=value\n");
        write(root, "generated.cs", "class Generated {}\n");
        write(root, "README.md", "# Synthetic project\n");
        write(root, "docs/guide.md", "Synthetic documentation.\n");
        write(root, ".env.example", "SYNTHETIC=example\n");
        write(root, "unknown.qzx", "unknown");

        let mut request = request(root, 1);
        request.artifacts.push(PathBuf::from("generated.cs"));
        request
            .policy
            .choices
            .insert(key("private.pem"), SelectionOverride::Include);
        request.policy.acknowledged.insert(key("private.pem"));
        assert!(
            !request
                .policy
                .choices
                .contains_key(&key("src/unselected.ts")),
            "the admitted TypeScript file has no manual choice"
        );

        let mut rows = Entries::new();
        let result = scan(
            &request,
            &Cancellation::default(),
            &mut |event| {
                if let ScanUpdate::Batch { entries, .. } = event {
                    rows.extend(entries.into_iter().map(|entry| (entry.key.clone(), entry)));
                }
                true
            },
            &|_, _| {},
        );
        let ScanUpdate::Finished {
            outcome, detection, ..
        } = result
        else {
            panic!("missing terminal");
        };
        assert_eq!(outcome, Outcome::Complete);
        assert_eq!(rows[&key("src/unselected.ts")].state, EntryState::Admitted);
        assert_eq!(rows[&key("excluded.py")].state, EntryState::Excluded);
        assert_eq!(rows[&key("private.pem")].state, EntryState::Admitted);
        assert_eq!(rows[&key(".env")].reason, Reason::Protected);
        assert_eq!(rows[&key("generated.cs")].reason, Reason::Artifact);
        assert_eq!(rows[&key("target")].state, EntryState::Pruned);
        assert!(!rows.contains_key(&key("target/poison.py")));

        assert_eq!(
            detection.languages,
            [LanguageKind::Rust, LanguageKind::TypeScript]
                .into_iter()
                .collect()
        );
        assert_eq!(
            detection.projects,
            [ProjectKind::RustCargo].into_iter().collect()
        );
        assert!(!detection.languages.contains(&LanguageKind::Python));
        assert!(!detection.languages.contains(&LanguageKind::CSharp));
        assert!(!detection.unknown_extensions.contains_key(OsStr::new("pem")));
        assert_eq!(rows[&key("unknown.qzx")].state, EntryState::Admitted);
        assert!(rows[&key("src/unselected.ts")]
            .detection
            .recommendations
            .contains(&RecommendationReason::Source(LanguageKind::TypeScript)));
        assert!(rows[&key(".env.example")]
            .detection
            .recommendations
            .contains(&RecommendationReason::SafeExample));
        assert!(rows[&key("docs/guide.md")]
            .detection
            .recommendations
            .contains(&RecommendationReason::Documentation));
        for excluded in [
            "excluded.py",
            "private.pem",
            ".env",
            "generated.cs",
            "target/poison.py",
            "unknown.qzx",
        ] {
            assert!(
                rows.get(&key(excluded))
                    .is_none_or(|row| row.detection.recommendations.is_empty()),
                "{excluded} became a recommendation"
            );
            assert!(
                !detection
                    .evidence
                    .iter()
                    .any(|evidence| evidence.path == key(excluded)),
                "{excluded} became evidence"
            );
        }
        assert!(detection
            .evidence
            .iter()
            .all(|evidence| !evidence.path.as_path().is_absolute()));
    }

    #[test]
    fn oversized_manifest_read_falls_back_to_filename_evidence_without_scanning_ignored_copy() {
        use crate::detection::{ManifestStatus, ProjectKind};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", &" ".repeat(MANIFEST_LIMIT + 1));
        write(root, ".gitignore", "ignored/\n");
        write(root, "src/app.ts", "export const value = 1;\n");
        write(
            root,
            "ignored/package.json",
            r#"{"workspaces":["must-not-be-read"]}"#,
        );
        let canonical = root.canonicalize().unwrap();
        let reads = RefCell::new(Vec::new());
        let hook = |operation, path: &Path| {
            if operation == Operation::Read {
                reads
                    .borrow_mut()
                    .push(path.strip_prefix(&canonical).unwrap().to_owned());
            }
        };

        let result = scan(
            &request(root, 1),
            &Cancellation::default(),
            &mut |event| {
                if let ScanUpdate::Batch { entries, .. } = event {
                    for entry in entries {
                        if entry.key == key("package.json") {
                            assert_eq!(
                                entry.detection.manifest_status,
                                Some(ManifestStatus::TooLarge)
                            );
                        }
                    }
                }
                true
            },
            &hook,
        );
        let ScanUpdate::Finished {
            outcome,
            detection,
            counts,
        } = result
        else {
            panic!("missing terminal");
        };
        assert_eq!(outcome, Outcome::Partial);
        assert_eq!(counts.diagnostics, 1);
        assert!(reads.borrow().contains(&PathBuf::from(".gitignore")));
        assert!(reads.borrow().contains(&PathBuf::from("package.json")));
        assert!(!reads
            .borrow()
            .contains(&PathBuf::from("ignored/package.json")));
        assert!(detection.projects.contains(&ProjectKind::NodePackage));
        assert!(!detection.projects.contains(&ProjectKind::NodeWorkspace));
        assert_eq!(
            detection.manifest_counts.get(&ManifestStatus::TooLarge),
            Some(&1)
        );
    }

    #[test]
    fn manifest_encoding_and_content_failures_stay_distinct() {
        use crate::detection::ManifestStatus;
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "encoding/package.json", "");
        fs::write(dir.path().join("encoding/package.json"), [0xff]).unwrap();
        write(dir.path(), "content/package.json", "{");
        let (rows, outcome, _) = collect(&request(dir.path(), 1), &|_, _| {});
        assert_eq!(outcome, Outcome::Partial);
        assert_eq!(
            rows[&key("encoding/package.json")]
                .detection
                .manifest_status,
            Some(ManifestStatus::InvalidEncoding)
        );
        assert_eq!(
            rows[&key("content/package.json")].detection.manifest_status,
            Some(ManifestStatus::InvalidContent)
        );
    }

    #[test]
    fn wrapper_probe_rejects_replaced_nested_parent_even_for_negative_header() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let size = FOOTER.len() + 20;
        write(&root, "nested/probe.txt", &"x".repeat(size));
        // Open this same file object through a hard link outside the parent.
        // Windows refuses to rename a directory containing an open pathname;
        // this fixture still exercises a real parent identity replacement.
        let alias = dir.path().join("pinned.txt");
        fs::hard_link(root.join("nested/probe.txt"), &alias).unwrap();
        let mut pinned = open_file(&alias).unwrap();
        let moved = dir.path().join("moved").to_owned();
        let request = request(&root, 1);
        let (resolved, chain) = resolve(&request.root).unwrap();
        let parent = DirectoryChain::capture(&resolved.path.join("nested")).unwrap();
        let hook = |op, path: &Path| {
            assert_eq!(op, Operation::Read);
            fs::rename(path.parent().unwrap(), &moved).unwrap();
            write(path.parent().unwrap(), "probe.txt", FOOTER);
        };
        let scan = Scan {
            root: &resolved.path,
            chain: &chain,
            request: &request,
            cancel: &Cancellation::default(),
            emit: &mut |_| true,
            hook: &hook,
            artifacts: Artifacts::default(),
            user: None,
            git: vec![],
            counts: Counts::default(),
            detection: DetectionAccumulator::default(),
            entries: vec![],
            diagnostics: vec![],
            controls: None,
        };
        let error = scan
            .wrapper(&pinned, &key("nested/probe.txt"), &parent, size as u64)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(
            pinned.stream_position().unwrap(),
            0,
            "read occurred after replacement"
        );
        chain.check().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reserved_temp_prefix_excludes_invalid_utf8_suffix() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let name = Path::new(OsStr::from_bytes(b".CFW-EXPORT-\xff"));
        fs::write(dir.path().join(name), b"temporary").unwrap();
        let (rows, outcome, _) =
            collect(&request(dir.path(), 1), &|_, _| panic!("unexpected read"));
        assert_eq!(outcome, Outcome::Complete);
        assert_eq!(
            rows[&RelativeKey::new(name).unwrap()].reason,
            Reason::Artifact
        );
    }
}
