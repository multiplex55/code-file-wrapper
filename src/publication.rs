//! File identity and atomic sibling publication for local filesystems.
use crate::context::Cancellation;
use crate::file_ops::{is_git_component, is_link, replaceable_wrapper};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Error, ErrorKind, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use tempfile::{Builder, NamedTempFile};

pub(crate) const TEMP_PREFIX: &str = ".cfw-export-";
pub(crate) const WRAPPER_REPLACEMENT_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity(u64, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) identity: Identity,
    pub(crate) links: u64,
    pub(crate) size: u64,
    pub(crate) modified: SystemTime,
}

pub(crate) type Fingerprint = [u8; 32];

/// Evidence captured from the file handle that was atomically committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PublishedArtifact {
    pub(crate) path: PathBuf,
    pub(crate) identity: Identity,
    pub(crate) size: u64,
    pub(crate) fingerprint: Fingerprint,
}

/// Shared across preview planning, render passes and source revalidation.
#[derive(Debug)]
pub(crate) struct PreviewBudget {
    remaining: Cell<usize>,
}

impl PreviewBudget {
    pub(crate) const PER_FILE: usize = 4 * 1024 * 1024;

    pub(crate) fn new() -> Self {
        Self {
            remaining: Cell::new(32 * 1024 * 1024),
        }
    }

    pub(crate) fn limit(reason: &str) -> Error {
        Error::new(
            ErrorKind::FileTooLarge,
            format!(
                "Exact package preview unavailable: {reason}. Generate still uses the full inputs."
            ),
        )
    }

    pub(crate) fn check_file(&self, stamp: Stamp) -> io::Result<()> {
        if stamp.size > Self::PER_FILE as u64 {
            return Err(Self::limit(
                "an input exceeds the 4 MiB per-file work limit",
            ));
        }
        Ok(())
    }

    pub(crate) fn charge(&self, n: usize) -> io::Result<()> {
        self.remaining.set(
            self.remaining
                .get()
                .checked_sub(n)
                .ok_or_else(|| Self::limit("the 32 MiB aggregate input work limit was reached"))?,
        );
        Ok(())
    }
}

pub(crate) fn read_chunks(
    reader: impl Read,
    cancel: &Cancellation,
    budget: Option<&PreviewBudget>,
    consume: impl FnMut(&[u8]),
) -> io::Result<()> {
    read_chunks_with_first_chunk_hook(reader, cancel, budget, consume, || Ok(()))
}

fn read_chunks_with_first_chunk_hook(
    mut reader: impl Read,
    cancel: &Cancellation,
    budget: Option<&PreviewBudget>,
    mut consume: impl FnMut(&[u8]),
    after_first_chunk: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut after_first_chunk = Some(after_first_chunk);
    let mut chunk = [0; 16 * 1024];
    let mut file_bytes = 0;
    loop {
        cancel.check()?;
        let read = match reader.read(&mut chunk) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            other => other?,
        };
        cancel.check()?;
        if read == 0 {
            return Ok(());
        }
        if let Some(budget) = budget {
            file_bytes += read;
            if file_bytes > PreviewBudget::PER_FILE {
                return Err(PreviewBudget::limit(
                    "an input exceeds the 4 MiB per-file work limit",
                ));
            }
            budget.charge(read)?;
        }
        consume(&chunk[..read]);
        if let Some(after_first_chunk) = after_first_chunk.take() {
            after_first_chunk()?;
        }
    }
}

pub(crate) fn fingerprint_checked(
    reader: impl Read,
    cancel: &Cancellation,
    budget: Option<&PreviewBudget>,
) -> io::Result<Fingerprint> {
    fingerprint_checked_with_hook(reader, cancel, budget, || Ok(()))
}

fn fingerprint_checked_with_hook(
    reader: impl Read,
    cancel: &Cancellation,
    budget: Option<&PreviewBudget>,
    after_first_chunk: impl FnOnce() -> io::Result<()>,
) -> io::Result<Fingerprint> {
    let mut hash = Sha256::new();
    read_chunks_with_first_chunk_hook(
        reader,
        cancel,
        budget,
        |chunk| hash.update(chunk),
        after_first_chunk,
    )?;
    Ok(hash.finalize().into())
}

