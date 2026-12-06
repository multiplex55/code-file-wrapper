//! # Utilities Module
//!
//! This module provides supporting functionality used throughout the application,
//! primarily for system-level tasks such as clipboard interaction and cursor positioning.
//!
//! # Contents
//! - [`copy_to_clipboard`]: Copies the contents of a file to the system clipboard.
//! - [`open_folder_with_default`]: Opens a validated folder with its native file manager.
//! - [`open_file_with_default`]: Opens a validated output file with the platform opener.
//! - [`launch_trusted_editor`]: Starts only an explicitly selected editor executable.
//! - [`get_cursor_position`]: Retrieves the current global mouse cursor position (screen coordinates).
//!
//! # Platform Compatibility
//! - Supports **Windows** (Win32 APIs + `clipboard-win`) and **Linux** (via the `arboard` crate).
//!
//! # Use Cases
//! - GUI positioning based on current cursor location.
//! - Copying the selected output file to the clipboard for easy pasting into external tools (e.g., chatbots, editors).
//!
//! # Notes
//! - Functions in this module are designed to fail gracefully and never panic.
//! - They are safe to call from both GUI and CLI contexts.

#[cfg(not(windows))]
use arboard::Clipboard;
#[cfg(windows)]
use clipboard_win::{formats, Clipboard, Setter};
use sha2::{Digest, Sha256};
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use std::io::Read;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Stdio;
use std::{
    fs::{read_to_string, File},
    io::{self, Seek},
    path::{Path, PathBuf},
};

/// Copies the contents of a file into the system clipboard.
///
/// # Parameters
/// - `file_path`: The path to the file whose contents should be copied to the clipboard.
///
/// # Returns
/// - `Ok(())` if the file was successfully read and its contents placed into the clipboard.
/// - `Err(std::io::Error)` if:
///   - The file could not be read,
///   - The clipboard could not be opened,
///   - Or writing to the clipboard failed.
///
/// # Behavior
/// - Reads the entire file as a UTF-8 string.
/// - On Windows, uses `clipboard-win` and writes UTF-16 text.
/// - On Linux, uses the `arboard` crate and writes UTF-8 text.
///
/// # Panics
/// - This function does not panic under normal conditions.
/// - Internal panics may only occur if the `clipboard-win` crate encounters a critical system error (extremely rare).
///
/// # Notes
/// - On Windows the clipboard is accessed via `clipboard-win`.
/// - On Linux the clipboard is accessed via `arboard`.
/// - If the file is empty, the clipboard will be set to an empty string.
/// - Any previous clipboard contents will be overwritten.
/// - Retrying clipboard access helps avoid issues where another app (like a browser or editor) temporarily locks it.
///
/// # Limitations
/// - No support for non-text formats (e.g., images or rich text).
/// - No concurrent access protection — do not call this from multiple threads simultaneously.
///
/// # Example
/// ```rust
/// copy_to_clipboard("project_context.txt")?;
/// println!("Copied project_context.txt to clipboard.");
/// ```
#[allow(dead_code)] // Retained for path-only legacy callers; GUI result actions use artifact evidence.
#[cfg(windows)]
pub fn copy_to_clipboard(file_path: &str) -> io::Result<()> {
    let file_contents = read_to_string(file_path)?;
    copy_text_to_clipboard(&file_contents)
}

#[cfg(windows)]
pub(crate) fn copy_text_to_clipboard(text: &str) -> io::Result<()> {
    let _clip = Clipboard::new_attempts(10)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "Clipboard access failed"))?;

    let text = text.to_owned();
    formats::Unicode
        .write_clipboard(&text)
        .map_err(|_| io::Error::new(io::ErrorKind::Other, "Failed to set clipboard contents"))?;

    Ok(())
}

#[allow(dead_code)] // Retained for path-only legacy callers; GUI result actions use artifact evidence.
#[cfg(not(windows))]
pub fn copy_to_clipboard(file_path: &str) -> io::Result<()> {
    let file_contents = read_to_string(file_path)?;
    copy_text_to_clipboard(&file_contents)
}

#[cfg(not(windows))]
pub(crate) fn copy_text_to_clipboard(text: &str) -> io::Result<()> {
    let mut clipboard =
        Clipboard::new().map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;

    clipboard
        .set_text(text.to_owned())
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArtifactClipboardKind {
    Contents,
    AbsolutePath,
}

fn replaced_artifact() -> io::Error {
    io::Error::other("last successful output was replaced or its file identity changed")
}

fn changed_artifact_contents() -> io::Error {
    io::Error::other("last successful output contents changed since generation")
}

fn check_published_stamp(
    actual: crate::publication::Stamp,
    expected: &crate::publication::PublishedArtifact,
) -> io::Result<()> {
    if actual.identity != expected.identity || actual.links != 1 || actual.size != expected.size {
        return Err(replaced_artifact());
    }
    Ok(())
}

/// A no-follow handle to the recorded artifact plus the guarded parent chain.
/// The OS launchers still resolve a path after these checks, so that final
/// pathname-resolution race cannot be eliminated by a shell API.
struct VerifiedOutput<'a> {
    path: &'a Path,
    parent: &'a crate::publication::DirectoryChain,
    file: File,
    stamp: crate::publication::Stamp,
    evidence: &'a crate::publication::PublishedArtifact,
}

