//! Native session pop-outs get the same loopback restrictions as the main WebView.
use std::sync::atomic::{AtomicU64, Ordering};

use tauri::{
    webview::{NewWindowFeatures, NewWindowResponse, PageLoadEvent},
    AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder, Wry,
};

use crate::sign_in;
use crate::terminal_ipc;
use serde_json::json;

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);
#[cfg(any(target_os = "macos", test))]
const BROWSER_SMOKE_REPORT: &str = "browser-popout-smoke-report";

#[cfg(any(target_os = "macos", test))]
fn browser_smoke_report(request: &Url, destination: &Url) -> Option<serde_json::Value> {
    let mut base = destination.clone();
    base.set_query(None);
    let mut report = None;
    for (name, value) in destination.query_pairs() {
        if name == BROWSER_SMOKE_REPORT {
            if report.is_some() || value.len() > 16 * 1024 {
                return None;
            }
            report = Some(serde_json::from_str::<serde_json::Value>(&value).ok()?);
        } else {
            base.query_pairs_mut().append_pair(&name, &value);
        }
    }
    if base != *request {
        return None;
    }
    let report = report?;
    let fields = report.as_object()?;
    let valid = if let Some(error) = fields.get("error") {
        fields.len() == 1 && error.is_string()
    } else {
        fields.len() == 3
            && fields.get("tab").and_then(serde_json::Value::as_u64)
                .is_some_and(|tab| tab > 0 && tab <= u64::from(u32::MAX))
            && fields.get("downloads").is_some_and(serde_json::Value::is_array)
            && fields.get("bookmarks").is_some_and(serde_json::Value::is_array)
    };
    valid.then_some(report)
}

#[cfg(target_os = "macos")]
fn relay_browser_smoke_report(app: &AppHandle<Wry>, request: &Url, destination: &Url) -> Result<(), String> {
    let report = browser_smoke_report(request, destination).ok_or("invalid pop-out Browser smoke report")?;
    let main = app.get_webview_window("main").ok_or("main Browser smoke window is missing")?;
    if !trusted(&main, host_url(app)) {
        return Err("main Browser smoke window is not on the owned Host".into());
    }
    main.eval(format!("window.dispatchEvent(new CustomEvent('hydra-browser-smoke-popout', {{ detail: {report} }}));"))
        .map_err(|error| error.to_string())
}

pub struct SessionWindows {
    root: Url,
    general_smoke: bool,
    browser_smoke: bool,
    appearance_smoke: bool,
    session_smoke: bool,
    native_home: Option<std::path::PathBuf>,
}

fn is_session_popup(root: &Url, request: &Url) -> bool {
    if request.origin() != root.origin()
        || request.path() != "/"
        || !request.username().is_empty()
        || request.password().is_some()
        || request.fragment().is_some()
    {
        return false;
    }
    let mut pairs = request.query_pairs();
    let Some((name, value)) = pairs.next() else {
        return false;
    };
    name == "session" && valid_session_id(&value) && pairs.next().is_none()
}

pub(crate) fn valid_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
}

pub(crate) fn trusted(window: &tauri::WebviewWindow, root: &Url) -> bool {
    #[cfg(windows)]
    if window.try_state::<crate::wsl_host::Environment>().is_some_and(|wsl| !wsl.is_running()) {
        return false;
    }
    (window.label() == "main" || window.label().starts_with("session-popout-"))
        && window.url().is_ok_and(|url| url.origin() == root.origin())
}

pub fn initialize(
    app: &impl Manager<Wry>, root: &Url, general_smoke: bool, browser_smoke: bool,
    appearance_smoke: bool, session_smoke: bool, native_home: Option<std::path::PathBuf>,
) -> tauri::Result<()> {
    let origin = root.origin().ascii_serialization();
    let mut permissions = vec!["allow-open-session-window", "allow-open-system-link"];
    if uses_native_picker(app) {
        permissions.push("allow-pick-workspace-directory");
    }
    app.add_capability(json!({
        "identifier": "hydra-session-windows",
        "local": false,
        "remote": { "urls": [format!("{origin}/*")] },
        "webviews": ["main", "session-popout-*"],
        "permissions": permissions,
    }).to_string())?;
    app.manage(SessionWindows {
        root: root.clone(), general_smoke, browser_smoke, appearance_smoke, session_smoke, native_home,
    });
    Ok(())
}