pub(crate) fn fingerprint(mut reader: impl Read) -> io::Result<Fingerprint> {
    let mut hash = Sha256::new();
    io::copy(&mut reader, &mut hash)?;
    Ok(hash.finalize().into())
}

pub(crate) fn inspect(file: &File) -> io::Result<Stamp> {
    let metadata = file.metadata()?;
    if is_link(&metadata) {
        return Err(unsafe_path("reparse point or symlink"));
    }
    #[cfg(unix)]
    let (identity, links) = {
        use std::os::unix::fs::MetadataExt;
        (Identity(metadata.dev(), metadata.ino()), metadata.nlink())
    };
    #[cfg(windows)]
    let (identity, links) = {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The File owns a live handle and info is writable for the duration of the call.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }?;
        (
            Identity(
                info.dwVolumeSerialNumber.into(),
                (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            ),
            info.nNumberOfLinks.into(),
        )
    };
    Ok(Stamp {
        identity,
        links,
        size: metadata.len(),
        modified: metadata.modified()?,
    })
}

fn unsafe_path(reason: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, reason)
}

fn open(path: &Path, directory: bool) -> io::Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    if is_link(&metadata)
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(unsafe_path("unsafe or unexpected filesystem object"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // OPEN_REPARSE_POINT; BACKUP_SEMANTICS permits directory handles.
        options.custom_flags(0x00200000 | 0x02000000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if is_link(&metadata)
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(unsafe_path("filesystem object changed while opening"));
    }
    Ok(file)
}

pub(crate) fn open_file(path: &Path) -> io::Result<File> {
    open(path, false)
}

/// Guard every canonical directory component, not just the final parent.
#[derive(Debug)]
pub(crate) struct DirectoryChain(Vec<(PathBuf, File, Identity)>);

impl DirectoryChain {
    pub(crate) fn capture(path: &Path) -> io::Result<Self> {
        let mut chain = Vec::new();
        for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let file = open(ancestor, true)?;
            let identity = inspect(&file)?.identity;
            chain.push((ancestor.to_owned(), file, identity));
        }
        Ok(Self(chain))
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        for (path, _, identity) in &self.0 {
            if inspect(&open(path, true)?)?.identity != *identity {
                return Err(unsafe_path("directory identity changed; refresh and retry"));
            }
        }
        Ok(())
    }

    pub(crate) fn leaf(&self) -> Identity {
        self.0.last().expect("canonical directory has a root").2
    }

    pub(crate) fn open_source(
        &self,
        root: &Path,
        key: &crate::context::RelativeKey,
    ) -> io::Result<File> {
        self.check()?;
        let path = crate::file_ops::source_path(root, key)?;
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::fd::{AsRawFd, FromRawFd};
            use std::os::unix::ffi::OsStrExt;
            let mut dir = self.0.last().unwrap().1.try_clone()?;
            let mut parts = key.as_path().components().peekable();
            while let Some(part) = parts.next() {
                let name = CString::new(part.as_os_str().as_bytes())?;
                let directory = parts.peek().is_some();
                let flags = libc::O_RDONLY
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK
                    | if directory { libc::O_DIRECTORY } else { 0 };
                // Each lookup is relative to a live directory handle and must
                // not follow links, even if a checked pathname is swapped.
                let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
                if fd < 0 {
                    let err = Error::last_os_error();
                    return if err.raw_os_error() == Some(libc::ELOOP) {
                        Err(unsafe_path("source became a symlink"))
                    } else {
                        Err(err)
                    };
                }
                dir = unsafe { File::from_raw_fd(fd) };
            }
            if !dir.metadata()?.is_file() || inspect(&dir)? != inspect(&open_file(&path)?)? {
                return Err(unsafe_path("source changed while opening"));
            }
            Ok(dir)
        }
        #[cfg(windows)]
        {
            let file = open_file(&path)?;
            let resolved = final_path(&file)?;
            if resolved != path.canonicalize()?
                || !resolved.starts_with(root)
                || resolved.components().any(is_git_component)
            {
                return Err(unsafe_path(
                    "source handle resolved outside its expected path",
                ));
            }
            Ok(file)
        }
    }
}