impl<'a> VerifiedOutput<'a> {
    fn open(
        path: &'a Path,
        evidence: Option<&'a crate::publication::PublishedArtifact>,
        parent: &'a crate::publication::DirectoryChain,
        cancel: &crate::context::Cancellation,
    ) -> io::Result<Self> {
        cancel.check()?;
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "last successful output path is not absolute",
            ));
        }
        parent.check()?;
        // Open the path itself without following links. A missing file remains
        // distinguishable so Open Folder can retain its parent fallback.
        let file = crate::publication::open_file(path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "last successful output file no longer exists",
                )
            } else {
                error
            }
        })?;
        let evidence = evidence.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "published output identity is unavailable",
            )
        })?;
        let stamp = crate::publication::inspect(&file)?;
        check_published_stamp(stamp, evidence)?;
        parent.check()?;
        Self::check_path_identity(path, parent, evidence, stamp)?;
        cancel.check()?;
        Ok(Self {
            path,
            parent,
            file,
            stamp,
            evidence,
        })
    }

    fn check_handle(&self) -> io::Result<()> {
        let current = crate::publication::inspect(&self.file)?;
        check_published_stamp(current, self.evidence)?;
        if current.identity != self.stamp.identity {
            return Err(replaced_artifact());
        }
        Ok(())
    }

    fn check_path_identity(
        path: &Path,
        parent: &crate::publication::DirectoryChain,
        evidence: &crate::publication::PublishedArtifact,
        held: crate::publication::Stamp,
    ) -> io::Result<()> {
        parent.check()?;
        let current = crate::publication::open_file(path)?;
        let current = crate::publication::inspect(&current)?;
        check_published_stamp(current, evidence)?;
        if current.identity != held.identity {
            return Err(replaced_artifact());
        }
        parent.check()
    }

    fn check_current_path(&self) -> io::Result<()> {
        Self::check_path_identity(self.path, self.parent, self.evidence, self.stamp)
    }

    fn verify_contents(&mut self, cancel: &crate::context::Cancellation) -> io::Result<()> {
        self.file.rewind()?;
        let digest = crate::publication::fingerprint_checked(&mut self.file, cancel, None)?;
        if digest != self.evidence.fingerprint {
            return Err(changed_artifact_contents());
        }
        self.check_handle()?;
        Self::check_path_identity(self.path, self.parent, self.evidence, self.stamp)?;
        self.file.rewind()
    }

    fn read_contents(&mut self, cancel: &crate::context::Cancellation) -> io::Result<String> {
        self.file.rewind()?;
        let mut hash = Sha256::new();
        let mut bytes = Vec::new();
        crate::publication::read_chunks(&mut self.file, cancel, None, |chunk| {
            hash.update(chunk);
            bytes.extend_from_slice(chunk);
        })?;
        let digest: crate::publication::Fingerprint = hash.finalize().into();
        if digest != self.evidence.fingerprint {
            return Err(changed_artifact_contents());
        }
        self.check_handle()?;
        Self::check_path_identity(self.path, self.parent, self.evidence, self.stamp)?;
        String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

/// Prepare exactly the text requested by one of the persistent result actions.
/// Contents are read in cancellable chunks; paths remain plain, unquoted native
/// absolute paths and do not require the artifact to still exist.
pub(crate) fn artifact_clipboard_payload(
    path: &Path,
    kind: ArtifactClipboardKind,
    evidence: Option<&crate::publication::PublishedArtifact>,
    cancel: &crate::context::Cancellation,
) -> io::Result<String> {
    cancel.check()?;
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "last successful output path is not absolute",
        ));
    }
    match kind {
        ArtifactClipboardKind::AbsolutePath => path.to_str().map(str::to_owned).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "output path cannot be represented as clipboard text",
            )
        }),
        ArtifactClipboardKind::Contents => {
            let parent_guard = output_parent_guard(path)?;
            VerifiedOutput::open(path, evidence, &parent_guard, cancel)?.read_contents(cancel)
        }
    }
}

pub(crate) fn copy_artifact_to_clipboard(
    path: &Path,
    kind: ArtifactClipboardKind,
    evidence: Option<&crate::publication::PublishedArtifact>,
    cancel: &crate::context::Cancellation,
) -> io::Result<()> {
    let payload = artifact_clipboard_payload(path, kind, evidence, cancel)?;
    cancel.check()?;
    copy_text_to_clipboard(&payload)
}

/// Validate and canonicalize a user-selected native editor executable.
/// Relative names are rejected rather than resolved through PATH or CWD.
pub(crate) fn validate_editor_executable(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "choose an absolute editor executable path",
        ));
    }
    let executable = path.canonicalize()?;
    let metadata = std::fs::metadata(&executable)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "editor path must identify a regular executable file",
        ));
    }
    #[cfg(windows)]
    if !executable
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows editor must be an .exe; scripts, batch files, and file associations are not launched",
        ));
    }
    let stem = executable
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if [
        "bash",
        "cmd",
        "cscript",
        "explorer",
        "mshta",
        "node",
        "perl",
        "powershell",
        "pwsh",
        "python",
        "python3",
        "py",
        "regsvr32",
        "ruby",
        "rundll32",
        "sh",
        "wscript",
    ]
    .contains(&stem.as_str())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows shell, script-host, and file-association executables are not trusted editors",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "editor file is not marked executable",
            ));
        }
    }
    Ok(executable)
}

/// Build a direct native executable invocation with exactly one source-path
/// argument. No shell, file association, PATH lookup, or CWD override is used.
pub(crate) fn trusted_editor_command(
    executable: &Path,
    source: &Path,
) -> io::Result<std::process::Command> {
    if !source.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source path must be absolute",
        ));
    }
    let executable = validate_editor_executable(executable)?;
    let mut command = std::process::Command::new(executable);
    command.arg(source);
    Ok(command)
}

pub(crate) fn launch_trusted_editor(executable: &Path, source: &Path) -> io::Result<()> {
    trusted_editor_command(executable, source).and_then(|mut command| command.spawn().map(|_| ()))
}

