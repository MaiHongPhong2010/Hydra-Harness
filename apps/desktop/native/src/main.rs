#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod browser_surface;
#[cfg(windows)]
mod browser_consent;
mod cef_lab;
#[cfg(windows)]
mod cef_worker_supervisor;
#[cfg(any(windows, test))]
mod cef_worker_temp;
mod host;
mod native_actions;
#[cfg(windows)]
mod native_volume;
#[cfg(windows)]
mod native_autofill;
mod native_notifications;
mod native_preferences;
mod window_chrome;
#[cfg(windows)]
mod windows_identity;

use browser_surface::BrowserSurface;
use host::Host;
use native_notifications::NativeNotifications;
use native_preferences::NativePreferences;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Icon, Window, WindowBuilder};
use url::Url;
use window_chrome::WindowChrome;
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

enum DesktopEvent {
    HostReady(Url),
    HostMessage(Value),
    HostClosed,
    HostStopped(Result<bool, String>),
    #[cfg(windows)]
    BrowserConsentDecision(Value, &'static str, bool),
    RendererReady(u64),
    RendererRequest(u64, Value),
    FilesSmoke(Value),
    BrowserSmoke(Value),
    WindowsSmoke(Value),
    ExternalUrl(u64, String),
    PopoutHotkey(u32),
    OpenSession(String),
    ToastActivated { id: String, session: String },
    ToastClosed(String),
}

struct DesktopWindow {
    view: WebView,
    window: Window,
    chrome: WindowChrome,
    ready: bool,
    opener: Option<PopoutRequest>,
    browser_bounds: Option<Value>,
    workspace_id: Option<String>,
}

struct PopoutRequest {
    reply: Option<(u64, String)>,
    deadline: Instant,
}

type DesktopWindows = BTreeMap<u64, DesktopWindow>;
const MAIN_WINDOW: u64 = 1;
const POPOUT_TIMEOUT: Duration = Duration::from_secs(20);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("desktop: {error}");
            #[cfg(windows)]
            {
                let mut arguments = env::args_os().skip(1);
                if arguments.next().is_none_or(|argument| argument == "--electron")
                    && arguments.next().is_none()
                    && env::current_exe()
                        .ok()
                        .as_deref()
                        .and_then(cef_lab::portable_preview_root)
                        .is_some()
                {
                    rfd::MessageDialog::new()
                        .set_title("Hydra could not start")
                        .set_description(error.to_string())
                        .set_level(rfd::MessageLevel::Error)
                        .show();
                }
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    #[cfg(windows)]
    if args.first().is_some_and(|argument| argument == "--cef-worker-supervisor") {
        let code = cef_worker_supervisor::run(&args)?;
        if code != 0 { return Err(io::Error::other(format!("CEF worker supervisor exited with code {code}")).into()); }
        return Ok(());
    }
    let files_smoke = args.iter().any(|argument| argument == "--smoke-files");
    let browser_smoke = args.iter().any(|argument| argument == "--smoke-browser");
    let keyboard_smoke = browser_smoke && args.iter().any(|argument| argument == "--smoke-browser-keyboard");
    let windows_smoke = args.iter().any(|argument| argument == "--smoke-windows");
    let browser_benchmark = env::var_os("HYDRA_CEF_LAB_BENCHMARK_DRIVER").is_some();
    let smoke = files_smoke
        || browser_smoke
        || windows_smoke
        || args.iter().any(|argument| argument == "--smoke-startup");
    let portable = env::current_exe()
        .ok()
        .as_deref()
        .and_then(cef_lab::portable_preview_root);
    let lab_root = if let Some(root) = &portable {
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Keep Hydra.exe beside the extracted node_modules folder",
            ).into());
        }
        env::set_current_dir(root)?;
        Some(root.clone())
    } else {
        args.iter()
            .any(|argument| argument == "--cef-lab")
            .then(env::current_dir)
            .transpose()?
    };
    let node = required_path(&args, "--node", "HYDRA_DESKTOP_NODE", || {
        lab_root.as_ref().and_then(|_| cef_lab::node_on_path())
    })
    .map_err(|error| {
        if portable.is_some() {
            io::Error::new(error.kind(), format!("Hydra needs Windows x64 Node.js on PATH. {error}"))
        } else {
            error
        }
    })?;
    let entry = required_path(&args, "--entry", "HYDRA_DESKTOP_CLI_ENTRY", || {
        lab_root
            .as_ref()
            .map(|root| {
                root.join(if portable.is_some() { "lib/bin.js" } else { "apps/cli/lib/bin.js" })
            })
    })?;
    let host_launcher = required_path(&args, "--host", "HYDRA_DESKTOP_HOST", || {
        lab_root
            .as_ref()
            .map(|root| {
                root.join(if portable.is_some() {
                    "node_modules/@hydraharness/harness-desktop/native-host.cjs"
                } else {
                    "apps/desktop/native-host.cjs"
                })
            })
    })?;
    let electron = args.iter().any(|argument| argument == "--electron")
        || (portable.is_none() && env::var("HYDRA_CEF_LAB_BACKEND").as_deref() == Ok("electron"));
    let lab = lab_root
        .as_deref()
        .map(|root| cef_lab::CefLab::prepare(root, electron, smoke, browser_benchmark))
        .transpose()?;
    #[cfg(windows)]
    {
        let identity = windows_identity::Identity::new(&node, &entry, &host_launcher)?;
        let install = args.iter().any(|argument| argument == "--install-shortcut");
        let isolated = lab.is_some()
            || env::var_os("HYDRA_DESKTOP_CEF_LAB_WORKER").is_some()
            || browser_benchmark;
        if install || (!smoke && !isolated) {
            let home = dirs::home_dir()
                .ok_or_else(|| io::Error::other("Cannot locate the user home directory"))?;
            if install {
                println!("{}", identity.install_shortcut(&home)?.display());
                return Ok(());
            }
            if let Err(error) = identity.ensure_start_shortcut(&home) {
                eprintln!("desktop: could not register the Windows Start menu shortcut: {error}");
            }
        }
        windows_identity::Identity::identify_process()?;
    }
    let home = lab
        .as_ref()
        .map(|lab| lab.home.clone())
        .or_else(|| env::var_os("HYDRA_HOME").map(PathBuf::from))
        .or_else(|| dirs::home_dir().map(|home| home.join(".hydra")))
        .ok_or_else(|| io::Error::other("Cannot locate the Hydra home directory"))?;
    let data_dir = home.join("desktop-native").join("webview");
    std::fs::create_dir_all(&data_dir).map_err(|error| io::Error::new(error.kind(),
        format!("Cannot create Desktop WebView profile at {}: {error}", data_dir.display())))?;
    let fixture = if files_smoke {
        let root = env::current_dir()?
            .join(&home)
            .join(format!("native-files-smoke-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        Some(root)
    } else {
        None
    };
    let mut context = WebContext::new(Some(data_dir));
    let icon = desktop_icon()?;
    let mut event_loop = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let events = event_loop.create_proxy();
    let mut preferences = NativePreferences::new(events.clone());
    let mut notifications = NativeNotifications::new(events.clone());
    let mut host_process = Some(Host::start(
        &node,
        &host_launcher,
        &entry,
        events.clone(),
        browser_smoke,
        lab.as_ref(),
    )?);
    let mut windows = DesktopWindows::new();
    let mut next_window = MAIN_WINDOW + 1;
    let mut host_url = None;
    let mut browser = BrowserSurface::default();
    let mut browser_window = MAIN_WINDOW;
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut ready = false;
    let mut smoke_passed = false;
    let mut browser_evidence = Value::Null;
    let mut windows_evidence = Value::Null;
    let mut released_windows = BTreeSet::new();
    let mut failure = None;
    let mut stopped_gracefully = false;
    let status = event_loop.run_return(|event, target, control| {
        let open_window = |context: &mut WebContext, url: &Url, key, script: &str| {
            create_window(target, context, url, &icon, events.clone(), key, script)
        };
        if let Event::UserEvent(DesktopEvent::HostStopped(result)) = event {
            match result {
                Ok(clean) => stopped_gracefully = clean,
                Err(error) if failure.is_none() => failure = Some(error),
                Err(_) => {}
            }
            *control = ControlFlow::Exit;
            return;
        }
        let Some(host) = host_process.as_mut() else {
            *control = ControlFlow::Wait;
            return;
        };
        let pending = windows.values().filter_map(|window| window.opener.as_ref().map(|opener| opener.deadline)).min();
        let startup = (!ready || files_smoke || browser_smoke || windows_smoke).then_some(deadline);
        *control = pending.into_iter().chain(startup).min().map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        (|| match event {
            Event::UserEvent(DesktopEvent::HostReady(url)) if host_url.is_none() => {
                if let Err(error) =
                    host.send(json!({"type":"desktop-native-host-origin","origin":url.as_str()}))
                {
                    failure = Some(error.to_string());
                    *control = ControlFlow::Exit;
                    return;
                }
                let script = if files_smoke { include_str!("smoke-files.js") }
                    else if browser_smoke { include_str!("smoke-browser.js") }
                    else if windows_smoke { include_str!("smoke-windows-main.js") }
                    else if browser_benchmark { include_str!("benchmark-browser.js") } else { "" };
                match open_window(&mut context, &url, MAIN_WINDOW, script) {
                    Ok(opened) => {
                        host_url = Some(url);
                        windows.insert(MAIN_WINDOW, opened);
                    }
                    Err(error) => {
                        failure = Some(error);
                        *control = ControlFlow::Exit;
                    }
                }
            }
            Event::UserEvent(DesktopEvent::RendererReady(key)) => {
                let Some(window) = windows.get_mut(&key) else { return };
                if window.ready { return }
                window.ready = true;
                if keyboard_smoke && key == MAIN_WINDOW {
                    window.window.set_always_on_top(true);
                    window.window.set_visible(true);
                } else if !smoke || browser_smoke {
                    window.window.set_visible(true);
                }
                let opener = window.opener.take();
                if let Some(opener) = opener {
                    if let Some((source, request_id)) = opener.reply && let Some(window) = windows.get(&source) {
                        send_renderer(&window.view, &json!({"requestId":request_id}));
                    }
                    return;
                }
                if key != MAIN_WINDOW { return }
                ready = true;
                if smoke && !files_smoke && !browser_smoke && !windows_smoke {
                    smoke_passed = true;
                    *control = ControlFlow::Exit;
                }
            }
            Event::UserEvent(DesktopEvent::FilesSmoke(result)) if files_smoke => {
                if result["ok"] == true {
                    smoke_passed = true;
                } else {
                    failure = Some(format!("Native Files smoke failed: {}", result["error"]));
                }
                *control = ControlFlow::Exit;
            }
            Event::UserEvent(DesktopEvent::BrowserSmoke(result)) if browser_smoke => {
                if result["ok"] == true {
                    smoke_passed = true;
                    browser_evidence = result["evidence"].clone();
                } else { failure = Some(format!("Native Browser smoke failed: {}", result["error"])); }
                *control = ControlFlow::Exit;
            }
            Event::UserEvent(DesktopEvent::WindowsSmoke(result)) if windows_smoke => {
                if result["ok"] == true {
                    smoke_passed = true;
                    windows_evidence = result["evidence"].clone();
                } else { failure = Some(format!("Native Windows smoke failed: {}", result["error"])); }
                *control = ControlFlow::Exit;
            }
            Event::UserEvent(DesktopEvent::HostMessage(message)) => {
                match message["type"].as_str() {
                    #[cfg(windows)]
                    Some(kind @ ("desktop-native-autofill-confirm" | "desktop-native-annotation-confirm")) => {
                        use tao::platform::windows::WindowExtWindows;
                        let (prompt, owner) = if kind == "desktop-native-autofill-confirm" {
                            (browser_consent::Prompt::AutofillContact, Some(browser_window))
                        } else {
                            (browser_consent::Prompt::AnnotationScreenshot, message["windowKey"].as_u64().filter(|key| *key == browser_window))
                        };
                        let parent = owner.and_then(|key| windows.get(&key)).map(|window| window.window.hwnd());
                        let origin = message["origin"].clone();
                        let request_id = message["requestId"].clone();
                        let events = events.clone();
                        std::thread::spawn(move || {
                            let accepted = parent.is_some_and(|parent| prompt.confirm(parent, &origin));
                            let _ = events.send_event(DesktopEvent::BrowserConsentDecision(request_id, prompt.response(), accepted));
                        });
                    }
                    Some("desktop-native-result" | "desktop-native-event") => {
                        if let Some(window) = windows.get(&message["windowKey"].as_u64().unwrap_or(browser_window)) {
                            if message["event"] == "hydra-desktop:browser-lab-page-event"
                                && matches!(message["value"]["action"].as_str(), Some("find" | "address")) {
                                let _ = window.view.focus();
                            }
                            send_renderer(&window.view, &message);
                        }
                    }
                    Some("desktop-native-browser-window") => {
                        let attached = windows.get(&browser_window).ok_or_else(|| io::Error::other("Desktop window is unavailable"))
                            .and_then(|window| {
                                browser.attach(&window.window, &message)?;
                                publish_browser_bounds(host, &mut browser, browser_window, window)
                            });
                        let mut reply = json!({"type":"desktop-native-browser-attached","pid":message["pid"],"ok":attached.is_ok()});
                        if let Err(error) = attached { reply["error"] = json!(error.to_string()); }
                        if let Err(error) = host.send(reply) { eprintln!("desktop: {error}"); }
                    }
                    Some("desktop-native-browser-detached") => browser.detached(&message),
                    Some("desktop-native-benchmark-complete") if browser_benchmark => {
                        *control = ControlFlow::Exit;
                    }
                    Some("desktop-native-window-released") if windows_smoke && message["ok"] == true => {
                        if let Some(key) = message["windowKey"].as_u64() { released_windows.insert(key); }
                    }
                    Some("desktop-native-chat-created") => {
                        if let Some(session) = message["sessionId"].as_str() {
                            let _ = events.send_event(DesktopEvent::OpenSession(session.to_owned()));
                        }
                    }
                    _ => reply_to_host(host, windows.values().find(|window| window.window.is_focused()).or_else(|| windows.values().next()).map(|window| &window.window), &message),
                }
            }
            #[cfg(windows)]
            Event::UserEvent(DesktopEvent::BrowserConsentDecision(request_id, response, value)) => {
                if let Err(error) = host.send(json!({"type":response,"requestId":request_id,"value":value})) {
                    eprintln!("desktop: could not reply to Host: {error}");
                }
            }
            Event::UserEvent(DesktopEvent::ExternalUrl(key, url)) if windows.contains_key(&key) => {
                if let Err(error) = host.send(json!({"type":"desktop-native-browser-renderer","operation":"open-url","payload":{"url":url}})) {
                    eprintln!("desktop: could not route link: {error}");
                }
            }
            Event::UserEvent(DesktopEvent::PopoutHotkey(id)) if preferences.matches_hotkey(id) && ready => {
                let workspace_id = if preferences.standalone { None }
                    else { windows.values().find(|window| window.window.is_focused()).or_else(|| windows.values().next()).and_then(|window| window.workspace_id.as_deref()) };
                if let Err(error) = host.send(json!({"type":"desktop-native-create-chat","workspaceId":workspace_id})) {
                    eprintln!("desktop: could not create a session for the global shortcut: {error}");
                }
            }
            Event::UserEvent(DesktopEvent::ToastActivated { id, session }) => {
                notifications.closed(&id);
                let _ = events.send_event(DesktopEvent::OpenSession(session));
            }
            Event::UserEvent(DesktopEvent::ToastClosed(id)) => notifications.closed(&id),
            Event::UserEvent(DesktopEvent::OpenSession(session)) => {
                let opened = session_window_url(host_url.as_ref(), &json!({"sessionId":session})).and_then(|url|
                    open_window(&mut context, &url, next_window, ""));
                match opened {
                    Ok(mut window) => {
                        window.opener = Some(PopoutRequest { reply: None, deadline: Instant::now() + POPOUT_TIMEOUT });
                        windows.insert(next_window, window);
                        next_window += 1;
                    }
                    Err(error) => eprintln!("desktop: could not open the session: {error}"),
                }
            }
            Event::UserEvent(DesktopEvent::RendererRequest(key, message)) => {
                let foreground = message["channel"] == "hydra-desktop:notification" && windows.values().any(|window| window.window.is_focused());
                let Some(window) = windows.get_mut(&key) else { return };
                let id = request_id(&message);
                if browser_smoke && key == MAIN_WINDOW && handle_browser_smoke_request(host, &window.view, &browser, &message, keyboard_smoke) { return; }
                match message["channel"].as_str() {
                    Some("hydra-desktop:benchmark-ready") if browser_benchmark && key == MAIN_WINDOW => {
                        if let Err(error) = host.send(json!({"type":"desktop-native-benchmark-ready"})) {
                            failure = Some(error.to_string());
                            *control = ControlFlow::Exit;
                        }
                    }
                    Some("hydra-desktop:open-session-window") if let Some(id) = id => {
                        let opened = session_window_url(host_url.as_ref(), &message["payload"])
                            .and_then(|url| open_window(&mut context, &url, next_window,
                                if windows_smoke { include_str!("smoke-windows-popout.js") } else { "" }));
                        match opened {
                            Ok(mut popup) => {
                                popup.opener = Some(PopoutRequest { reply: Some((key, id.into())), deadline: Instant::now() + POPOUT_TIMEOUT });
                                windows.insert(next_window, popup);
                                next_window += 1;
                            }
                            Err(error) => send_renderer(&window.view, &json!({"requestId":id,"error":error})),
                        }
                    }
                    Some("hydra-desktop:chrome-action") => {
                        let action = message["payload"].as_str().unwrap_or_default();
                        let shortcut = action == "close-shortcut";
                        let outcome = window.chrome.dispatch(&window.window, &window.view, if shortcut { "close" } else { action });
                        let close = outcome.as_ref().is_ok_and(|close| *close);
                        if let Some(id) = id { send_renderer(&window.view, &match outcome {
                            Ok(_) => json!({"requestId":id}),
                            Err(error) => json!({"requestId":id,"error":error.to_string()}),
                        }); }
                        if close && (!preferences.should_confirm_close(shortcut) || native_actions::confirm_window_close(&window.window)) {
                            if action == "quit" || windows.len() == 1 { *control = ControlFlow::Exit; }
                            else { close_window(&mut windows, key, &mut browser_window, &mut browser, host); }
                        }
                    }
                    Some("hydra-desktop:window-context") => {
                        let context = &message["payload"];
                        if context.is_null() || context.as_str().is_some_and(|value| !value.is_empty() && value.len() <= 256 && !value.contains('\0')) {
                            window.workspace_id = context.as_str().map(str::to_owned);
                        }
                    }
                    Some("hydra-desktop:preferences-status") if let Some(id) = id => {
                        send_renderer(&window.view, &json!({"requestId":id,"value":preferences.status(notifications.supported())}));
                    }
                    Some("hydra-desktop:notification") if let Some(id) = id => {
                        let reply = match notifications.deliver(&message["payload"], foreground) {
                            Ok(value) => json!({"requestId":id,"value":value}),
                            Err(error) => json!({"requestId":id,"error":error.to_string()}),
                        };
                        send_renderer(&window.view, &reply);
                    }
                    Some("hydra-desktop:preferences-configure") if let Some(id) = id => {
                        let reply = match preferences.configure(host, &message["payload"]) {
                            Ok(value) => json!({"requestId":id,"value":value}),
                            Err(error) => json!({"requestId":id,"error":error.to_string()}),
                        };
                        send_renderer(&window.view, &reply);
                    }
                    Some(channel @ ("hydra-desktop:preferences-startup" | "hydra-desktop:notification-settings")) if let Some(id) = id => {
                        let reply = match native_actions::open_system_settings(channel.ends_with("startup")) {
                            Ok(()) => json!({"requestId":id}),
                            Err(error) => json!({"requestId":id,"error":error.to_string()}),
                        };
                        send_renderer(&window.view, &reply);
                    }
                    Some("hydra-desktop:browser-bounds") => {
                        let bounds = &message["payload"];
                        window.browser_bounds = Some(bounds.clone());
                        if key != browser_window && bounds["visible"] == true {
                            if let Err(error) = browser.move_to(&window.window) { eprintln!("desktop: {error}"); return; }
                            browser_window = key;
                        }
                        if key == browser_window && let Err(error) = publish_browser_bounds(host, &mut browser, key, window) {
                            eprintln!("desktop: Browser panel layout failed: {error}");
                        }
                    }
                    Some("hydra-desktop:smoke-window-state") if windows_smoke && let Some(id) = id => {
                        let value = json!({"count":windows.len(),"primaryReleased":released_windows.contains(&MAIN_WINDOW)});
                        if let Some(window) = windows.get(&key) { send_renderer(&window.view, &json!({"requestId":id,"value":value})); }
                    }
                    Some("hydra-desktop:smoke-fixture-root") if key == MAIN_WINDOW && let (Some(root), Some(id)) = (&fixture, id) => {
                        let request = json!({"type":"desktop-native-environment","operation":"host-path","requestId":id,"windowKey":key,"payload":root});
                        if let Err(error) = host.send(request) {
                            send_renderer(&window.view, &json!({"requestId":id,"error":error.to_string()}));
                        }
                    }
                    _ => dispatch_renderer(host, key, window, &message),
                }
            }
            Event::UserEvent(DesktopEvent::HostClosed) => {
                failure = Some("The Hydra Web Host closed unexpectedly".into());
                *control = ControlFlow::Exit;
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some(key) = windows.iter().find_map(|(key, window)| (window.window.id() == window_id).then_some(*key)) {
                    if preferences.should_confirm_close(false) && !native_actions::confirm_window_close(&windows[&key].window) { return; }
                    if windows.len() == 1 { *control = ControlFlow::Exit; }
                    else { close_window(&mut windows, key, &mut browser_window, &mut browser, host); }
                }
            }
            Event::NewEvents(tao::event::StartCause::ResumeTimeReached { .. }) => {
                let now = Instant::now();
                if startup.is_some_and(|limit| limit <= now) {
                    failure = Some("The Hydra renderer or its smoke check did not finish within 90 seconds".into());
                    *control = ControlFlow::Exit;
                } else {
                    let expired: Vec<_> = windows.iter().filter_map(|(key, window)| window.opener.as_ref().filter(|opener| opener.deadline <= now).map(|_| *key)).collect();
                    for key in expired {
                        if windows.len() == 1 {
                            failure = Some("The remaining session window did not load".into());
                            *control = ControlFlow::Exit;
                            break;
                        }
                        close_window(&mut windows, key, &mut browser_window, &mut browser, host);
                    }
                }
            }
            _ => {}
        })();
        if matches!(control, ControlFlow::ExitWithCode(_)) {
            let mut host = host_process.take().expect("Desktop Host is still owned by the event loop");
            let events = events.clone();
            // A browser child can send synchronous parent-window messages while it closes.
            std::thread::spawn(move || {
                let result = host.stop().map_err(|error| error.to_string());
                let _ = events.send_event(DesktopEvent::HostStopped(result));
            });
            *control = ControlFlow::Wait;
        } else {
            let pending = windows.values().filter_map(|window| window.opener.as_ref().map(|opener| opener.deadline)).min();
            let startup = (!ready || files_smoke || browser_smoke || windows_smoke).then_some(deadline);
            *control = pending.into_iter().chain(startup).min().map_or(ControlFlow::Wait, ControlFlow::WaitUntil);
        }
    });

    drop(browser);
    drop(windows);
    if let Some(error) = failure {
        return Err(io::Error::other(error).into());
    }
    if status != 0 {
        return Err(
            io::Error::other(format!("Desktop event loop exited with status {status}")).into(),
        );
    }
    if !stopped_gracefully {
        return Err(
            io::Error::other("The Desktop Host or its helpers did not stop gracefully").into(),
        );
    }
    if smoke {
        if !smoke_passed {
            return Err(io::Error::other("The Desktop smoke did not finish").into());
        }
        let event = if browser_smoke {
            "desktop-native-browser-smoke"
        } else if windows_smoke {
            "desktop-native-windows-smoke"
        } else if files_smoke {
            "desktop-native-files-smoke"
        } else {
            "desktop-native-startup-smoke"
        };
        let mut summary = json!({"event":event,"ok":true,"hostExited":true});
        if browser_smoke {
            summary["browser"] = browser_evidence;
        }
        if windows_smoke {
            summary["windows"] = windows_evidence;
        }
        println!("{summary}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::session_window_url;
    use serde_json::json;
    use url::Url;

    #[test]
    fn popout_session_id_is_a_query_value_on_the_owned_host() {
        let host = Url::parse("http://127.0.0.1:3200").unwrap();
        let window = session_window_url(
            Some(&host),
            &json!({"sessionId":"a&x=https://example.com/"}),
        )
        .unwrap();
        assert_eq!(window.origin(), host.origin());
        assert_eq!(window.query_pairs().count(), 1);
        assert_eq!(
            window.query_pairs().next().unwrap().1,
            "a&x=https://example.com/"
        );
        for invalid in [
            json!({}),
            json!({"sessionId":""}),
            json!({"sessionId":"bad\0id"}),
        ] {
            assert!(session_window_url(Some(&host), &invalid).is_err());
        }
    }
}

fn create_window(
    target: &EventLoopWindowTarget<DesktopEvent>,
    context: &mut WebContext,
    url: &Url,
    icon: &Icon,
    events: EventLoopProxy<DesktopEvent>,
    key: u64,
    smoke_script: &str,
) -> Result<DesktopWindow, String> {
    let (size, minimum) = if key == MAIN_WINDOW {
        ((1440, 900), (1000, 700))
    } else {
        ((1200, 800), (800, 600))
    };
    let builder = WindowBuilder::new()
        .with_title("Hydra harness")
        .with_window_icon(Some(icon.clone()))
        .with_inner_size(LogicalSize::new(size.0, size.1))
        .with_min_inner_size(LogicalSize::new(minimum.0, minimum.1))
        .with_visible(false);
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        builder.with_taskbar_icon(Some(icon.clone()))
    };
    let window = {
        #[cfg(windows)]
        let _dpi_host =
            browser_surface::MixedDpiHosting::enter().map_err(|error| error.to_string())?;
        builder.build(target).map_err(|error| error.to_string())?
    };
    #[cfg(windows)]
    windows_identity::Identity::identify_window(&window).map_err(|error| error.to_string())?;
    let view = create_webview(&window, context, url, events, key, smoke_script)
        .map_err(|error| error.to_string())?;
    Ok(DesktopWindow {
        view,
        window,
        chrome: WindowChrome::default(),
        ready: false,
        opener: None,
        browser_bounds: None,
        workspace_id: None,
    })
}

fn session_window_url(host: Option<&Url>, value: &Value) -> Result<Url, String> {
    let mut url = host
        .cloned()
        .ok_or_else(|| "Desktop Host is unavailable".to_owned())?;
    let session = value["sessionId"]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 256 && !value.contains('\0'))
        .ok_or_else(|| "Invalid session window request".to_owned())?;
    url.query_pairs_mut().append_pair("session", session);
    Ok(url)
}

fn publish_browser_bounds(
    host: &mut Host,
    browser: &mut BrowserSurface,
    window_key: u64,
    window: &DesktopWindow,
) -> io::Result<()> {
    if let Some(bounds) = &window.browser_bounds {
        browser.assign(bounds)?;
    } else {
        browser.clear_bounds();
    }
    let mut value = browser.update(&window.window)?;
    value["windowKey"] = json!(window_key);
    host.send(json!({"type":"desktop-native-browser-present","value":value}))
}

fn close_window(
    windows: &mut DesktopWindows,
    key: u64,
    browser_window: &mut u64,
    browser: &mut BrowserSurface,
    host: &mut Host,
) {
    if key == *browser_window {
        let Some((survivor, window)) = windows
            .iter()
            .find(|(other, window)| **other != key && window.ready)
            .or_else(|| windows.iter().find(|(other, _)| **other != key))
        else {
            return;
        };
        if let Err(error) = browser.move_to(&window.window) {
            eprintln!("desktop: could not transfer the Browser panel: {error}");
            return;
        }
        *browser_window = *survivor;
        if let Err(error) = publish_browser_bounds(host, browser, *survivor, window) {
            eprintln!("desktop: {error}");
        }
    }
    if let Some(window) = windows.remove(&key) {
        if let Some((key, request_id)) = window.opener.and_then(|opener| opener.reply)
            && let Some(source) = windows.get(&key)
        {
            send_renderer(
                &source.view,
                &json!({"requestId":request_id,"error":"The session window closed before it loaded"}),
            );
        }
        if let Err(error) =
            host.send(json!({"type":"desktop-native-window-closed","windowKey":key}))
        {
            eprintln!("desktop: could not release window resources: {error}");
        }
    }
}

fn request_id(message: &Value) -> Option<&str> {
    message["requestId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 64)
}

fn create_webview(
    window: &Window,
    context: &mut WebContext,
    url: &Url,
    events: EventLoopProxy<DesktopEvent>,
    key: u64,
    smoke_script: &str,
) -> wry::Result<WebView> {
    let navigation_origin = url.origin();
    let request_origin = url.origin();
    let navigation_events = events.clone();
    let popup_events = events.clone();
    let script = format!(
        "(() => {{ if (window.top !== window || window.location.origin !== {}) return;\n{}\n;\n{}\n;\n{}\n;\n{}\n}})()",
        json!(url.origin().ascii_serialization()),
        include_str!("renderer-transport.js"),
        include_str!("../../preload.cjs"),
        include_str!("renderer-ready.js"),
        smoke_script
    );
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_url(url.as_str())
        .with_hotkeys_zoom(false)
        .with_navigation_handler(move |target| {
            if let Ok(url) = Url::parse(&target) {
                if url.origin() == navigation_origin {
                    return true;
                }
                if matches!(url.scheme(), "http" | "https") {
                    let _ = navigation_events.send_event(DesktopEvent::ExternalUrl(key, target));
                }
            }
            false
        })
        .with_new_window_req_handler(move |url, _| {
            if Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
                let _ = popup_events.send_event(DesktopEvent::ExternalUrl(key, url));
            }
            NewWindowResponse::Deny
        })
        .with_initialization_script_for_main_only(script, true)
        .with_ipc_handler(move |request| {
            if !Url::parse(&request.uri().to_string())
                .is_ok_and(|request| request.origin() == request_origin)
            {
                return;
            }
            if request.body() == "hydra-desktop:renderer-ready" {
                let _ = events.send_event(DesktopEvent::RendererReady(key));
            } else if request.body().len() <= 2 * 1024 * 1024
                && let Ok(message) = serde_json::from_str::<Value>(request.body())
            {
                let event = match message["channel"].as_str() {
                    Some("hydra-desktop:smoke-files") if key == MAIN_WINDOW => {
                        DesktopEvent::FilesSmoke(message)
                    }
                    Some("hydra-desktop:smoke-browser-result") if key == MAIN_WINDOW => {
                        DesktopEvent::BrowserSmoke(message)
                    }
                    Some("hydra-desktop:smoke-windows-result") => {
                        DesktopEvent::WindowsSmoke(message)
                    }
                    _ => DesktopEvent::RendererRequest(key, message),
                };
                let _ = events.send_event(event);
            }
        });
    #[cfg(any(windows, target_os = "macos"))]
    return builder.build(window);
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(
            window
                .default_vbox()
                .expect("Tao GTK window has a default container"),
        )
    }
}

