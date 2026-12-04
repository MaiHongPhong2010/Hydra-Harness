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

pub struct SessionWindows {
    root: Url,
    general_smoke: bool,
    browser_smoke: bool,
    appearance_smoke: bool,
    hidden_browser_smoke: bool,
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
    appearance_smoke: bool, hidden_browser_smoke: bool,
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
    app.manage(SessionWindows { root: root.clone(), general_smoke, browser_smoke, appearance_smoke, hidden_browser_smoke });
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

pub(crate) fn verify_hidden_browser_windows(app: &AppHandle<Wry>) -> Result<(), String> {
    if !app.try_state::<SessionWindows>().is_some_and(|state| state.hidden_browser_smoke) {
        return Ok(());
    }
    for window in app.webview_windows().values() {
        if window.is_visible().map_err(|error| error.to_string())?
            || window.is_focused().map_err(|error| error.to_string())? {
            return Err(format!("Hidden Browser fixture exposed or focused {}", window.label()));
        }
    }
    Ok(())
}

pub(crate) fn open(app: &AppHandle<Wry>, session_id: &str) -> Result<(), String> {
    if !valid_session_id(session_id) {
        return Err("invalid session window request".into());
    }
    let windows = app.state::<SessionWindows>();
    let mut request = windows.root.clone();
    request.query_pairs_mut().append_pair("session", session_id);
    build(app, &windows.root, request, None, false, windows.general_smoke)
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
    let hidden = app.state::<SessionWindows>().hidden_browser_smoke;
    let ownership = hidden && std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("agent-ownership");
    if hidden && !ownership {
        return Err(std::io::Error::other("This hidden Browser fixture uses one window").into());
    }
    let label = format!("session-popout-{}", NEXT_WINDOW.fetch_add(1, Ordering::Relaxed));
    let origin = root.origin();
    let popup_app = app.clone();
    let popup_root = root.clone();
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
                (related && destination.as_str() == "about:blank") || destination.origin() == origin
            })
            .on_new_window(move |url, features| {
                if hidden { NewWindowResponse::Deny }
                else { route(&popup_app, &popup_root, url, features, smoke) }
            });
    #[cfg(windows)]
    {
        builder = builder.disable_drag_drop_handler()
            .theme(crate::native_preferences::window_theme(app));
    }
    if let Some(features) = features {
        builder = builder.window_features(features);
    }
    if hidden {
        builder = builder.visible(false).focused(false).focusable(false).skip_taskbar(true);
    }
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
                builder = builder.data_directory(crate::browser_platform::fixture_home()?.join("shell-fixture"));
            }
        }
        builder = builder.initialization_script(crate::browser_platform::bridge(app, &origin));
    }
    if smoke {
        let mut checked = request.clone();
        checked.query_pairs_mut().append_pair("system-link-smoke", "ok");
        let script = format!(r#"(async () => {{
            const rejected = await window.hydraOpenExternal?.('file:///hydra-link-fixture')
                ?.then(() => false, error => error === 'The link must be an external HTTP or HTTPS address');
            location.replace(rejected ? {checked:?} : '/?system-link-smoke=error');
        }})()"#, checked = checked.as_str());
        builder = builder.on_page_load(move |window, info| {
            if info.event() != PageLoadEvent::Finished {
                return;
            }
            if info.url() == &checked {
                println!("hydra desktop rust: session WebView finished loading and rejected a local file link");
                window.app_handle().exit(0);
            } else if (info.url() == &request && window.eval(&script).is_err())
                || info.url().query() == Some("system-link-smoke=error")
            {
                eprintln!("hydra desktop rust: system browser link check failed in the session WebView");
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
    } else if ownership {
        let fixture = std::env::var("HYDRA_DESKTOP_BROWSER_FIXTURE").map_err(std::io::Error::other)?;
        let script = format!("{}({}, true);", include_str!("browser_platform_ownership_smoke.js"),
            serde_json::to_string(&fixture).map_err(std::io::Error::other)?);
        builder = builder.on_page_load(move |window, info| {
            if info.event() == PageLoadEvent::Finished && info.url() == &request {
                if let Err(error) = window.eval(&script) {
                    eprintln!("hydra desktop: cannot run hidden Browser ownership pop-out: {error}");
                    window.app_handle().exit(1);
                }
            }
        });
    } else if app.state::<SessionWindows>().browser_smoke {
        builder = builder.on_page_load(move |window, info| {
            if info.event() == PageLoadEvent::Finished && info.url() == &request {
                let _ = window.eval(r#"(async () => {
                    const channel = new BroadcastChannel('hydra-browser-smoke-popout');
                    try {
                        const browser = window.hydraBrowser;
                        if ((await browser.request({ kind: 'state' })).tabs.length !== 0) {
                            throw new Error('main-window tabs appeared in the pop-out');
                        }
                        const snapshot = await browser.request({ kind: 'new' });
                        if (snapshot.tabs.length !== 1) throw new Error('pop-out could not create its own tab');
                        const downloads = browser.basicNavigation ? [] : await browser.downloads();
                        const bookmarks = browser.basicNavigation ? [] : await browser.bookmarks();
                        channel.postMessage({ tab: snapshot.active, downloads: downloads.map(entry => entry.id), bookmarks: bookmarks.map(entry => entry.id) });
                    } catch (error) {
                        channel.postMessage({ error: String(error.message ?? error) });
                    } finally { channel.close(); }
                })()"#);
            }
        });
    }
    terminal_ipc::open_window(app, &label)?;
    let result = builder.build();
    if result.is_ok() {
        verify_hidden_browser_windows(app).map_err(std::io::Error::other)?;
        if hidden { println!("hydra desktop rust: hidden Browser pop-out built {label}"); }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