/// Open a validated folder with the platform's registered default file manager.
/// Native paths are passed directly; no shell command string is constructed.
#[cfg(windows)]
pub(crate) fn open_folder_with_default(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::PCWSTR,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };

    let operation: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        return Err(io::Error::other(format!(
            "Windows could not open the requested path (ShellExecute result {})",
            result.0 as isize
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn open_folder_with_default(path: &Path) -> io::Result<()> {
    reap_launcher(Path::new("xdg-open"), path)
}

#[cfg(target_os = "macos")]
pub(crate) fn open_folder_with_default(path: &Path) -> io::Result<()> {
    reap_launcher(Path::new("open"), path)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn open_folder_with_default(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "opening paths with the default application is unsupported on this platform",
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RevealOutcome {
    SelectedInExplorer,
    OpenedFolder {
        artifact_missing: bool,
        selection_error: Option<String>,
    },
}

fn output_parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "last successful output path has no containing folder",
            )
        })
}

fn output_parent_guard(path: &Path) -> io::Result<crate::publication::DirectoryChain> {
    crate::publication::DirectoryChain::capture(output_parent(path)?)
}

fn launch_output_file(path: &Path) -> io::Result<()> {
    launch_output_file_platform(path)
}

#[cfg(windows)]
fn launch_output_file_platform(path: &Path) -> io::Result<()> {
    std::process::Command::new("notepad")
        .arg(path)
        .stdout(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

#[cfg(target_os = "linux")]
fn launch_output_file_platform(path: &Path) -> io::Result<()> {
    reap_launcher(Path::new("xdg-open"), path)
}

#[cfg(target_os = "macos")]
fn launch_output_file_platform(path: &Path) -> io::Result<()> {
    reap_launcher(Path::new("open"), path)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn launch_output_file_platform(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "opening files with the default application is unsupported on this platform",
    ))
}

pub(crate) fn open_file_with_default(
    path: &Path,
    evidence: Option<&crate::publication::PublishedArtifact>,
    cancel: &crate::context::Cancellation,
) -> io::Result<()> {
    open_verified_output(path, evidence, cancel, launch_output_file)
}

pub(crate) fn open_published_artifact(
    artifact: &crate::publication::PublishedArtifact,
    cancel: &crate::context::Cancellation,
) -> io::Result<()> {
    open_verified_output(&artifact.path, Some(artifact), cancel, |path| {
        #[cfg(windows)]
        {
            launch_headless_editor(path, |mut command| command.spawn().map(|_| ()))
        }
        #[cfg(not(windows))]
        launch_output_file(path)
    })
}

#[cfg(windows)]
fn launch_headless_editor(
    path: &Path,
    launch: impl FnOnce(std::process::Command) -> io::Result<()>,
) -> io::Result<()> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    // Use the OS directory, not PATH, CWD, SystemRoot, or a file association.
    let mut wide = vec![0u16; 32_768];
    // SAFETY: the writable buffer holds exactly the supplied number of WCHARs.
    let len = unsafe { GetSystemDirectoryW(wide.as_mut_ptr(), wide.len() as u32) } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= wide.len() {
        return Err(io::Error::other(
            "Windows system directory exceeds the path buffer",
        ));
    }
    let system = std::path::PathBuf::from(std::ffi::OsString::from_wide(&wide[..len]));
    if !system.is_absolute() {
        return Err(io::Error::other(
            "Windows returned a nonabsolute system directory",
        ));
    }
    let mut command = std::process::Command::new(system.join("notepad.exe"));
    command.arg(path).stdout(std::process::Stdio::null());
    launch(command)
}

fn open_verified_output(
    path: &Path,
    evidence: Option<&crate::publication::PublishedArtifact>,
    cancel: &crate::context::Cancellation,
    launch: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "last successful output path is not absolute",
        ));
    }
    let parent = output_parent_guard(path)?;
    let mut verified = VerifiedOutput::open(path, evidence, &parent, cancel)?;
    verified.verify_contents(cancel)?;
    verified.check_current_path()?;
    cancel.check()?;
    // Keep the no-follow handle and guarded parent alive across the OS launch.
    // The launcher still resolves the path; that final OS-level race is unavoidable.
    launch(path)
}

#[cfg(all(test, windows))]
#[test]
fn headless_editor_does_not_search_untrusted_working_directory() -> io::Result<()> {
    let cwd = tempfile::tempdir()?;
    let impostor = cwd.path().join("notepad.exe");
    std::fs::write(&impostor, b"synthetic non-executable fixture")?;
    let artifact = cwd.path().join("synthetic output.txt");
    launch_headless_editor(&artifact, |mut command| {
        command.current_dir(cwd.path()).env("PATH", cwd.path());
        let editor = Path::new(command.get_program());
        assert!(editor.is_absolute());
        assert_eq!(editor.file_name().unwrap(), "notepad.exe");
        assert_ne!(
            editor.parent().unwrap().canonicalize()?,
            cwd.path().canonicalize()?
        );
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [artifact.as_os_str()]
        );
        Ok(()) // Inspect only; never spawn the editor or the synthetic file.
    })
}

#[cfg(windows)]
struct Pidl(*mut windows::Win32::UI::Shell::Common::ITEMIDLIST);

#[cfg(windows)]
impl Pidl {
    fn from_path(path: &Path) -> io::Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows::{core::PCWSTR, Win32::UI::Shell::ILCreateFromPathW};

        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "output path contains a NUL code unit",
            ));
        }
        wide.push(0);
        let pidl = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        if pidl.is_null() {
            return Err(io::Error::other(
                "Windows could not resolve the output path to a shell item",
            ));
        }
        Ok(Self(pidl))
    }

    fn as_ptr(&self) -> *const windows::Win32::UI::Shell::Common::ITEMIDLIST {
        self.0
    }
}

#[cfg(windows)]
impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows::Win32::UI::Shell::ILFree(Some(self.0));
            }
        }
    }
}