fn uses_native_picker(_app: &impl Manager<Wry>) -> bool {
    #[cfg(windows)]
    return _app.try_state::<crate::wsl_host::Environment>().is_none();
    #[cfg(not(windows))]
    cfg!(target_os = "macos")
}

pub fn bridge(app: &AppHandle<Wry>, root: &Url) -> String {
    let origin = root.origin().ascii_serialization();
    let script = r#"
        Object.defineProperty(window, 'hydraOpenSessionWindow', { value: sessionId =>
            window.__TAURI_INTERNALS__.invoke('open_session_window', { sessionId }) });
    "#;
    let picker = if uses_native_picker(app) {
        "Object.defineProperty(window, 'hydraPickWorkspaceDirectory', { value: () =>
            window.__TAURI_INTERNALS__.invoke('pick_workspace_directory') });"
    } else {
        ""
    };
    let system_links = include_str!("system_links_bridge.js");
    #[cfg(windows)]
    let environment = crate::environment_ipc::bridge(app);
    #[cfg(not(windows))]
    let environment = "";
    let route_links_in_system = cfg!(any(windows, target_os = "macos"));
    format!("if (window.top === window && location.origin === {origin:?}) {{
        {script} {picker} {environment}
        const routeLinksInSystem = {route_links_in_system};
        {system_links}
    }}")
}

#[tauri::command]
pub async fn open_session_window(
    window: tauri::WebviewWindow,
    session_id: String,
) -> Result<(), String> {
    if !trusted(&window, host_url(window.app_handle())) {
        return Err("invalid session window request".into());
    }
    open(window.app_handle(), &session_id)
}

pub(crate) fn host_url(app: &AppHandle<Wry>) -> &Url {
    &app.state::<SessionWindows>().inner().root
}

pub(crate) fn open(app: &AppHandle<Wry>, session_id: &str) -> Result<(), String> {
    if !valid_session_id(session_id) {
        return Err("invalid session window request".into());
    }
    let windows = app.state::<SessionWindows>();
    let mut request = windows.root.clone();
    request.query_pairs_mut().append_pair("session", session_id);
    build(app, &windows.root, request, None, windows.session_smoke, windows.general_smoke)
        .map(|_| ())
        .map_err(|error| format!("could not open session window: {error}"))
}

pub(crate) async fn create_popout(app: &AppHandle<Wry>, workspace: Option<String>) -> Result<(), String> {
    let client = reqwest::Client::builder().no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10)).build().map_err(|error| error.to_string())?;
    let url = host_url(app).join("api/session.create").map_err(|error| error.to_string())?;
    let payload = match workspace {
        Some(workspace) => json!({ "workspaceId": workspace }),
        None => json!({ "projectless": true }),
    };
    let response = client.post(url).json(&json!({
        "type": "client-request", "rpcId": "desktop-popout", "method": "session.create", "payload": payload,
    })).send().await.map_err(|error| error.to_string())?
        .error_for_status().map_err(|error| error.to_string())?
        .json::<serde_json::Value>().await.map_err(|error| error.to_string())?;
    if response["rpcId"] != "desktop-popout" || response.pointer("/result/ok") != Some(&json!(true)) {
        return Err(response.pointer("/result/error/message").and_then(|message| message.as_str())
            .unwrap_or("the Host did not create a session").to_owned());
    }
    let session_id = response.pointer("/result/value/sessionId").and_then(|id| id.as_str())
        .ok_or("the Host did not return a new session ID")?;
    open(app, session_id)
}