/// Do not let tempfile's path-based Drop unlink an unrelated replacement.
/// As with publication itself, the final identity-check/unlink pair is not CAS.
pub(crate) struct Temporary {
    file: Option<NamedTempFile>,
    parent: Arc<DirectoryChain>,
}

impl Temporary {
    pub(crate) fn file(&self) -> &File {
        self.file.as_ref().unwrap().as_file()
    }

    pub(crate) fn file_mut(&mut self) -> &mut File {
        self.file.as_mut().unwrap().as_file_mut()
    }

    fn check(&self) -> io::Result<()> {
        self.parent.check()?;
        let temporary = self.file.as_ref().unwrap();
        let stamp = inspect(temporary.as_file())?;
        if stamp.links != 1 || inspect(&open_file(temporary.path())?)? != stamp {
            return Err(unsafe_path("temporary export changed before publication"));
        }
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if self.file.is_some() && self.check().is_ok() {
            if let Some(owned) = self.file.as_mut() {
                owned.disable_cleanup(false);
            }
        }
    }
}

#[cfg(windows)]
fn final_path(file: &File) -> io::Result<PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED};
    let mut buffer = vec![0; 512];
    loop {
        let length = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(file.as_raw_handle()),
                &mut buffer,
                FILE_NAME_NORMALIZED,
            )
        } as usize;
        if length == 0 {
            return Err(Error::last_os_error());
        }
        if length < buffer.len() {
            return Ok(std::ffi::OsString::from_wide(&buffer[..length]).into());
        }
        buffer.resize(length + 1, 0);
    }
}