#[cfg(windows)]
fn invoke_explorer_selection(
    path: &Path,
    invoke: impl FnOnce(
        *const windows::Win32::UI::Shell::Common::ITEMIDLIST,
        &[*const windows::Win32::UI::Shell::Common::ITEMIDLIST],
        u32,
    ) -> io::Result<()>,
) -> io::Result<()> {
    use windows::Win32::UI::Shell::{ILClone, ILFindLastID, ILRemoveLastID};

    let absolute = Pidl::from_path(path)?;
    let child = unsafe { ILFindLastID(absolute.as_ptr()) };
    if child.is_null() {
        return Err(io::Error::other(
            "Windows could not resolve the output file's shell item",
        ));
    }
    let parent = Pidl(unsafe { ILClone(absolute.as_ptr()) });
    if parent.0.is_null() {
        return Err(io::Error::other(
            "Windows could not clone the output folder shell item",
        ));
    }
    if !unsafe { ILRemoveLastID(Some(parent.0)) }.as_bool() {
        return Err(io::Error::other(
            "Windows could not derive the output folder shell item",
        ));
    }
    let children = [child as *const _];
    invoke(parent.as_ptr(), &children, 0)
}

#[cfg(windows)]
struct ComApartment<F: FnOnce()> {
    uninitialize: Option<F>,
}

#[cfg(windows)]
impl<F: FnOnce()> ComApartment<F> {
    fn enter(
        initialize: impl FnOnce() -> windows::core::HRESULT,
        uninitialize: F,
    ) -> io::Result<Self> {
        let result = initialize();
        if result.0 < 0 {
            return Err(io::Error::other(format!(
                "COM apartment initialization failed (HRESULT {:#010x})",
                result.0 as u32
            )));
        }
        // Both S_OK and S_FALSE increment COM's per-thread initialization
        // count and therefore require exactly one matching CoUninitialize.
        Ok(Self {
            uninitialize: Some(uninitialize),
        })
    }
}

#[cfg(windows)]
impl<F: FnOnce()> Drop for ComApartment<F> {
    fn drop(&mut self) {
        if let Some(uninitialize) = self.uninitialize.take() {
            uninitialize();
        }
    }
}

#[cfg(windows)]
fn with_com_apartment<T>(
    initialize: impl FnOnce() -> windows::core::HRESULT,
    uninitialize: impl FnOnce(),
    call: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let _apartment = ComApartment::enter(initialize, uninitialize)?;
    call()
}

#[cfg(windows)]
fn select_in_explorer_with(
    path: &Path,
    initialize: impl FnOnce() -> windows::core::HRESULT,
    uninitialize: impl FnOnce(),
    invoke: impl FnOnce(
        *const windows::Win32::UI::Shell::Common::ITEMIDLIST,
        &[*const windows::Win32::UI::Shell::Common::ITEMIDLIST],
        u32,
    ) -> io::Result<()>,
) -> io::Result<()> {
    with_com_apartment(initialize, uninitialize, || {
        invoke_explorer_selection(path, invoke)
    })
}

#[cfg(windows)]
fn select_in_explorer(path: &Path) -> io::Result<()> {
    use windows::Win32::{
        System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
        UI::Shell::SHOpenFolderAndSelectItems,
    };

    // ResultActionJob calls this on its worker. PIDL creation, selection, and
    // apartment teardown all remain on this same STA thread.
    select_in_explorer_with(
        path,
        || unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) },
        || unsafe { CoUninitialize() },
        |parent, children, flags| unsafe {
            SHOpenFolderAndSelectItems(parent, Some(children), flags).map_err(|error| {
                io::Error::other(format!(
                    "Explorer selection failed (HRESULT {:#010x}): {error}",
                    error.code().0
                ))
            })
        },
    )
}

