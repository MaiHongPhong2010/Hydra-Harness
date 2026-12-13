//! Resolve Host Browser connections to the matching trusted Desktop session window.
use super::{Browser, Tabs, WINDOWS, agent, with_tabs};
use crate::{browser_pipe::{Port, Replies}, session_windows};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap};
use tauri::{AppHandle, Manager, Url, WebviewWindow};

#[derive(Clone)]
struct Connection {
    window: String,
    session: String,
    #[cfg(all(feature = "rust-host", target_arch = "x86_64"))]
    debug: crate::cef_session::DebugPolicy,
    replies: Replies,
}

thread_local! {
    static CONNECTIONS: RefCell<HashMap<String, Connection>> = RefCell::default();
}

pub(crate) fn install(app: &AppHandle, port: Port) {
    let Port { mut incoming, replies } = port;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(frame) = incoming.recv().await {
            let owner = app.clone();
            let replies = replies.clone();
            if app.run_on_main_thread(move || receive(&owner, &replies, frame)).is_err() {
                break;
            }
        }
        let _ = app.run_on_main_thread(|| {
            #[cfg(feature = "rust-host")]
            super::preview_check::close_all();
            crate::shared_texture::disconnect();
        });
    });
}

pub(super) fn send(replies: &Replies, id: &str, line: Value) {
    replies.send(json!({
        "type": "hydra-browser-line", "connectionId": id, "line": line.to_string()
    }));
}

fn close(replies: &Replies, id: &str) {
    replies.send(json!({ "type": "hydra-browser-close", "connectionId": id }));
}

pub(super) fn forget_window(label: &str) {
    CONNECTIONS.with_borrow_mut(|connections| connections.retain(|id, connection| {
        if connection.window != label {
            return true;
        }
        close(&connection.replies, id);
        false
    }));
}

#[cfg(all(feature = "rust-host", target_arch = "x86_64"))]
pub(super) fn retire(id: &str) {
    if let Some(connection) = CONNECTIONS.with_borrow_mut(|connections| connections.remove(id)) {
        close(&connection.replies, id);
    }
}

fn remove_session(tabs: &mut Tabs, session: &str) {
    #[cfg(all(feature = "rust-host", target_arch = "x86_64"))]
    if tabs.cef.as_ref().is_some_and(|pane| pane.owner == session) {
        tabs.cef.take();
    }
    tabs.agent_tabs.remove(session);
    tabs.pages.retain(|page| page.agent_session.as_deref() != Some(session));
    tabs.select_remaining();
}

