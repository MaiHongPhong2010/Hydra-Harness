//! Validate web destinations and hand them to the system browser.
use std::{io, net::IpAddr};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use tauri::{Manager, Url};

pub(crate) fn external_destination_allowed(url: &Url, host: &Url) -> bool {
    let Some(domain) = url.host_str() else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let domain = domain.trim_end_matches('.');
    let is_local = domain.eq_ignore_ascii_case("localhost")
        || domain.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| {
            ip.is_loopback() || ip.is_unspecified()
                || matches!(ip, IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback() || ip.is_unspecified()))
        });
    url.origin() != host.origin()
        && !(is_local && url.port_or_known_default() == host.port_or_known_default())
}

pub(crate) fn external_link(input: &str, host: &Url) -> Result<Url, &'static str> {
    if input.len() > 4_096 {
        return Err("The link is too long");
    }
    Url::parse(input)
        .ok()
        .filter(|url| external_destination_allowed(url, host))
        .ok_or("The link must be an external HTTP or HTTPS address")
}

#[tauri::command]
pub async fn open_system_link(window: tauri::WebviewWindow, url: String) -> Result<(), String> {
    use crate::session_windows::{host_url, trusted};

    let host = host_url(window.app_handle());
    if !trusted(&window, host) {
        return Err("Invalid system browser request".into());
    }
    launch_system_browser(external_link(&url, host)?).await
}

pub(crate) async fn launch_system_browser(url: Url) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open_system_url(&url))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("Could not open the system browser: {error}"))
}

pub(crate) fn is_supported_authorization(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let expected_callback = match (url.host_str(), url.path()) {
        (Some("auth.openai.com"), "/oauth/authorize") => "http://localhost:1455/auth/callback",
        (Some("accounts.google.com"), "/o/oauth2/v2/auth") => {
            "http://localhost:51121/oauth-callback"
        }
        (Some("claude.ai"), "/oauth/authorize") => "http://localhost:53692/callback",
        (Some("auth.openai.com"), "/codex/device") => return url.query().is_none(),
        _ => return false,
    };
    let mut params = url.query_pairs();
    let Some((_, callback)) = params.find(|(name, _)| name == "redirect_uri") else {
        return false;
    };
    callback == expected_callback && !params.any(|(name, _)| name == "redirect_uri")
}

pub fn maybe_open(url: Url) {
    if !is_supported_authorization(&url) {
        return;
    }
    // Avoid blocking WebView's event thread. Never log the OAuth URL.
    std::thread::spawn(move || {
        if let Err(error) = open_system_url(&url) {
            eprintln!("hydra desktop: unable to open the system browser ({error})");
        }
    });
}

#[cfg(not(windows))]
pub(crate) fn open_system_url(url: &Url) -> io::Result<()> {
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
    let status = Command::new(program)
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "system URL opener exited with {status}"
        )))
    }
}

#[cfg(windows)]
pub(crate) fn open_system_url(url: &Url) -> io::Result<()> {
    open_system_target(std::ffi::OsStr::new(url.as_str()))
}

#[cfg(windows)]
pub(crate) fn with_windows_shell<T>(operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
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

#[cfg(windows)]
pub(crate) fn open_system_target(target: &std::ffi::OsStr) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;
    const CALLBACK: &str = "http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback";

    #[test]
    fn only_routes_external_absolute_http_links() {
        let host = Url::parse("http://127.0.0.1:34123/").unwrap();
        assert!(external_link("https://gemini.google.com/app", &host).is_ok());
        assert!(external_link("http://127.0.0.1:9090/readme", &host).is_ok());
        for link in [
            "https://user@example.test",
            "about:blank",
            "/relative",
            "http://127.0.0.1:34123/api/session.create",
            "http://localhost.:34123/",
            "http://[::ffff:127.0.0.1]:34123/",
            "http://0.0.0.0:34123/",
            "file:///tmp/test",
            "view-source:https://example.test/",
        ] {
            assert!(external_link(link, &host).is_err(), "{link}");
        }
        let long_link = format!("https://example.test/{}", "a".repeat(4096));
        assert!(external_link(&long_link, &host).is_err());
    }

    #[test]
    fn accepts_the_pinned_device_google_and_anthropic_endpoints() {
        for (url, allowed) in [
            ("https://auth.openai.com/codex/device", true),
            ("https://auth.openai.com/codex/device?next=https://example.test", false),
            ("https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=http://localhost:51121/oauth-callback", true),
            ("https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=http://example.test:51121/oauth-callback", false),
            ("https://claude.ai/oauth/authorize?redirect_uri=http://localhost:53692/callback", true),
            ("https://claude.ai/oauth/authorize?redirect_uri=http://localhost:1455/auth/callback", false),
        ] {
            assert_eq!(is_supported_authorization(&Url::parse(url).unwrap()), allowed);
        }
    }

    #[test]
    fn only_routes_codex_auth_with_its_own_loopback_callback() {
        let good = format!(
            "https://auth.openai.com/oauth/authorize?response_type=code&redirect_uri={CALLBACK}"
        );
        assert!(is_supported_authorization(&Url::parse(&good).unwrap()));
        for bad in [
            good.replace("https:", "http:"),
            good.replace("openai.com/", "openai.com.evil.test/"),
            good.replace("auth.openai.com/", "auth.openai.com:444/"),
            good.replace("auth.openai.com/", "a@auth.openai.com/"),
            good.replace("/oauth/authorize", "/oauth/token"),
            good.replace("localhost", "unrelated.test"),
            format!("{good}&redirect_uri={CALLBACK}"),
            format!("{good}#fragment"),
            "https://auth.openai.com/oauth/authorize".to_owned(),
        ] {
            assert!(
                !is_supported_authorization(&Url::parse(&bad).unwrap()),
                "{bad}"
            );
        }
    }
}