#[derive(Debug)]
pub(crate) struct Destination {
    path: PathBuf,
    requested_parent: PathBuf,
    parent: Arc<DirectoryChain>,
    existing: Option<(File, Stamp, Fingerprint)>,
    existing_path: Option<PathBuf>,
    in_root: bool,
    verified: bool,
    check_actual_path: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Replacement {
    Verified,
    Never,
    External,
}

pub(crate) enum VerificationChunk {
    Temporary,
    Destination,
}

fn check_headless_output_path(path: &Path) -> io::Result<()> {
    if path.components().any(is_git_component) {
        return Err(unsafe_path("cannot export into Git internals"));
    }
    if path.ancestors().any(crate::catalog_policy::protected) {
        return Err(unsafe_path("protected output path"));
    }
    if let Some(name) = path.file_name() {
        let name = name.as_encoded_bytes();
        if name.eq_ignore_ascii_case(b".gitignore") {
            return Err(unsafe_path(
                "a Git ignore control cannot be an output destination",
            ));
        }
        if name
            .get(..TEMP_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(TEMP_PREFIX.as_bytes()))
        {
            return Err(unsafe_path("reserved temporary export filename"));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn headless_output_actual_path(file: &File, _: &Path) -> io::Result<PathBuf> {
    final_path(file)
}

#[cfg(not(windows))]
fn headless_output_actual_path(_: &File, path: &Path) -> io::Result<PathBuf> {
    path.canonicalize()
}

impl Destination {
    pub(crate) fn classify(
        root: &DirectoryChain,
        requested: &Path,
        preview: Option<(&Cancellation, &PreviewBudget)>,
    ) -> io::Result<Self> {
        Self::classify_inner(root, requested, preview, None, None)
    }

    pub(crate) fn classify_ai_text(
        root: &DirectoryChain,
        requested: &Path,
        preview: Option<(&Cancellation, &PreviewBudget)>,
        cancel: &Cancellation,
    ) -> io::Result<Self> {
        Self::classify_inner(root, requested, preview, None, Some(cancel))
    }

    pub(crate) fn classify_headless(
        root: &DirectoryChain,
        requested: &Path,
        policy: Replacement,
        cancel: &Cancellation,
    ) -> io::Result<Self> {
        Self::classify_inner(root, requested, None, Some((policy, cancel)), None)
    }

    fn classify_inner(
        root: &DirectoryChain,
        requested: &Path,
        preview: Option<(&Cancellation, &PreviewBudget)>,
        headless: Option<(Replacement, &Cancellation)>,
        ai_text: Option<&Cancellation>,
    ) -> io::Result<Self> {
        // Path::file_name/parent normalize away terminal separators and `/.`.
        // Do not turn a directory-only spelling into permission to replace a file.
        let separator = |&byte: &u8| byte == b'/' || (cfg!(windows) && byte == b'\\');
        let terminal = requested
            .as_os_str()
            .as_encoded_bytes()
            .rsplit(separator)
            .next();
        if matches!(terminal, Some(b"" | b"." | b"..")) {
            return Err(unsafe_path(
                "output must end in a filename, not a directory component",
            ));
        }
        let name = requested
            .file_name()
            .ok_or_else(|| unsafe_path("missing output filename"))?;
        crate::context::RelativeKey::new(Path::new(name))?;
        if name.as_encoded_bytes().starts_with(TEMP_PREFIX.as_bytes()) {
            return Err(unsafe_path("reserved temporary export filename"));
        }
        let requested_parent = requested
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_owned();
        let parent_path = requested_parent.canonicalize()?;
        if parent_path.components().any(is_git_component)
            || Path::new(name).components().any(is_git_component)
        {
            return Err(unsafe_path("cannot export into Git internals"));
        }
        let parent = Arc::new(DirectoryChain::capture(&parent_path)?);
        let in_root = parent.0.iter().any(|(_, _, id)| *id == root.leaf());
        let path = parent_path.join(name);
        if headless.is_some() || ai_text.is_some() {
            check_headless_output_path(&path)?;
        }
        let mut verified = false;
        let mut actual_path = None;
        let existing = match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(err),
            Ok(_) => {
                if matches!(headless, Some((Replacement::Never, _))) {
                    return Err(unsafe_path("output already exists (--overwrite never)"));
                }
                let mut file = open_file(&path)?;
                let stamp = inspect(&file)?;
                if headless.is_some() || ai_text.is_some() {
                    let actual = headless_output_actual_path(&file, &path)?;
                    check_headless_output_path(&actual)?;
                    actual_path = Some(actual);
                }
                // A second link could be an ignored/pruned source. Do not try to
                // enumerate the volume to prove otherwise.
                if stamp.links != 1 {
                    return Err(unsafe_path(
                        "output has multiple hard links or an unknown link count",
                    ));
                }
                if let Some((_, budget)) = preview {
                    budget.check_file(stamp)?;
                }
                let must_verify = in_root
                    || ai_text.is_some()
                    || matches!(headless, Some((Replacement::Verified, _)));
                let digest = if must_verify {
                    let mut reader = BufReader::new(&mut file);
                    let mut bytes = Vec::new();
                    let first = reader.fill_buf()?.first().copied();
                    if !matches!(first, Some(b'<' | b'*' | b'['))
                        || {
                            if first == Some(b'[') && stamp.size > WRAPPER_REPLACEMENT_LIMIT {
                                return Err(Error::other("existing wrapper candidate exceeds the bounded classification limit"));
                            }
                            if let Some((cancel, budget)) = preview {
                                read_chunks(&mut reader, cancel, Some(budget), |chunk| {
                                    bytes.extend_from_slice(chunk)
                                })?;
                            } else if let Some(cancel) =
                                ai_text.or(headless.map(|(_, cancel)| cancel))
                            {
                                if stamp.size > WRAPPER_REPLACEMENT_LIMIT {
                                    return Err(Error::other("existing wrapper candidate exceeds the bounded classification limit"));
                                }
                                read_chunks(
                                    reader.take(WRAPPER_REPLACEMENT_LIMIT + 1),
                                    cancel,
                                    None,
                                    |chunk| bytes.extend_from_slice(chunk),
                                )?;
                            } else if first == Some(b'[') {
                                reader
                                    .take(WRAPPER_REPLACEMENT_LIMIT + 1)
                                    .read_to_end(&mut bytes)?;
                            } else {
                                reader.read_to_end(&mut bytes)?;
                            }
                            (first == Some(b'[') && bytes.len() as u64 > WRAPPER_REPLACEMENT_LIMIT)
                                || !replaceable_wrapper(&bytes)
                        }
                    {
                        return Err(unsafe_path(if headless.is_some() {
                            "existing output is not a replaceable wrapper"
                        } else {
                            "existing in-project output is not a verified wrapper artifact"
                        }));
                    }
                    verified = true;
                    Sha256::digest(&bytes).into()
                } else if let Some((cancel, budget)) = preview {
                    fingerprint_checked(&mut file, cancel, Some(budget))?
                } else if let Some((_, cancel)) = headless {
                    fingerprint_checked(&mut file, cancel, None)?
                } else {
                    fingerprint(&mut file)?
                };
                Some((file, stamp, digest))
            }
        };
        let existing_path = if headless.is_some() || ai_text.is_some() {
            actual_path
        } else {
            existing.as_ref().map(|_| path.canonicalize()).transpose()?
        };
        let output = Self {
            path,
            requested_parent,
            parent,
            existing,
            existing_path,
            in_root,
            verified,
            check_actual_path: headless.is_some() || ai_text.is_some(),
        };
        output.check_with_budget(
            preview
                .map(|(cancel, budget)| (cancel, Some(budget)))
                .or_else(|| {
                    ai_text
                        .or(headless.map(|(_, cancel)| cancel))
                        .map(|cancel| (cancel, None))
                }),
        )?;
        Ok(output)
    }

    pub(crate) fn existing_stamp(&self) -> Option<Stamp> {
        self.existing.as_ref().map(|(_, stamp, _)| *stamp)
    }

    pub(crate) fn parent_identity(&self) -> Identity {
        self.parent.leaf()
    }

    pub(crate) fn verified(&self) -> bool {
        self.verified
    }

    pub(crate) fn is_in_root(&self) -> bool {
        self.in_root
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn is_chosen(&self, path: &Path) -> bool {
        path == self.path || self.existing_path.as_deref() == Some(path)
    }

    pub(crate) fn check_source(&self, stamp: Stamp) -> io::Result<()> {
        if self
            .existing
            .as_ref()
            .is_some_and(|(_, old, _)| old.identity == stamp.identity)
        {
            return Err(unsafe_path("source and output identify the same file"));
        }
        Ok(())
    }

    pub(crate) fn check(&self, cancel: &Cancellation) -> io::Result<()> {
        self.check_with_budget(Some((cancel, None)))
    }

    fn check_with_budget(
        &self,
        checked_read: Option<(&Cancellation, Option<&PreviewBudget>)>,
    ) -> io::Result<()> {
        self.check_state(
            |current, digest| {
                Ok(match checked_read {
                    Some((cancel, budget)) => fingerprint_checked(current, cancel, budget)?,
                    None => fingerprint(current)?,
                } == *digest)
            },
            checked_read.map(|(cancel, _)| cancel),
        )
    }

    fn check_state(
        &self,
        verify: impl FnOnce(&mut File, &Fingerprint) -> io::Result<bool>,
        cancel: Option<&Cancellation>,
    ) -> io::Result<()> {
        if let Some(cancel) = cancel {
            cancel.check()?;
        }
        self.parent.check()?;
        if inspect(&open(&self.requested_parent.canonicalize()?, true)?)?.identity
            != self.parent.leaf()
        {
            return Err(unsafe_path("output parent changed; refresh and retry"));
        }
        let same = match (&self.existing, fs::symlink_metadata(&self.path)) {
            (None, Err(err)) if err.kind() == ErrorKind::NotFound => true,
            (Some((_, old, digest)), Ok(_)) => {
                let mut current = open_file(&self.path)?;
                let valid_path = |file: &File| -> io::Result<bool> {
                    if !self.check_actual_path {
                        return Ok(true);
                    }
                    let path = headless_output_actual_path(file, &self.path)?;
                    check_headless_output_path(&path)?;
                    Ok(self.existing_path.as_ref() == Some(&path))
                };
                inspect(&current)? == *old
                    && valid_path(&current)?
                    && verify(&mut current, digest)?
                    && inspect(&current)? == *old
                    && {
                        let now = open_file(&self.path)?;
                        inspect(&now)? == *old && valid_path(&now)?
                    }
            }
            _ => false,
        };
        if !same {
            return Err(unsafe_path(
                "output changed since planning; refresh and retry",
            ));
        }
        Ok(())
    }

    pub(crate) fn temporary(&self, cancel: &Cancellation) -> io::Result<Temporary> {
        self.check(cancel)?;
        let mut file = Builder::new()
            .prefix(TEMP_PREFIX)
            .tempfile_in(self.path.parent().unwrap())?;
        file.disable_cleanup(true);
        Ok(Temporary {
            file: Some(file),
            parent: Arc::clone(&self.parent),
        })
    }

    pub(crate) fn publish_checked(
        mut self,
        mut temporary: Temporary,
        finalized: Stamp,
        expected_bytes: Fingerprint,
        cancel: &Cancellation,
        mut after_first_verification_chunk: impl FnMut(VerificationChunk) -> io::Result<()>,
        check_inputs: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<PublishedArtifact> {
        temporary.check()?;
        if inspect(temporary.file())? != finalized {
            return Err(unsafe_path("temporary export changed after finalization"));
        }
        temporary.file_mut().rewind()?;
        // Hash the temporary through the cancellation-aware reader. Keep the
        // injection point after a real digest chunk so tests can cancel or
        // change the destination during verification, not before it starts.
        if fingerprint_checked_with_hook(temporary.file_mut(), cancel, None, || {
            after_first_verification_chunk(VerificationChunk::Temporary)
        })? != expected_bytes
        {
            return Err(unsafe_path(
                "temporary export content changed after rendering",
            ));
        }
        temporary.check()?;
        if inspect(temporary.file())? != finalized {
            return Err(unsafe_path("temporary export changed during verification"));
        }
        // Put both potentially long output digest reads before live source and
        // ignore checks. Only cheap output freshness checks follow those.
        self.check_state(
            |current, digest| {
                Ok(fingerprint_checked_with_hook(current, cancel, None, || {
                    after_first_verification_chunk(VerificationChunk::Destination)
                })? == *digest)
            },
            Some(cancel),
        )?;
        check_inputs()?;
        self.check_state(|_, _| Ok(true), Some(cancel))?;
        temporary.check()?;
        if inspect(temporary.file())? != finalized {
            return Err(unsafe_path("temporary export changed before commit"));
        }
        cancel.check()?;
        // tempfile uses an atomic replacing rename on Windows and Unix.
        // No portable compare-and-replace rename exists for an existing name.
        // These are sequential checks, not an atomic snapshot: input changes
        // after their checks and same-stamp output changes after hashing may
        // escape detection, as may changes in the final pathname race.
        let published_path = self.path.clone();
        let file = temporary.file.take().unwrap();
        let replacing = self.existing.is_some();
        // MoveFileExW cannot replace an open target on Windows. Keep the
        // verified handle pinned until now to avoid file-ID reuse during prep.
        drop(self.existing.take());
        let result = if replacing {
            file.persist(&self.path)
        } else {
            file.persist_noclobber(&self.path)
        };
        match result {
            Ok(committed_file) => {
                // `persist` returns the live handle for the renamed temp file.
                // Capture its identity, not a later path lookup that could
                // already refer to an external replacement.
                let committed = inspect(&committed_file).unwrap_or(finalized);
                Ok(PublishedArtifact {
                    path: published_path,
                    identity: committed.identity,
                    size: finalized.size,
                    fingerprint: expected_bytes,
                })
            }
            Err(err) => {
                temporary.file = Some(err.file);
                Err(err.error)
            }
        }
    }
}
