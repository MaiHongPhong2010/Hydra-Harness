use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
pub(crate) use crate::native_volume::resolve_volume_root;

#[cfg(windows)]
pub(crate) fn confirm_window_close(window: &tao::window::Window) -> bool {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO, MessageBoxW,
    };
    use windows::core::w;
    unsafe {
        MessageBoxW(
            Some(HWND(window.hwnd() as _)),
            w!("Close this Hydra window? Check any unsaved editor drafts before closing."),
            w!("Close Hydra window?"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) == IDYES
    }
}

#[cfg(not(windows))]
pub(crate) fn confirm_window_close(window: &tao::window::Window) -> bool {
    rfd::MessageDialog::new()
        .set_title("Close Hydra window?")
        .set_parent(window)
        .set_description("Check any unsaved editor drafts before closing.")
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

#[cfg(windows)]
pub(crate) fn open_system_settings(startup: bool) -> io::Result<()> {
    use windows::core::w;
    let target = if startup {
        w!("ms-settings:startupapps")
    } else {
        w!("ms-settings:notifications")
    };
    windows_open(target)
}

#[cfg(windows)]
fn windows_open(target: windows::core::PCWSTR) -> io::Result<()> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let status = result.0 as isize;
    if status > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Windows could not open the target (ShellExecute {status})"
        )))
    }
}

#[cfg(not(windows))]
pub(crate) fn open_system_settings(_: bool) -> io::Result<()> {
    Err(io::Error::other(
        "System settings are unavailable on this platform",
    ))
}

#[cfg(windows)]
pub(crate) fn confirm_browser_cdp(window: &tao::window::Window) -> bool {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW,
    };
    use windows::core::w;

    unsafe {
        MessageBoxW(
            Some(HWND(window.hwnd() as _)),
            w!(
                "Full Chrome DevTools Protocol access can inspect and control sensitive browser internals. Each command requires separate approval."
            ),
            w!("Enable full CDP access?"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
        ) == IDYES
    }
}

#[cfg(not(windows))]
pub(crate) fn confirm_browser_cdp(_: &tao::window::Window) -> bool {
    false
}

pub(crate) fn open_path(path: &Path, text: bool) -> io::Result<()> {
    if !path.is_absolute() || !path.exists() {
        return Err(io::Error::other(
            "Native file targets must be existing absolute paths",
        ));
    }
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        if text {
            return launch("notepad.exe", path.as_os_str());
        }
        let target = HSTRING::from(path.as_os_str());
        windows_open(PCWSTR(target.as_ptr()))
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        launch(open_command(), path.as_os_str())
    }
}

#[cfg(windows)]
pub(crate) fn reveal_file(path: &Path) -> io::Result<()> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    use windows::core::{HSTRING, PCWSTR};

    if !path.is_absolute() || !path.is_file() {
        return Err(io::Error::other("Downloaded file is unavailable"));
    }
    let name = HSTRING::from(path.as_os_str());
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(io::Error::other)?;
        let item = ILCreateFromPathW(PCWSTR(name.as_ptr()));
        let result = if item.is_null() {
            Err(io::Error::other("Windows could not locate the downloaded file"))
        } else {
            let selected = SHOpenFolderAndSelectItems(item, None, 0).map_err(io::Error::other);
            ILFree(Some(item));
            selected
        };
        CoUninitialize();
        result
    }
}

pub(crate) fn open_url(value: &str) -> io::Result<()> {
    let url = external_http_url(value)?;
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        let target = HSTRING::from(url.as_str());
        windows_open(PCWSTR(target.as_ptr()))
    }
    #[cfg(not(windows))]
    launch(open_command(), url.as_str().as_ref())
}

fn external_http_url(value: &str) -> io::Result<url::Url> {
    if value.len() > 2048 {
        return Err(io::Error::other("External URL is invalid"));
    }
    let mut url = url::Url::parse(value).map_err(io::Error::other)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(io::Error::other(
            "Only HTTP(S) URLs can open in the system browser",
        ));
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::external_http_url;

    #[test]
    fn system_browser_receives_the_complete_oauth_query() {
        let url = external_http_url("https://user:pass@example.test/authorize?a=1&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcallback&state=x%26y").unwrap();
        assert_eq!(
            url.as_str(),
            "https://example.test/authorize?a=1&redirect_uri=http%3A%2F%2F127.0.0.1%2Fcallback&state=x%26y"
        );
        assert!(external_http_url("file://example.test/authorize").is_err());
    }
}

#[cfg(not(windows))]
fn open_command() -> &'static str {
    if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    }
}

fn launch(program: &str, target: &std::ffi::OsStr) -> io::Result<()> {
    let mut command = Command::new(program);
    command
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
