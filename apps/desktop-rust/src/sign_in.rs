//! Validate web destinations and hand them to the system browser.
use std::{io, net::IpAddr};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use tauri::{Manager, Url};
use serde_json::{json, Value};

pub(crate) fn browser_destination_field(url: &Url) -> &'static str {
    if url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }) {
        "localDestination"
    } else {
        "webDestination"
    }
}

pub(crate) async fn browser_link_opens_in_system(client: &reqwest::Client, host: &Url, target: &Url) -> Result<bool, String> {
    let reply = client
        .post(host.join("api/settings.describe").map_err(|error| error.to_string())?)
        .json(&json!({
            "type": "client-request", "rpcId": "desktop-browser-settings", "method": "settings.describe", "payload": {},
        }))
        .send().await.and_then(reqwest::Response::error_for_status)
        .map_err(|_| "Could not read Browser settings from the Host")?
        .json::<Value>().await.map_err(|_| "The Host returned invalid Browser settings")?;
    if reply["rpcId"] != "desktop-browser-settings" || reply["result"]["ok"] != true {
        return Err("The Host did not return Browser settings".into());
    }
    let value = reply.pointer("/result/value/namespaces").and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|row| row["ns"] == "browser-electron"))
        .and_then(|row| row.get("value"))
        .and_then(|settings| settings.get(browser_destination_field(target)));
    match value.and_then(Value::as_str) {
        Some("hydra") => Ok(false),
        Some("system") => Ok(true),
        _ => Err("The Browser link destination is unavailable".into()),
    }
}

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
    fn chooses_the_saved_destination_for_each_link_class() {
        for url in ["http://localhost:8080", "http://127.1.2.3", "http://[::1]"] {
            assert_eq!(browser_destination_field(&Url::parse(url).unwrap()), "localDestination");
        }
        for url in ["https://example.test", "https://localhost.example.test", "http://192.168.0.1"] {
            assert_eq!(browser_destination_field(&Url::parse(url).unwrap()), "webDestination");
        }
    }

    #[test]
    fn reads_the_selected_link_class_from_the_live_host() {
        use std::{io::{Read, Write}, net::TcpListener, thread};
        for (target, setting, expected) in [
            ("https://example.test", "webDestination", Ok(true)),
            ("http://127.1.2.3", "localDestination", Ok(true)),
            ("https://example.test", "localDestination", Ok(false)),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let host = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let server = thread::spawn(move || {
                let (mut connection, _) = listener.accept().unwrap();
                connection.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = [0; 4096];
                let count = connection.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..count]).starts_with("POST /api/settings.describe "));
                let mut settings = json!({"webDestination":"hydra","localDestination":"hydra"});
                settings[setting] = json!("system");
                let body = json!({"rpcId":"desktop-browser-settings","result":{"ok":true,
                    "value":{"namespaces":[{"ns":"browser-electron","value":settings}]}}}).to_string();
                write!(connection, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            assert_eq!(runtime.block_on(browser_link_opens_in_system(&client, &host, &Url::parse(target).unwrap())), expected);
            server.join().unwrap();
        }
    }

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