#[cfg(target_os = "linux")]
pub fn verify_hotkey_smoke(app: &AppHandle<Wry>, url: &Url) {
    let ids: Vec<_> = url.query_pairs()
        .filter(|(name, value)| name == "opened" && valid_session_id(value))
        .map(|(_, value)| value.into_owned()).collect();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        for _ in 0..50 {
            let mut opened: Vec<_> = app.webview_windows().into_iter()
                .filter(|(label, _)| label.starts_with("session-popout-"))
                .filter_map(|(_, window)| window.url().ok())
                .filter_map(|url| url.query_pairs().find_map(|(name, value)|
                    (name == "session").then(|| value.into_owned())))
                .collect();
            opened.sort_unstable();
            if ids.len() == 2 && ids[0] != ids[1] && opened == ids {
                println!("hydra desktop rust: global shortcut opened workspace and standalone chats");
                app.exit(0);
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        eprintln!("hydra desktop rust: global shortcut did not open the exact native session windows");
        app.exit(1);
    });
}

pub fn route(
    app: &AppHandle<Wry>,
    root: &Url,
    request: Url,
    features: NewWindowFeatures,
    smoke: bool,
) -> NewWindowResponse<Wry> {
    if !is_session_popup(root, &request) {
        sign_in::maybe_open(request);
        return NewWindowResponse::Deny;
    }

    match build(app, root, request, Some(features), smoke, false) {
        Ok(window) => NewWindowResponse::Create { window },
        Err(error) => {
            eprintln!("hydra desktop: cannot open session window: {error}");
            NewWindowResponse::Deny
        }
    }
}

