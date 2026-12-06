//! # Utilities Module
//!
//! This module provides supporting functionality used throughout the application,
//! primarily for system-level tasks such as clipboard interaction and cursor positioning.
//!
//! # Contents
//! - [`copy_to_clipboard`]: Copies the contents of a file to the system clipboard.
//! - [`open_folder_with_default`]: Opens a validated folder with its native file manager.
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
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use std::io::Read;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Stdio;
use std::{
    fs::read_to_string,
    io,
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
