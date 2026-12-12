//! Hand an authorized destination to the operating system's registered opener.

use std::{io, path::Path, process::Command};

fn scrub_environment(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"]
            .iter()
            .any(|word| name.contains(word))
        {
            command.env_remove(key);
        }
    }
}

/// Whether a local desktop can accept a text-document open request.
pub fn can_open_text_file() -> bool {
    cfg!(any(windows, target_os = "macos"))
        || cfg!(target_os = "linux")
            && [
                "DISPLAY",
                "WAYLAND_DISPLAY",
                "WSL_DISTRO_NAME",
                "WSL_INTEROP",
            ]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// Open an authorized text document, using Notepad for an unassociated Windows file.
#[cfg(windows)]
pub fn open_text_file(path: &Path) -> io::Result<()> {
    use std::{
        mem::size_of,
        os::windows::ffi::{OsStrExt, OsStringExt},
        process::Stdio,
        ptr::null,
    };
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NO_ASSOCIATION},
        System::SystemInformation::GetWindowsDirectoryW,
        UI::{
            Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    let filename: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let associated = with_windows_shell(|| {
        let mut request: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        request.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        request.fMask = SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
        request.lpFile = filename.as_ptr();
        request.lpVerb = null();
        request.nShow = SW_SHOWNORMAL;
        if unsafe { ShellExecuteExW(&mut request) } != 0 {
            Ok(true)
        } else {
            let error = unsafe { GetLastError() };
            if error == ERROR_NO_ASSOCIATION {
                Ok(false)
            } else {
                Err(io::Error::from_raw_os_error(error as i32))
            }
        }
    })?;
    if associated {
        return Ok(());
    }
    let mut directory = vec![0u16; 32768];
    let size =
        unsafe { GetWindowsDirectoryW(directory.as_mut_ptr(), directory.len() as u32) } as usize;
    if size == 0 || size >= directory.len() {
        return Err(io::Error::last_os_error());
    }
    let editor = std::path::PathBuf::from(std::ffi::OsString::from_wide(&directory[..size]))
        .join("System32/notepad.exe");
    let mut command = Command::new(editor);
    scrub_environment(&mut command);
    command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

/// Open an authorized text document through the platform's desktop service.
#[cfg(not(windows))]
pub fn open_text_file(path: &Path) -> io::Result<()> {
    use std::process::Stdio;
    let mut command = if cfg!(target_os = "macos") {
        let mut open = Command::new("/usr/bin/open");
        open.arg("-t").arg(path);
        open
    } else if cfg!(target_os = "linux") {
        if ["WSL_DISTRO_NAME", "WSL_INTEROP"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
        {
            let output = Command::new("wslpath")
                .arg("-w")
                .arg(path)
                .stdin(Stdio::null())
                .output()?;
            let translated = std::str::from_utf8(&output.stdout)
                .map_err(|_| io::Error::other("invalid WSL path translation"))?
                .trim_end_matches(['\r', '\n']);
            if !output.status.success() || translated.is_empty() {
                return Err(io::Error::other(
                    "could not translate the WSL settings path",
                ));
            }
            let mut open = Command::new("powershell.exe");
            open.args(["-NoProfile", "-NonInteractive", "-Command"])
                .arg(format!(
                    "Invoke-Item -LiteralPath '{}'",
                    translated.replace('\'', "''")
                ));
            open
        } else {
            let mut open = Command::new("xdg-open");
            open.arg(path);
            open
        }
    } else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "text document opening is unavailable on this platform",
        ));
    };
    scrub_environment(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "text document opener exited with {status}"
        )))
    }
}

/// Open a URL already validated by the caller.
#[cfg(not(windows))]
pub fn open_url(url: &str) -> io::Result<()> {
    use std::process::Stdio;

    let program = if cfg!(target_os = "linux") {
        "xdg-open"
    } else if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "system URL opening is unavailable on this platform",
        ));
    };
    let mut command = Command::new(program);
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    scrub_environment(&mut command);
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "system URL opener exited with {status}"
        )))
    }
}

/// Open a URL already validated by the caller.
#[cfg(windows)]
pub fn open_url(url: &str) -> io::Result<()> {
    open_system_target(std::ffi::OsStr::new(url))
}

/// Run a Windows shell operation in a single-threaded COM apartment.
#[cfg(windows)]
pub fn with_windows_shell<T>(operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    use std::ptr::null;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    let status = unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!(
            "Windows shell could not initialize COM ({status:#x})"
        )));
    }
    let result = operation();
    unsafe { CoUninitialize() };
    result
}

/// Open an already authorized file or URL through its Windows association.
#[cfg(windows)]
pub fn open_system_target(target: &std::ffi::OsStr) -> io::Result<()> {
    use std::{
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let address: Vec<u16> = target.encode_wide().chain([0]).collect();
    with_windows_shell(|| {
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                null(),
                address.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if result > 32 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "Windows shell opener failed with code {result}"
            )))
        }
    })
}