#[cfg(windows)]
fn reveal_present_with_fallback(
    path: &Path,
    select: impl FnOnce(&Path) -> io::Result<()>,
    open_parent: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<RevealOutcome> {
    match select(path) {
        Ok(()) => Ok(RevealOutcome::SelectedInExplorer),
        Err(selection_error) => {
            let parent = output_parent(path)?;
            open_parent(parent).map_err(|folder_error| {
                io::Error::other(format!(
                    "could not select output in Explorer: {selection_error}; could not open containing folder: {folder_error}"
                ))
            })?;
            Ok(RevealOutcome::OpenedFolder {
                artifact_missing: selection_error.kind() == io::ErrorKind::NotFound,
                selection_error: (selection_error.kind() != io::ErrorKind::NotFound)
                    .then(|| selection_error.to_string()),
            })
        }
    }
}

fn open_missing_output_parent(
    path: &Path,
    open_parent: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<RevealOutcome> {
    let parent = output_parent(path)?;
    open_parent(parent).map_err(|folder_error| {
        io::Error::new(
            folder_error.kind(),
            format!(
                "output file is missing and its containing folder could not be opened: {folder_error}"
            ),
        )
    })?;
    Ok(RevealOutcome::OpenedFolder {
        artifact_missing: true,
        selection_error: None,
    })
}

/// Reveal the last successful output. Windows selects it in Explorer and
/// falls back to its parent; other supported platforms open the parent folder.
pub(crate) fn reveal_artifact_with_default(
    path: &Path,
    evidence: Option<&crate::publication::PublishedArtifact>,
    cancel: &crate::context::Cancellation,
) -> io::Result<RevealOutcome> {
    reveal_artifact(path, evidence, cancel, true)
}

pub(crate) fn reveal_published_artifact(
    evidence: &crate::publication::PublishedArtifact,
    cancel: &crate::context::Cancellation,
) -> io::Result<RevealOutcome> {
    reveal_artifact(&evidence.path, Some(evidence), cancel, false)
}

fn reveal_artifact(
    path: &Path,
    evidence: Option<&crate::publication::PublishedArtifact>,
    cancel: &crate::context::Cancellation,
    allow_missing: bool,
) -> io::Result<RevealOutcome> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "last successful output path is not absolute",
        ));
    }
    let parent_guard = output_parent_guard(path)?;
    #[cfg(not(windows))]
    let parent = output_parent(path)?;
    let mut verified = match VerifiedOutput::open(path, evidence, &parent_guard, cancel) {
        Ok(verified) => verified,
        Err(error) if allow_missing && error.kind() == io::ErrorKind::NotFound => {
            cancel.check()?;
            parent_guard.check()?;
            return open_missing_output_parent(path, |folder| {
                parent_guard.check()?;
                open_folder_with_default(folder)
            });
        }
        Err(error) => return Err(error),
    };
    if let Err(error) = verified.verify_contents(cancel) {
        if allow_missing && error.kind() == io::ErrorKind::NotFound {
            cancel.check()?;
            parent_guard.check()?;
            return open_missing_output_parent(path, |folder| {
                parent_guard.check()?;
                open_folder_with_default(folder)
            });
        }
        return Err(error);
    }
    verified.check_current_path()?;
    cancel.check()?;

    #[cfg(windows)]
    {
        reveal_present_with_fallback(
            path,
            |path| {
                parent_guard.check()?;
                verified.check_current_path()?;
                select_in_explorer(path)
            },
            |folder| {
                parent_guard.check()?;
                if !allow_missing {
                    verified.check_current_path()?;
                    cancel.check()?;
                }
                open_folder_with_default(folder)
            },
        )
    }
    #[cfg(not(windows))]
    {
        parent_guard.check()?;
        open_folder_with_default(parent)?;
        Ok(RevealOutcome::OpenedFolder {
            artifact_missing: false,
            selection_error: None,
        })
    }
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
const LAUNCHER_DIAGNOSTIC_BYTES: usize = 2048;

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn drain_launcher_stderr(
    mut stderr: impl Read,
) -> io::Result<([u8; LAUNCHER_DIAGNOSTIC_BYTES], usize)> {
    let mut prefix = [0; LAUNCHER_DIAGNOSTIC_BYTES];
    let kept = io::copy(
        &mut stderr.by_ref().take(LAUNCHER_DIAGNOSTIC_BYTES as u64),
        &mut prefix.as_mut_slice(),
    )? as usize;
    // Keep reading after the prefix so a chatty launcher can finish writing
    // and exit. Discard the excess instead of storing it in memory.
    io::copy(&mut stderr, &mut io::sink())?;
    Ok((prefix, kept))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reap_launcher(program: &Path, path: &Path) -> io::Result<()> {
    let mut child = std::process::Command::new(program)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let capture = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("folder launcher stderr pipe is missing"))
        .and_then(drain_launcher_stderr);
    if capture.is_err() {
        // The pipe has been closed; don't leave a failed capture's child running.
        let _ = child.kill();
    }
    let status = child.wait();
    let (prefix, kept) = capture.map_err(|error| {
        let mut message = format!("could not read folder launcher stderr: {error}");
        if let Err(wait_error) = &status {
            message.push_str(&format!("; could not reap folder launcher: {wait_error}"));
        }
        io::Error::new(error.kind(), message)
    })?;
    let status = status.map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not reap folder launcher: {error}"),
        )
    })?;
    if status.success() {
        return Ok(());
    }
    let diagnostic: String = String::from_utf8_lossy(&prefix[..kept])
        .trim()
        .chars()
        .take(512)
        .collect();
    let status_text = status
        .code()
        .map_or_else(|| status.to_string(), |code| format!("exit code {code}"));
    Err(io::Error::other(if diagnostic.is_empty() {
        format!("folder launcher failed ({status_text})")
    } else {
        format!("folder launcher failed ({status_text}): {diagnostic}")
    }))
}

#[cfg(test)]
mod launcher_capture_tests {
    use super::{drain_launcher_stderr, LAUNCHER_DIAGNOSTIC_BYTES};
    use std::io::{self, Read};

    #[test]
    fn stderr_capture_keeps_exactly_the_prefix_and_drains_to_eof() -> io::Result<()> {
        let mut output = vec![b'P'; LAUNCHER_DIAGNOSTIC_BYTES];
        output.resize(LAUNCHER_DIAGNOSTIC_BYTES + 128 * 1024, b'X');
        let mut stream = io::Cursor::new(output);
        let (prefix, kept) = drain_launcher_stderr(&mut stream)?;
        assert_eq!(kept, LAUNCHER_DIAGNOSTIC_BYTES);
        assert_eq!(prefix, [b'P'; LAUNCHER_DIAGNOSTIC_BYTES]);
        assert_eq!(stream.position(), stream.get_ref().len() as u64);
        Ok(())
    }

