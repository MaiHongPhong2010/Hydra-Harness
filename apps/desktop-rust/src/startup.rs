//! Read the app's login item and open the OS-owned startup settings.

use serde::Serialize;

#[derive(Serialize)]
pub struct Status {
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
}

pub fn status() -> Status {
    #[cfg(any(windows, target_os = "macos"))]
    let enabled = is_enabled();
    #[cfg(not(any(windows, target_os = "macos")))]
    let enabled = None;
    Status {
        available: cfg!(any(windows, target_os = "macos")),
        enabled,
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub fn open_settings() -> std::io::Result<()> {
    #[cfg(windows)]
    let address = "ms-settings:startupapps";
    #[cfg(target_os = "macos")]
    let address = "x-apple.systempreferences:com.apple.LoginItems-Settings.extension";
    let url = tauri::Url::parse(address).expect("fixed OS settings URL");
    crate::sign_in::open_system_url(&url)
}

#[cfg(windows)]
fn is_enabled() -> Option<bool> {
    use std::{ffi::OsString, io::ErrorKind};
    use winreg::{
        enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE},
        RegKey,
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const HYDRA: &str = "org.hydraharness.desktop";
    let registered = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(RUN, KEY_QUERY_VALUE)
        .and_then(|key| key.get_value::<OsString, _>(HYDRA));
    match registered {
        Ok(command) => {
            let executable = std::env::current_exe().ok()?;
            Some(matches_windows_startup_command(
                executable.as_os_str(),
                &command,
            ))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

#[cfg(windows)]
fn matches_windows_startup_command(
    executable: &std::ffi::OsStr,
    command: &std::ffi::OsStr,
) -> bool {
    // The legacy Windows status compares the registered executable with no arguments.
    let mut quoted = std::ffi::OsString::from("\"");
    quoted.push(executable);
    quoted.push("\"");
    let requires_quotes = executable
        .as_encoded_bytes()
        .iter()
        .any(|byte| matches!(byte, b' ' | b'\t'));
    command == quoted || (!requires_quotes && command == executable)
}

#[cfg(target_os = "macos")]
fn is_enabled() -> Option<bool> {
    use objc2::{msg_send, rc::Retained, runtime::AnyClass};
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    // Service Management has no main-app status on macOS before Ventura.
    let class = AnyClass::get(c"SMAppService")?;
    // An executable outside an app bundle may have no main app service.
    let service: Option<Retained<SMAppService>> = unsafe { msg_send![class, mainAppService] };
    match unsafe { service?.status() } {
        SMAppServiceStatus::Enabled => Some(true),
        SMAppServiceStatus::NotRegistered | SMAppServiceStatus::RequiresApproval => Some(false),
        _ => None,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::matches_windows_startup_command;
    use std::ffi::OsStr;

    #[test]
    fn matches_only_the_current_installation() {
        let executable = OsStr::new(r"C:\Program Files\Hydra\hydra-desktop-rust.exe");
        for (registered, matches) in [
            (r#""C:\Program Files\Hydra\hydra-desktop-rust.exe""#, true),
            (
                r#""C:\Program Files\Hydra\hydra-desktop-rust.exe" --smoke"#,
                false,
            ),
            (r#""C:\Program Files\Hydra\electron.exe""#, false),
            (r"C:\Program Files\Hydra\hydra-desktop-rust.exe", false),
        ] {
            assert_eq!(
                matches_windows_startup_command(executable, OsStr::new(registered)),
                matches
            );
        }
        let simple = OsStr::new(r"C:\Hydra\hydra-desktop-rust.exe");
        assert!(matches_windows_startup_command(simple, simple));
    }
}