fn build(
    app: &AppHandle<Wry>, root: &Url, request: Url, features: Option<NewWindowFeatures>,
    smoke: bool, general_smoke: bool,
) -> tauri::Result<tauri::WebviewWindow> {
    let label = format!("session-popout-{}", NEXT_WINDOW.fetch_add(1, Ordering::Relaxed));
    let origin = root.origin();
    let popup_app = app.clone();
    let popup_root = root.clone();
    #[cfg(target_os = "macos")]
    let browser_smoke_relay = (app.state::<SessionWindows>().browser_smoke, app.clone(), request.clone());
    // A related empty WebView lets the platform complete a browser popup itself.
    let related = features.is_some();
    let initial = if related { "about:blank".parse().unwrap() } else { request.clone() };
    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(initial))
            .devtools(false)
            .visible(!smoke)
            .title("Hydra Harness")
            .inner_size(1200.0, 800.0)
            .min_inner_size(800.0, 600.0)
            .initialization_script(bridge(app, root))
            .initialization_script(terminal_ipc::bridge(&root.origin().ascii_serialization()))
            .on_navigation(move |destination| {
                #[cfg(target_os = "macos")]
                if browser_smoke_relay.0 && destination.query_pairs().any(|(name, _)| name == BROWSER_SMOKE_REPORT) {
                    if let Err(error) = relay_browser_smoke_report(&browser_smoke_relay.1, &browser_smoke_relay.2, destination) {
                        eprintln!("hydra desktop: pop-out Browser smoke report failed: {error}");
                        browser_smoke_relay.1.exit(1);
                    }
                    return false;
                }
                (related && destination.as_str() == "about:blank") || destination.origin() == origin
            })
            .on_new_window(move |url, features| route(&popup_app, &popup_root, url, features, smoke));
    #[cfg(windows)]
    {
        builder = builder.theme(crate::native_preferences::window_theme(app));
    }
    if let Some(features) = features {
        builder = builder.window_features(features);
    }
    builder = use_webview_profile(app, builder);
    let origin = root.origin().ascii_serialization();
    builder = builder.initialization_script(crate::native_preferences::bridge(app, &origin, false))
        .initialization_script(crate::files_ipc::bridge(&origin));
    #[cfg(target_os = "linux")]
    {
        builder = builder.initialization_script(crate::browser::bridge(&origin));
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        if app.state::<SessionWindows>().browser_smoke {
            builder = builder.incognito(true);
            #[cfg(windows)]
            {
                builder = builder.data_directory(crate::browser_platform::fixture_home(app.state::<SessionWindows>().native_home.as_deref())?.join("shell-fixture"));
            }
        }
        builder = builder.initialization_script(crate::browser_platform::bridge(app, &origin));
    }
    if smoke {
        let mut checked = request.clone();
        checked.query_pairs_mut().append_pair("system-link-smoke", "ok");
        let script = format!(r#"(async () => {{
            const detail = typeof window.hydraOpenExternal !== 'function' ? 'System link bridge is missing'
                : await window.hydraOpenExternal('file:///hydra-link-fixture')
                    .then(() => 'A local file link was accepted', error => String(error));
            location.replace(detail === 'The link must be an external HTTP or HTTPS address'
                ? {checked:?} : '/?' + new URLSearchParams({{ 'system-link-smoke': 'error', detail }}));
        }})()"#, checked = checked.as_str());
        builder = builder.on_page_load(move |window, info| {
            if info.event() != PageLoadEvent::Finished {
                return;
            }
            if info.url() == &checked {
                println!("hydra desktop rust: session WebView finished loading and rejected a local file link");
                window.app_handle().exit(0);
            } else if (info.url() == &request && window.eval(&script).is_err())
                || info.url().query_pairs().any(|(name, value)| name == "system-link-smoke" && value == "error")
            {
                let detail = info.url().query_pairs().find_map(|(name, value)| (name == "detail").then_some(value));
                eprintln!("hydra desktop rust: system browser link check failed in the session WebView: {}", detail.as_deref().unwrap_or("script evaluation failed"));
                window.app_handle().exit(1);
            }
        });
    } else if general_smoke {
        builder = builder.on_page_load(move |window, info| {
            if info.event() == PageLoadEvent::Finished && info.url() == &request {
                if let Err(error) = window.eval(include_str!("general_popout_smoke.js")) {
                    eprintln!("hydra desktop: cannot run General popout smoke: {error}");
                    window.app_handle().exit(1);
                }
            }
        });
    } else if app.state::<SessionWindows>().appearance_smoke {
        builder = builder.on_page_load(move |window, info| {
            if info.event() == PageLoadEvent::Finished && info.url() == &request {
                if let Err(error) = window.eval(format!("{}(false, true);", include_str!("appearance_smoke.js"))) {
                    eprintln!("hydra desktop: cannot run pop-out Appearance smoke: {error}");
                    window.app_handle().exit(1);
                }
            }
        });
    } else if app.state::<SessionWindows>().browser_smoke {
        #[cfg(target_os = "macos")]
        let report = format!(r#"const report = value => {{
            const target = new URL({request:?});
            target.searchParams.append({BROWSER_SMOKE_REPORT:?}, JSON.stringify(value));
            location.replace(target.href);
        }};"#, request = request.as_str());
        #[cfg(not(target_os = "macos"))]
        let report = "const channel = new BroadcastChannel('hydra-browser-smoke-popout');
            const report = value => { try { channel.postMessage(value); } finally { channel.close(); } };".to_owned();
        let script = r#"(async () => {
                    __REPORT__
                    try {
                        const browser = window.hydraBrowser;
                        if ((await browser.request({ kind: 'state' })).tabs.length !== 0) {
                            throw new Error('main-window tabs appeared in the pop-out');
                        }
                        const snapshot = await browser.request({ kind: 'new' });
                        if (snapshot.tabs.length !== 1) throw new Error('pop-out could not create its own tab');
                        const downloads = browser.basicNavigation ? [] : await browser.downloads();
                        const bookmarks = browser.basicNavigation ? [] : await browser.bookmarks();
                        report({ tab: snapshot.active, downloads: downloads.map(entry => entry.id), bookmarks: bookmarks.map(entry => entry.id) });
                    } catch (error) {
                        report({ error: String(error.message ?? error) });
                    }
                })()"#.replace("__REPORT__", &report);
        builder = builder.on_page_load(move |window, info| {
            if info.event() == PageLoadEvent::Finished && info.url() == &request {
                if let Err(error) = window.eval(&script) {
                    eprintln!("hydra desktop: cannot run pop-out Browser smoke: {error}");
                    window.app_handle().exit(1);
                }
            }
        });
    }
    terminal_ipc::open_window(app, &label)?;
    let result = builder.build();
    if result.is_err() {
        terminal_ipc::close_window(app, &label);
    }
    #[cfg(target_os = "linux")]
    if let Ok(window) = &result {
        if let Err(error) = crate::chrome::install_shortcuts(window) {
            eprintln!("hydra desktop: could not install Linux zoom shortcuts: {error}");
        }
    }
    #[cfg(windows)]
    if let Ok(window) = &result {
        if let Err(error) = crate::chrome::install_windows_shortcuts(window) {
            eprintln!("hydra desktop: could not attach Windows shortcuts: {error}");
        }
    }
    result
}