    #[test]
    fn stderr_capture_reports_read_errors_after_the_prefix() {
        struct ReadFailure;
        impl Read for ReadFailure {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("synthetic read failure"))
            }
        }
        let stream = io::repeat(b'P')
            .take(LAUNCHER_DIAGNOSTIC_BYTES as u64)
            .chain(ReadFailure);
        let error = drain_launcher_stderr(stream).unwrap_err();
        assert_eq!(error.to_string(), "synthetic read failure");
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::reap_launcher;
    use crate::app_job::Job;
    use std::{
        fs, io,
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        sync::{mpsc, Arc},
        time::Duration,
    };

    fn executable_script(
        temp: &tempfile::TempDir,
        name: &str,
        script: &str,
    ) -> io::Result<PathBuf> {
        let path = temp.path().join(name);
        fs::write(&path, script)?;
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&path, permissions)?;
        Ok(path)
    }

    #[test]
    fn launcher_receives_a_native_folder_path_as_one_argument() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("project folder ; $literal");
        fs::create_dir(&folder)?;
        let launcher = executable_script(
            &temp,
            "synthetic-folder-launcher",
            "#!/bin/sh\n\
             [ -d \"$1\" ] || { echo 'wrong path argument' >&2; exit 8; }\n\
             exit 0\n",
        )?;

        assert!(reap_launcher(&launcher, &folder).is_ok());
        Ok(())
    }

    #[test]
    fn launcher_receives_a_native_output_file_as_one_argument() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let output = temp.path().join("synthetic output ; $literal.txt");
        fs::write(&output, "synthetic generated artifact")?;
        let launcher = executable_script(
            &temp,
            "synthetic-file-launcher",
            "#!/bin/sh\n\
             [ -f \"$1\" ] || { echo 'wrong file argument' >&2; exit 8; }\n\
             exit 0\n",
        )?;

        assert!(reap_launcher(&launcher, &output).is_ok());
        Ok(())
    }

    #[test]
    fn background_launcher_drains_noisy_stderr_discards_stdout_and_reports_failure(
    ) -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("project folder ; $literal");
        fs::create_dir(&folder)?;
        let launcher = executable_script(
            &temp,
            "synthetic-failing-launcher",
            "#!/bin/sh\n\
             [ -d \"$1\" ] || { echo 'wrong path argument' >&2; exit 8; }\n\
             echo 'synthetic launcher diagnostic' >&2\n\
             dd if=/dev/zero bs=65536 count=16 2>/dev/null || exit 9\n\
             dd if=/dev/zero bs=65536 count=16 1>&2 2>/dev/null || exit 10\n\
             echo 'outside the diagnostic prefix' >&2\n\
             exit 7\n",
        )?;

        let (send, wake) = mpsc::channel();
        let work = Job::start(
            Arc::new(move || {
                let _ = send.send(());
            }),
            move |cancel| {
                cancel.check()?;
                reap_launcher(&launcher, &folder)
            },
        )?;
        wake.recv_timeout(Duration::from_secs(5))
            .expect("folder launcher worker did not wake after reaping");
        let error = work
            .poll()
            .expect("folder launcher result missing")?
            .unwrap_err()
            .to_string();
        assert!(error.contains("exit code 7"), "{error}");
        assert!(error.contains("synthetic launcher diagnostic"), "{error}");
        assert!(!error.contains("wrong path argument"), "{error}");
        assert!(!error.contains("outside the diagnostic prefix"), "{error}");
        let (_, diagnostic) = error.split_once(": ").expect("launcher diagnostic missing");
        assert_eq!(diagnostic.chars().count(), 512);
        Ok(())
    }
}

#[cfg(test)]
mod artifact_result_tests {
    use super::*;
    use crate::{
        context::Cancellation,
        publication::{fingerprint, inspect, open_file, PublishedArtifact},
    };

    fn published_evidence(path: &Path) -> io::Result<PublishedArtifact> {
        let file = open_file(path)?;
        let stamp = inspect(&file)?;
        Ok(PublishedArtifact {
            path: path.to_owned(),
            identity: stamp.identity,
            size: stamp.size,
            fingerprint: fingerprint(&file)?,
        })
    }

    #[test]
    fn clipboard_payload_distinguishes_contents_from_plain_absolute_path() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let output = temp
            .path()
            .join("synthetic output folder")
            .join("context ; $literal.txt");
        std::fs::create_dir_all(output.parent().unwrap())?;
        let contents = "synthetic package contents\n";
        std::fs::write(&output, contents)?;

        let cancel = Cancellation::default();
        let evidence = published_evidence(&output)?;
        let copied_contents = artifact_clipboard_payload(
            &output,
            ArtifactClipboardKind::Contents,
            Some(&evidence),
            &cancel,
        )?;
        let copied_path = artifact_clipboard_payload(
            &output,
            ArtifactClipboardKind::AbsolutePath,
            Some(&evidence),
            &cancel,
        )?;
        assert_eq!(copied_contents, contents);
        assert_eq!(copied_path, output.to_str().unwrap());
        assert!(Path::new(&copied_path).is_absolute());
        assert!(!copied_path.starts_with('"') && !copied_path.ends_with('"'));
        assert_ne!(copied_contents, copied_path);

        std::fs::remove_file(&output)?;
        assert_eq!(
            artifact_clipboard_payload(
                &output,
                ArtifactClipboardKind::AbsolutePath,
                Some(&evidence),
                &cancel
            )?,
            output.to_str().unwrap()
        );
        assert_eq!(
            artifact_clipboard_payload(
                &output,
                ArtifactClipboardKind::Contents,
                Some(&evidence),
                &cancel
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::NotFound
        );
        Ok(())
    }