fn handle_browser_smoke_request(
    host: &mut Host,
    view: &WebView,
    browser: &BrowserSurface,
    message: &Value,
    keyboard_smoke: bool,
) -> bool {
    let Some(id) = message["requestId"].as_str().filter(|id| id.len() <= 64) else {
        return false;
    };
    match message["channel"].as_str() {
        Some("hydra-desktop:smoke-browser-surface") => {
            let result = match browser.smoke_state() {
                Ok(mut value) => {
                    value["keyboardSmoke"] = json!(keyboard_smoke);
                    json!({"requestId":id,"value":value})
                }
                Err(error) => json!({"requestId":id,"error":error.to_string()}),
            };
            send_renderer(view, &result);
        }
        Some("hydra-desktop:smoke-browser-pointer") => {
            let result = match browser.smoke_pointer() {
                Ok(value) => json!({"requestId":id,"value":value}),
                Err(error) => json!({"requestId":id,"error":error.to_string()}),
            };
            send_renderer(view, &result);
        }
        Some(channel @ ("hydra-desktop:smoke-browser-click" | "hydra-desktop:smoke-browser-type")) if keyboard_smoke => {
            let click = channel.ends_with("click");
            let result = if click { view.focus().map_err(io::Error::other) } else { Ok(()) }
                .and_then(|()| browser.smoke_keyboard(click));
            match result {
                Ok(()) => send_renderer(view, &json!({"requestId":id,"value":true})),
                Err(error) => send_renderer(view, &json!({"requestId":id,"error":error.to_string()})),
            }
        }
        Some(
            channel @ ("hydra-desktop:smoke-browser-fixture" | "hydra-desktop:smoke-browser-agent"),
        ) => {
            let operation = if channel.ends_with("fixture") {
                "fixture"
            } else {
                "agent"
            };
            if let Err(error) = host.send(
                json!({"type":"desktop-native-browser-smoke","requestId":id,"operation":operation,"keyboard":keyboard_smoke,"payload":message["payload"]}),
            ) {
                send_renderer(view, &json!({"requestId":id,"error":error.to_string()}));
            }
        }
        _ => return false,
    }
    true
}