#[cfg(feature = "rust-host")]
pub(super) fn reset_session(app: &AppHandle, session: &str) -> Result<(), String> {
    CONNECTIONS.with_borrow_mut(|connections| connections.retain(|id, connection| {
        if connection.session != session { return true; }
        close(&connection.replies, id);
        false
    }));
    let labels = WINDOWS.with_borrow(|windows| windows.keys().cloned().collect::<Vec<_>>());
    for label in labels {
        let Some(window) = app.get_webview_window(&label) else { continue; };
        with_tabs(&window, |tabs, _| {
            remove_session(tabs, session);
            tabs.sync_visibility(&window).map_err(|error| error.to_string())
        })?;
        window.eval("window.dispatchEvent(new Event('hydra:browser-tab-state-changed'))")
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn session_window(app: &AppHandle, session: &str) -> Option<WebviewWindow> {
    let labels = WINDOWS.with_borrow(|windows| windows.iter().filter_map(|(label, tabs)| {
        (tabs.as_ref().and_then(|tabs| tabs.session.as_deref()) == Some(session)).then(|| label.clone())
    }).collect::<Vec<_>>());
    labels.into_iter().filter_map(|label| app.get_webview_window(&label))
        .filter(|window| session_windows::trusted(window, session_windows::host_url(window.app_handle())))
        .max_by_key(|window| (window.is_focused().unwrap_or(false), window.label().starts_with("session-popout-")))
}

fn receive(app: &AppHandle, replies: &Replies, frame: Value) {
    #[cfg(feature = "rust-host")]
    if super::preview_check::receive(app, replies, &frame) {
        return;
    }
    if frame["type"].as_str().is_some_and(|kind| kind.starts_with("hydra-texture-")) {
        crate::shared_texture::receive(app, replies, frame);
        return;
    }
    let Some(id) = frame["connectionId"].as_str().filter(|value| uuid::Uuid::parse_str(value).is_ok()) else { return };
    match frame["type"].as_str() {
        Some("hydra-browser-connect") => {
            let Some(session) = frame.pointer("/settings/ownerSession").and_then(Value::as_str)
                .filter(|session| session_windows::valid_session_id(session)) else {
                close(replies, id);
                return;
            };
            let Some(window) = session_window(app, session) else {
                replies.send(json!({
                    "type": "hydra-browser-error", "connectionId": id,
                    "error": "Open the owning conversation in Hydra Desktop first."
                }));
                close(replies, id);
                return;
            };
            CONNECTIONS.with_borrow_mut(|connections| connections.insert(id.into(), Connection {
                window: window.label().into(), session: session.into(), replies: replies.clone(),
                #[cfg(all(feature = "rust-host", target_arch = "x86_64"))]
                debug: crate::cef_session::DebugPolicy {
                    scripts: frame["settings"]["debug"]["scripts"] == true,
                    full_cdp: frame["settings"]["debug"]["cdp"] == true,
                },
            }));
            send(replies, id, json!({"event":"ready"}));
        }
        Some("hydra-browser-disconnect") => {
            let connection = CONNECTIONS.with_borrow_mut(|connections| connections.remove(id));
            if let Some(connection) = connection {
                if let Some(window) = app.get_webview_window(&connection.window) {
                    let _ = with_tabs(&window, |tabs, _| {
                        remove_session(tabs, &connection.session);
                        tabs.sync_visibility(&window).map_err(|error| error.to_string())
                    });
                }
            }
            close(replies, id);
        }
        #[cfg(all(feature = "rust-host", target_arch = "x86_64"))]
        Some("hydra-browser-callback") => {
            let Some(connection) = CONNECTIONS.with_borrow(|connections| connections.get(id).cloned()) else {
                close(replies, id);
                return;
            };
            let Some(window) = app.get_webview_window(&connection.window)
                .filter(|window| session_windows::trusted(window, session_windows::host_url(app))) else {
                close(replies, id);
                return;
            };
            if window.state::<Browser>().cef_worker.is_none() {
                return;
            }
            if let Err(error) = super::cef::callback(&window, &connection.session, id, frame["message"].clone()) {
                eprintln!("CEF Browser callback: {error}");
            }
        }
        Some("hydra-browser-line") => {
            let Some(connection) = CONNECTIONS.with_borrow(|connections| connections.get(id).cloned()) else {
                close(replies, id);
                return;
            };
            let Some(call) = frame["line"].as_str().and_then(|line| serde_json::from_str::<Value>(line).ok()) else { return };
            let (Some(request), Some(method)) = (call["id"].as_u64(), call["method"].as_str()) else { return };
            let Some(window) = app.get_webview_window(&connection.window)
                .filter(|window| session_windows::trusted(window, session_windows::host_url(app)))
            else {
                CONNECTIONS.with_borrow_mut(|connections| connections.remove(id));
                close(replies, id);
                return;
            };
            #[cfg(all(feature = "rust-host", target_arch = "x86_64"))]
            if window.state::<Browser>().cef_worker.is_some() {
                if let Err(error) = super::cef::dispatch(&window, &connection.session, id, replies.clone(), call, connection.debug) {
                    send(replies, id, json!({"id":request,"ok":false,"error":error}));
                }
                return;
            }
            let result = with_tabs(&window, |tabs, browser| {
                if tabs.session.as_deref() != Some(&connection.session) {
                    return Err("Switch back to the owning conversation to use its Browser tabs".into());
                }
                let result = action(tabs, &window, browser, &connection.session, method, &call["args"]);
                tabs.sync_visibility(&window).map_err(|error| error.to_string())?;
                result
            });
            let line = match result {
                Ok(value) => json!({ "id": request, "ok": true, "result": value }),
                Err(error) => json!({ "id": request, "ok": false, "error": error }),
            };
            send(replies, id, line);
        }
        _ => {}
    }
}

fn action(tabs: &mut Tabs, window: &WebviewWindow, browser: &Browser, session: &str,
    method: &str, args: &Value) -> Result<Value, String> {
    if method == "configure_browser" {
        return Ok(Value::Null);
    }
    let owned = |page: &super::Page| page.agent_session.as_deref() == Some(session);
    if tabs.pages.iter().any(|page| owned(page) && page.signals.paused.get()) {
        return Err("The user took over this Browser. Wait for them to return control.".into());
    }
    if method == "open_new_tab" || method == "navigate" && !tabs.pages.iter().any(owned) && args["tabId"].is_null() {
        let url = args["url"].as_str().map(|address| agent_url(browser, address)).transpose()?;
        let id = tabs.add(window, browser, url, super::PageMode::Agent(session))?;
        tabs.agent_tabs.insert(session.into(), id);
        window.eval("window.dispatchEvent(new Event('hydra:open-native-browser'))")
            .map_err(|error| error.to_string())?;
        return Ok(success(if method == "open_new_tab" { "Opened a tab" } else { "Navigated" }));
    }
    let selected = tabs.agent_tabs.get(session).copied()
        .filter(|tab| tabs.pages.iter().any(|page| page.id == *tab && owned(page)))
        .or_else(|| tabs.pages.iter().find(|page| owned(page)).map(|page| page.id));
    if method == "get_browser_state" && selected.is_none() && args["tabId"].is_null() {
        return Ok(json!({
            "url": "", "title": "", "content": "", "header": "", "footer": "",
            "tabs": [], "tabId": 0, "activeTabId": 0, "settled": true, "capturedAt": agent::timestamp()
        }));
    }
    let target = args["tabId"].as_u64().map(u32::try_from).transpose().map_err(|_| "Invalid Browser tab")?
        .or(selected).ok_or("Agent Browser tab has closed")?;
    let index = tabs.index(target)?;
    let page = &tabs.pages[index];
    if !owned(page) {
        return Err("Agent Browser tab has closed".into());
    }
    let status = match method {
        "switch_to_tab" => {
            tabs.agent_tabs.insert(session.into(), target);
            tabs.active = Some(target);
            success("Selected a tab")
        }
        "close_tab" => {
            tabs.pages.remove(index);
            tabs.agent_tabs.remove(session);
            tabs.select_remaining();
            success("Closed a tab")
        }
        "get_page_identity" => json!({
            "tabId": target, "activeTabId": selected.unwrap_or(target),
            "url": page.view.url().map_err(|error| error.to_string())?,
            "title": page.signals.title.borrow().as_str(), "settled": !page.signals.loading.get()
        }),
        "get_browser_state" => {
            let snapshot = if args["metadataOnly"] == true || page.signals.loading.get() { Value::Null }
                else { agent::perform(page, "snapshot", &Value::Null)? };
            let rows = tabs.pages.iter().filter(|page| owned(page)).map(|page| {
                Ok(json!({
                    "id": page.id, "url": page.view.url()?, "title": page.signals.title.borrow().as_str(),
                    "status": if page.signals.loading.get() { "loading" } else { "complete" },
                    "active": Some(page.id) == selected,
                }))
            }).collect::<Result<Vec<_>, wry::Error>>().map_err(|error| error.to_string())?;
            json!({
                "url": page.view.url().map_err(|error| error.to_string())?,
                "title": page.signals.title.borrow().as_str(), "tabId": target, "activeTabId": selected.unwrap_or(target),
                "tabs": rows, "settled": !page.signals.loading.get(), "document": page.signals.document.get(),
                "content": snapshot["content"].as_str().unwrap_or_default(),
                "header": snapshot["text"].as_str().unwrap_or_default(), "footer": "",
                "capturedAt": agent::timestamp(),
            })
        }
        "navigate" => {
            let url = agent_url(browser, args["url"].as_str().ok_or("Enter an absolute page URL")?)?;
            *page.signals.agent_origin.borrow_mut() = Some(url.origin().ascii_serialization());
            page.signals.loading.set(true);
            if let Err(error) = page.view.load_url(url.as_str()) {
                page.signals.loading.set(false);
                return Err(error.to_string());
            }
            success("Navigated")
        }
        "click_element" | "input_text" | "fill_fields" | "scroll" => {
            if page.signals.loading.get() {
                return Err("The page is still loading. Read the page again before acting.".into());
            }
            agent::perform(page, method, args)?
        }
        "browser_screenshot" => {
            if args["fullPage"] == true || !args["clip"].is_null() {
                return Err("The Desktop Browser supports viewport captures".into());
            }
            if tabs.active != Some(target) || tabs.bounds.rect(window).map_err(|error| error.to_string())?.is_none()
                || !window.is_visible().map_err(|error| error.to_string())?
            {
                return Err("Show the Agent tab before taking a screenshot".into());
            }
            agent::screenshot(page)?
        }
        _ => return Err("This operation is unavailable in the desktop Browser".into()),
    };
    Ok(status)
}

fn success(message: &str) -> Value {
    json!({ "success": true, "message": message })
}

pub(super) fn agent_url(browser: &Browser, address: &str) -> Result<Url, String> {
    Url::parse(address).ok().filter(|url| super::allowed(url, &browser.host, browser.fixture.as_ref()))
        .ok_or_else(|| "This address cannot be opened in the embedded browser".into())
}