    #[test]
    fn clipboard_payload_rejects_relative_paths_and_cancelled_content_reads() -> io::Result<()> {
        let cancel = Cancellation::default();
        assert_eq!(
            artifact_clipboard_payload(
                Path::new("relative output.txt"),
                ArtifactClipboardKind::AbsolutePath,
                None,
                &cancel,
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidInput
        );

        let temp = tempfile::tempdir()?;
        let output = temp.path().join("synthetic.txt");
        std::fs::write(&output, "synthetic")?;
        let evidence = published_evidence(&output)?;
        cancel.cancel();
        assert_eq!(
            artifact_clipboard_payload(
                &output,
                ArtifactClipboardKind::Contents,
                Some(&evidence),
                &cancel
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::Interrupted
        );
        Ok(())
    }

    #[test]
    fn result_actions_reject_replacement_and_same_identity_content_edits() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let output = temp.path().join("synthetic output.txt");
        let moved = temp.path().join("previous published output.txt");
        let initial = "same-size original";
        let replacement = "same-size replaced";
        assert_eq!(initial.len(), replacement.len());
        std::fs::write(&output, initial)?;
        let evidence = published_evidence(&output)?;

        std::fs::rename(&output, &moved)?;
        std::fs::write(&output, replacement)?;
        let error = artifact_clipboard_payload(
            &output,
            ArtifactClipboardKind::Contents,
            Some(&evidence),
            &Cancellation::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("replaced"), "{error}");
        for error in [
            open_file_with_default(&output, Some(&evidence), &Cancellation::default()).unwrap_err(),
            reveal_artifact_with_default(&output, Some(&evidence), &Cancellation::default())
                .unwrap_err(),
        ] {
            assert!(error.to_string().contains("replaced"), "{error}");
        }

        std::fs::remove_file(&output)?;
        std::fs::write(&output, initial)?;
        let same_identity_evidence = published_evidence(&output)?;
        std::fs::write(&output, "same-size tampered")?;
        let changed = open_file(&output)?;
        assert_eq!(inspect(&changed)?.identity, same_identity_evidence.identity);
        assert_eq!(changed.metadata()?.len(), same_identity_evidence.size);
        let error = artifact_clipboard_payload(
            &output,
            ArtifactClipboardKind::Contents,
            Some(&same_identity_evidence),
            &Cancellation::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("contents changed"), "{error}");
        let error = open_file_with_default(
            &output,
            Some(&same_identity_evidence),
            &Cancellation::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("contents changed"), "{error}");
        Ok(())
    }

    #[test]
    fn published_output_hardlink_alias_is_rejected() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let output = temp.path().join("synthetic output.txt");
        let alias = temp.path().join("synthetic alias.txt");
        std::fs::write(&output, "synthetic committed contents")?;
        let evidence = published_evidence(&output)?;
        std::fs::hard_link(&output, &alias)?;
        let error = artifact_clipboard_payload(
            &output,
            ArtifactClipboardKind::Contents,
            Some(&evidence),
            &Cancellation::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("replaced"), "{error}");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn published_output_file_symlink_is_rejected_when_creation_is_permitted() -> io::Result<()> {
        use std::os::windows::fs::symlink_file;

        let temp = tempfile::tempdir()?;
        let output = temp.path().join("synthetic output.txt");
        let replacement = temp.path().join("replacement.txt");
        std::fs::write(&output, "synthetic committed contents")?;
        std::fs::write(&replacement, "synthetic replacement")?;
        let evidence = published_evidence(&output)?;
        std::fs::remove_file(&output)?;
        match symlink_file(&replacement, &output) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
                ) =>
            {
                return Ok(())
            }
            Err(error) => return Err(error),
        }