fn dispatch_renderer(host: &mut Host, key: u64, desktop: &DesktopWindow, message: &Value) {
    let view = &desktop.view;
    let id = request_id(message);
    let channel = message
        .get("channel")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(operation @ ("status" | "select")) =
        channel.strip_prefix("hydra-desktop:environment-")
        && let Some(id) = id
    {
        if let Err(error) = host.send(json!({"type":"desktop-native-environment","windowKey":key,"requestId":id,"operation":operation,"payload":message["payload"]})) {
            send_renderer(view, &json!({"requestId":id,"error":error.to_string()}));
        }
        return;
    }
    if let Some(operation) = channel.strip_prefix("hydra-desktop:browser-") {
        if operation == "confirm-full-cdp" {
            if let Some(id) = id {
                let allowed = native_actions::confirm_browser_cdp(&desktop.window);
                send_renderer(
                    view,
                    &json!({"requestId":id,"value":allowed}),
                );
            }
        } else if id.is_some() || operation == "theme" {
            let mut command = json!({"type":"desktop-native-browser-renderer","windowKey":key,"operation":operation,"payload":message["payload"]});
            if let Some(id) = id {
                command["requestId"] = json!(id);
            }
            if let Err(error) = host.send(command)
                && let Some(id) = id
            {
                send_renderer(view, &json!({"requestId":id,"error":error.to_string()}));
            }
        }
        return;
    }
    if channel == "hydra-desktop:panel-open"
        && let Some(id) = id
    {
        if let Some(kind @ ("browser" | "files" | "terminal" | "side-chat" | "review")) =
            message["payload"].as_str()
        {
            send_renderer(
                view,
                &json!({"event":"hydra-desktop:panel-shortcut","value":kind}),
            );
            send_renderer(view, &json!({"requestId":id,"value":true}));
        } else {
            send_renderer(
                view,
                &json!({"requestId":id,"error":"Unsupported desktop panel"}),
            );
        }
        return;
    }
    if channel == "hydra-desktop:emit-annotation" {
        send_renderer(
            view,
            &json!({"event":"hydra-desktop:browser-annotation","value":message["payload"]}),
        );
        return;
    }
    if let Some(operation) = channel.strip_prefix("hydra-desktop:terminal-") {
        if id.is_some() || matches!(operation, "write" | "resize") {
            let mut command = json!({"type":"desktop-native-terminal","windowKey":key,"operation":operation,"payload":message["payload"]});
            if let Some(id) = id {
                command["requestId"] = json!(id);
            }
            if let Err(error) = host.send(command)
                && let Some(id) = id
            {
                send_renderer(view, &json!({"requestId":id,"error":error.to_string()}));
            }
        }
        return;
    }
    let Some(id) = id else {
        return;
    };
    let result = if let Some(operation) = channel.strip_prefix("hydra-desktop:files-") {
        host.send(json!({"type":"desktop-native-file","windowKey":key,"requestId":id,"operation":operation,"payload":message["payload"]}))
    } else if channel == "hydra-desktop:open-external" {
        let result = message["payload"]["url"]
            .as_str()
            .ok_or_else(|| io::Error::other("Invalid external URL"))
            .and_then(native_actions::open_url);
        if result.is_ok() {
            send_renderer(view, &json!({"requestId":id,"value":true}));
        }
        result
    } else {
        Err(io::Error::other(
            "This operation is unavailable in the Rust Desktop preview",
        ))
    };
    if let Err(error) = result {
        send_renderer(view, &json!({"requestId":id,"error":error.to_string()}));
    }
}