pub(crate) fn use_webview_profile<'a, M: Manager<Wry>>(
    app: &impl Manager<Wry>,
    builder: WebviewWindowBuilder<'a, Wry, M>,
) -> WebviewWindowBuilder<'a, Wry, M> {
    let windows = app.state::<SessionWindows>();
    let Some(home) = &windows.native_home else { return builder };
    // WebView2 windows sharing one user-data directory require matching browser arguments.
    #[cfg(windows)]
    let builder = builder.additional_browser_args("--enable-features=msWebView2TextureStream");
    let profile = home.join("desktop-rust/webview");
    #[cfg(windows)]
    let profile = dunce::simplified(&profile).to_path_buf();
    #[cfg(target_os = "macos")]
    {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(profile.as_os_str().as_encoded_bytes());
        builder.profile_identifier(hash[..16].try_into().expect("SHA-256 contains 32 bytes"))
    }
    #[cfg(not(target_os = "macos"))]
    builder.data_directory(profile.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_smoke_reports_require_the_exact_popout_and_typed_outcome() {
        let request = Url::parse("http://127.0.0.1:54321/?session=session-fixture").unwrap();
        let success = json!({"tab":2,"downloads":[],"bookmarks":[]});
        let report_url = |value: &serde_json::Value| {
            let mut url = request.clone();
            url.query_pairs_mut().append_pair(BROWSER_SMOKE_REPORT, &value.to_string());
            url
        };
        assert_eq!(browser_smoke_report(&request, &report_url(&success)), Some(success.clone()));
        let failure = json!({"error":"pop-out tab failed"});
        assert_eq!(browser_smoke_report(&request, &report_url(&failure)), Some(failure));
        for value in [json!({"error":false}), json!({"tab":"2","downloads":[],"bookmarks":[]}),
            json!({"tab":0,"downloads":[],"bookmarks":[]}), json!({"tab":u64::from(u32::MAX)+1,"downloads":[],"bookmarks":[]}),
            json!({"tab":2,"error":"mixed","downloads":[],"bookmarks":[]}), json!({"tab":2}), json!(null)] {
            assert!(browser_smoke_report(&request, &report_url(&value)).is_none(), "{value}");
        }
        let mut duplicate = report_url(&success);
        duplicate.query_pairs_mut().append_pair(BROWSER_SMOKE_REPORT, &success.to_string());
        assert!(browser_smoke_report(&request, &duplicate).is_none());
        let mut foreign = report_url(&success);
        foreign.set_port(Some(54322)).unwrap();
        assert!(browser_smoke_report(&request, &foreign).is_none());
        let mut other_session = report_url(&success);
        other_session.set_query(None);
        other_session.query_pairs_mut().append_pair("session", "other").append_pair(BROWSER_SMOKE_REPORT, &success.to_string());
        assert!(browser_smoke_report(&request, &other_session).is_none());
        assert!(browser_smoke_report(&request, &report_url(&json!({"error":"x".repeat(16*1024)}))).is_none());
    }

    #[test]
    fn accepts_only_one_session_on_the_owned_host() {
        let root = Url::parse("http://127.0.0.1:54321/").unwrap();
        let valid = "http://127.0.0.1:54321/?session=session-123.test";
        assert!(is_session_popup(&root, &Url::parse(valid).unwrap()));
        for url in [
            "http://127.0.0.1:54322/?session=session-123",
            "http://localhost:54321/?session=session-123",
            "http://127.0.0.1:54321/api/?session=session-123",
            "http://127.0.0.1:54321/?session=secret%2Fpath",
            "http://127.0.0.1:54321/?session=",
            "http://127.0.0.1:54321/?session=first&session=second",
            "http://127.0.0.1:54321/?session=first#fragment",
            "http://operator@127.0.0.1:54321/?session=session-123",
            "about:blank",
        ] {
            assert!(!is_session_popup(&root, &Url::parse(url).unwrap()), "{url}");
        }
    }
}