        let error = artifact_clipboard_payload(
            &output,
            ArtifactClipboardKind::Contents,
            Some(&evidence),
            &Cancellation::default(),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn published_output_symlink_is_rejected() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir()?;
        let output = temp.path().join("synthetic output.txt");
        let replacement = temp.path().join("replacement.txt");
        std::fs::write(&output, "synthetic committed contents")?;
        std::fs::write(&replacement, "synthetic replacement")?;
        let evidence = published_evidence(&output)?;
        std::fs::remove_file(&output)?;
        symlink(&replacement, &output)?;

        let error = artifact_clipboard_payload(
            &output,
            ArtifactClipboardKind::Contents,
            Some(&evidence),
            &Cancellation::default(),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        Ok(())
    }

    #[test]
    fn missing_output_uses_parent_folder_fallback_without_regeneration() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let output = temp.path().join("missing ; , output.txt");
        let outcome = open_missing_output_parent(&output, |parent| {
            assert_eq!(parent, temp.path());
            Ok(())
        })?;
        assert_eq!(
            outcome,
            RevealOutcome::OpenedFolder {
                artifact_missing: true,
                selection_error: None,
            }
        );
        assert!(!output.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn com_apartment_balances_s_ok_and_s_false_and_does_not_uninitialize_failures() {
        use std::{
            cell::{Cell, RefCell},
            thread::ThreadId,
        };
        use windows::core::HRESULT;

        for initialize_result in [HRESULT(0), HRESULT(1)] {
            let events = RefCell::new(Vec::new());
            let threads = RefCell::new(Vec::<ThreadId>::new());
            let expected_thread = std::thread::current().id();
            with_com_apartment(
                || {
                    events.borrow_mut().push("initialize");
                    threads.borrow_mut().push(std::thread::current().id());
                    initialize_result
                },
                || {
                    events.borrow_mut().push("uninitialize");
                    threads.borrow_mut().push(std::thread::current().id());
                },
                || {
                    events.borrow_mut().push("selection");
                    threads.borrow_mut().push(std::thread::current().id());
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(
                *events.borrow(),
                ["initialize", "selection", "uninitialize"]
            );
            assert!(threads
                .borrow()
                .iter()
                .all(|thread| thread == &expected_thread));
        }

        let uninitialize_count = Cell::new(0);
        let selection_called = Cell::new(false);
        let error = with_com_apartment(
            || HRESULT(0x8001_0106_u32 as i32),
            || uninitialize_count.set(uninitialize_count.get() + 1),
            || {
                selection_called.set(true);
                Ok(())
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("80010106"), "{error}");
        assert_eq!(uninitialize_count.get(), 0);
        assert!(!selection_called.get());
    }

    #[cfg(windows)]
    #[test]
    fn shell_pidls_preserve_spaces_and_commas_and_api_failure_falls_back() -> io::Result<()> {
        use std::cell::Cell;
        use windows::core::HRESULT;

        let temp = tempfile::tempdir()?;
        let output = temp
            .path()
            .join("synthetic folder, & literal")
            .join("context, file.txt");
        std::fs::create_dir_all(output.parent().unwrap())?;
        std::fs::write(&output, "synthetic output")?;

        let mut api_called = false;
        let uninitialize_count = Cell::new(0);
        let expected_thread = std::thread::current().id();
        let outcome = reveal_present_with_fallback(
            &output,
            |path| {
                assert_eq!(path, output);
                select_in_explorer_with(
                    path,
                    || HRESULT(1),
                    || uninitialize_count.set(uninitialize_count.get() + 1),
                    |folder, children, flags| {
                        api_called = true;
                        assert_eq!(std::thread::current().id(), expected_thread);
                        assert!(!folder.is_null());
                        assert_eq!(children.len(), 1);
                        assert!(!children[0].is_null());
                        assert_eq!(flags, 0);
                        Err(io::Error::other(
                            "synthetic SHOpenFolderAndSelectItems HRESULT",
                        ))
                    },
                )
            },
            |parent| {
                assert_eq!(parent, output.parent().unwrap());
                assert_eq!(uninitialize_count.get(), 1);
                Ok(())
            },
        )?;
        assert_eq!(
            outcome,
            RevealOutcome::OpenedFolder {
                artifact_missing: false,
                selection_error: Some("synthetic SHOpenFolderAndSelectItems HRESULT".into()),
            }
        );
        assert!(api_called);

        let selected = reveal_present_with_fallback(
            &output,
            |path| {
                select_in_explorer_with(
                    path,
                    || HRESULT(0),
                    || uninitialize_count.set(uninitialize_count.get() + 1),
                    |folder, children, _flags| {
                        assert!(!folder.is_null());
                        assert_eq!(children.len(), 1);
                        assert!(!children[0].is_null());
                        Ok(())
                    },
                )
            },
            |_| panic!("folder fallback must not run after successful selection"),
        )?;
        assert_eq!(selected, RevealOutcome::SelectedInExplorer);
        assert_eq!(uninitialize_count.get(), 2);
        Ok(())
    }
}

/// Retrieves the current position of the mouse cursor on the screen.
///
/// # Returns
/// - `Some((x, y))`: A tuple of screen coordinates (in pixels) if successful:
///   - `x`: Horizontal screen position.
///   - `y`: Vertical screen position.
/// - `None`: If the position cannot be retrieved.
///
/// # Behavior
/// - Uses the Win32 API function `GetCursorPos` via the `windows` crate to get the global screen coordinates.
/// - Converts the result from `i32` to `f32` for compatibility with UI libraries like `egui`.
/// - The coordinates are absolute (relative to the screen), not relative to any window or control.
///
/// # Platform Support
/// - **Windows**: Uses the Win32 `GetCursorPos` API.
/// - **Linux**: Currently returns `None`.
///
/// # Panics
/// - This function does **not** panic.
/// - A failure to retrieve the cursor position results in `None`.
///
/// # Use Cases
/// - Used to position GUI windows (e.g., opening a UI near the cursor).
/// - Useful for tooltip systems, context menus, or floating windows.
///
/// # Example
/// ```rust
/// if let Some((x, y)) = get_cursor_position() {
///     println!("Cursor is at: ({x}, {y})");
/// } else {
///     eprintln!("⚠️ Could not retrieve cursor position.");
/// }
/// ```
///
/// # Notes
/// - Returns coordinates in physical screen pixels — no DPI scaling is applied.
/// - In multi-monitor setups, coordinates reflect the full desktop space and may be negative if the primary screen is not at (0,0).
#[cfg(windows)]
pub fn get_cursor_position() -> Option<(f32, f32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut point).is_ok() {
            return Some((point.x as f32, point.y as f32));
        }
    }
    None
}

#[cfg(not(windows))]
pub fn get_cursor_position() -> Option<(f32, f32)> {
    None
}

#[cfg(test)]
mod editor_tests {
    use super::{trusted_editor_command, validate_editor_executable};
    use std::{fs, io, path::Path};

    fn selected_editor(temp: &tempfile::TempDir, name: &str) -> io::Result<std::path::PathBuf> {
        let path = temp.path().join(name);
        fs::write(&path, b"synthetic editor placeholder")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&path)?.permissions();
            permissions.set_mode(0o700);
            fs::set_permissions(&path, permissions)?;
        }
        Ok(path)
    }

    #[test]
    fn trusted_editor_command_uses_one_absolute_source_argument_without_cwd_override(
    ) -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        #[cfg(windows)]
        let executable = selected_editor(&temp, "trusted-editor.EXE")?;
        #[cfg(not(windows))]
        let executable = selected_editor(&temp, "trusted editor")?;
        let source = temp.path().join("source folder/file ; $literal.rs");
        fs::create_dir(source.parent().unwrap())?;
        fs::write(&source, "synthetic source")?;

        let expected_executable = validate_editor_executable(&executable)?;
        let command = trusted_editor_command(&executable, &source)?;
        assert_eq!(command.get_program(), expected_executable.as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![source.as_os_str()]
        );
        assert!(command.get_current_dir().is_none());
        assert!(trusted_editor_command(&executable, Path::new("relative.rs")).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_editor_validation_rejects_script_and_association_extensions() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        for extension in ["bat", "cmd", "ps1", "com", "txt", "html"] {
            let path = selected_editor(&temp, &format!("untrusted.{extension}"))?;
            assert!(validate_editor_executable(&path).is_err(), "{extension}");
        }
        for host in ["cmd", "powershell", "python", "wscript", "explorer"] {
            let path = selected_editor(&temp, &format!("{host}.exe"))?;
            assert!(validate_editor_executable(&path).is_err(), "{host}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn editor_validation_rejects_non_executable_files() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("not-executable");
        fs::write(&path, "synthetic")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        assert!(validate_editor_executable(&path).is_err());
        assert!(validate_editor_executable(Path::new("relative-editor")).is_err());
        Ok(())
    }
}