fn send_renderer(view: &WebView, message: &Value) {
    if let Err(error) = view.evaluate_script(&format!("window.hydraDesktopReceive?.({message})")) {
        eprintln!("desktop: could not deliver renderer response: {error}");
    }
}

fn reply_to_host(host: &mut Host, window: Option<&Window>, message: &Value) {
    let reply = match message.get("type").and_then(Value::as_str) {
        #[cfg(windows)]
        Some("desktop-native-volume-root") => {
            let result = message["path"].as_str()
                .ok_or_else(|| io::Error::other("Invalid download volume root"))
                .and_then(native_actions::resolve_volume_root);
            match result {
                Ok(value) => json!({"type":"desktop-native-volume-root-result","requestId":message["requestId"],"value":value}),
                Err(error) => json!({"type":"desktop-native-volume-root-result","requestId":message["requestId"],"error":error.to_string()}),
            }
        }
        #[cfg(windows)]
        Some("desktop-native-reveal-download") => {
            let result = message["path"]
                .as_str()
                .filter(|path| !path.contains('\0') && path.len() <= 32_768)
                .ok_or_else(|| io::Error::other("Invalid native download path"))
                .and_then(|path| native_actions::reveal_file(Path::new(path)));
            match result {
                Ok(()) => json!({"type":"desktop-native-reveal-download-result","requestId":message["requestId"],"value":null}),
                Err(error) => json!({"type":"desktop-native-reveal-download-result","requestId":message["requestId"],"error":error.to_string()}),
            }
        }
        #[cfg(windows)]
        Some("desktop-native-autofill-crypt") => {
            let result = native_autofill::crypt(&message["operation"], &message["data"]);
            match result {
                Ok(value) => json!({"type":"desktop-native-autofill-result","requestId":message["requestId"],"value":value}),
                Err(error) => json!({"type":"desktop-native-autofill-result","requestId":message["requestId"],"error":error}),
            }
        }
        Some("hydra-native-request") => {
            let result = match message["operation"].as_str() {
                Some("pick-directory") => {
                    let dialog = rfd::FileDialog::new().set_title("Choose a workspace folder");
                    let dialog = if let Some(window) = window {
                        dialog.set_parent(window)
                    } else {
                        dialog
                    };
                    Ok(json!(dialog.pick_folder()))
                }
                Some("open-path" | "open-text") => message["path"]
                    .as_str()
                    .filter(|path| !path.contains('\0') && path.len() <= 32_768)
                    .ok_or_else(|| io::Error::other("Invalid native filesystem path"))
                    .and_then(|path| {
                        native_actions::open_path(
                            Path::new(path),
                            message["operation"] == "open-text",
                        )
                    })
                    .map(|()| Value::Null),
                _ => Err(io::Error::other("Unsupported native Host operation")),
            };
            match result {
                Ok(value) => {
                    json!({"type":"hydra-native-result","requestId":message["requestId"],"value":value})
                }
                Err(error) => {
                    json!({"type":"hydra-native-result","requestId":message["requestId"],"error":error.to_string()})
                }
            }
        }
        Some("hydra-browser-connect" | "hydra-browser-line" | "hydra-browser-disconnect") => {
            json!({"type":"desktop-native-browser-agent","frame":message})
        }
        Some("desktop-native-browser-forward") => {
            json!({"type":"desktop-native-host-forward","frame":message["frame"]})
        }
        Some("desktop-native-local-forward") => message["frame"].clone(),
        _ => return,
    };
    let reply = if message["type"] == "hydra-native-request" {
        json!({"type":"desktop-native-host-forward","frame":reply})
    } else {
        reply
    };
    if let Err(error) = host.send(reply) {
        eprintln!("desktop: could not reply to Host: {error}");
    }
}

fn desktop_icon() -> Result<Icon, Box<dyn Error>> {
    let icons = ico::IconDir::read(io::Cursor::new(include_bytes!("../../assets/hydra.ico")))?;
    let entry = icons
        .entries()
        .iter()
        .find(|entry| entry.width() == 32)
        .ok_or_else(|| io::Error::other("Hydra icon has no 32-pixel entry"))?;
    let image = entry.decode()?;
    Ok(Icon::from_rgba(
        image.rgba_data().to_vec(),
        image.width(),
        image.height(),
    )?)
}

fn required_path(
    args: &[OsString],
    flag: &str,
    name: &str,
    fallback: impl FnOnce() -> Option<PathBuf>,
) -> io::Result<PathBuf> {
    let explicit = match args.iter().position(|arg| arg == OsStr::new(flag)) {
        Some(index) => Some(
            args.get(index + 1)
                .ok_or_else(|| io::Error::other(format!("{flag} requires a file path")))?,
        ),
        None => None,
    };
    let path = explicit
        .map(PathBuf::from)
        .or_else(|| env::var_os(name).map(PathBuf::from))
        .or_else(fallback)
        .ok_or_else(|| io::Error::other(format!("{name} is missing")))?;
    if !path.is_absolute() || !path.is_file() {
        return Err(io::Error::other(format!(
            "{name} must identify an existing absolute file path"
        )));
    }
    Ok(path)
}
