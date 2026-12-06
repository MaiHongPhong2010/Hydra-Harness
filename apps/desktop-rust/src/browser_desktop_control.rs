//! Resolve Host Browser connections to the matching trusted Desktop session window.
use super::{Browser, Tabs, WINDOWS, agent, with_tabs};
use crate::{browser_pipe::{Port, Replies}, session_windows};
use serde_json::{Value, json};
use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc};
use tauri::{AppHandle, Manager, Url, WebviewWindow};

#[path = "browser_connection_cleanup.rs"]
mod cleanup;
#[path = "browser_action_dispatch.rs"]
mod dispatch;
#[path = "browser_agent_selection.rs"]
mod selection;

#[derive(Clone)]
struct Connection {
    window: String,
    session: String,
    replies: Replies,
    control_revision: Rc<Cell<u64>>,
    uploads: Rc<Cell<bool>>,
    diagnostics: Rc<agent::diagnostics::Policy>,
    downloads: Rc<super::download_permissions::State>,
}

thread_local! {
    static CONNECTIONS: RefCell<HashMap<String, Connection>> = RefCell::default();
}

pub(crate) fn install(app: &AppHandle, port: Port) -> std::io::Result<()> {
    dispatch::initialize(app)?;
    let Port { mut incoming, replies } = port;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(frame) = incoming.recv().await {
            let owner = app.clone();
            let replies = replies.clone();
            if app.run_on_main_thread(move || {
                let on_failure = owner.clone();
                if let Err(error) = dispatch::post(move || receive(&owner, &replies, frame)) {
                    eprintln!("hydra desktop: could not schedule Browser work: {error}");
                    on_failure.exit(1);
                }
            }).is_err() {
                break;
            }
        }
    });
    Ok(())
}

pub(crate) fn shutdown() {
    dispatch::close();
}

fn send(replies: &Replies, id: &str, line: Value) {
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
        connection.uploads.set(false);
        connection.diagnostics.close();
        connection.downloads.close();
        close(&connection.replies, id);
        false
    }));
}

fn remove_session(tabs: &mut Tabs, session: &str) {
    tabs.agent_tabs.remove(session);
    tabs.agent_profiles.remove(session);
    tabs.pages.retain(|page| page.agent_session.as_deref() != Some(session));
    tabs.select_remaining();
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
            if let Some(existing) = CONNECTIONS.with_borrow_mut(|connections| connections.remove(id)) {
                super::inflight::disconnect(&existing.window,&existing.session,id);
                existing.uploads.set(false);
                existing.diagnostics.close();
                existing.downloads.close();
                close(replies, id);
                return;
            }
            let siblings = CONNECTIONS.with_borrow(|connections| connections.values().filter(|connection|
                connection.window == window.label() && connection.session == session)
                .map(|connection| Rc::clone(&connection.downloads)).collect::<Vec<_>>());
            for sibling in siblings { sibling.cancel(None); }
            CONNECTIONS.with_borrow_mut(|connections| connections.insert(id.into(), Connection {
                window: window.label().into(), session: session.into(), replies: replies.clone(),
                control_revision: Rc::new(Cell::new(0)),
                uploads: Rc::new(Cell::new(uploads_allowed(&frame["settings"]))),
                diagnostics: Rc::new(agent::diagnostics::Policy::new(&frame["settings"])),
                downloads: super::download_permissions::State::new(replies.clone(), id, window.label(), session, &frame["settings"]),
            }));
            send(replies, id, json!({"event":"ready","capabilities":{"agentDrops":true,"agentCoordinateClicks":true,"agentViewportResize":true,"agentNetworkObservation":true,"agentNetworkBodyReads":true,"agentControlRevision":true}}));
        }
        Some("hydra-browser-disconnect") => {
            let connection = CONNECTIONS.with_borrow_mut(|connections| connections.remove(id));
            if let Some(connection) = connection {
                super::inflight::disconnect(&connection.window,&connection.session,id);
                connection.uploads.set(false);
                connection.diagnostics.close();
                connection.downloads.close();
                if let Some(window) = app.get_webview_window(&connection.window) {
                    let label=window.label().to_owned();
                    let action:Box<dyn FnOnce()>=Box::new(move || {
                        let _ = with_tabs(&window, |tabs, _| {
                            cleanup::remove_if_unowned(window.label(), &connection.session,
                                |window, session| CONNECTIONS.with_borrow(|connections| connections.values()
                                    .any(|connection| connection.window == window && connection.session == session)),
                                || {
                                    remove_session(tabs, &connection.session);
                                    tabs.sync_visibility(&window).map_err(|error| error.to_string())
                                }).unwrap_or(Ok(()))
                        });
                    });
                    if let Err(action)=super::inflight::defer(&label,action) {action();}
                }
            }
            close(replies, id);
        }
        Some("hydra-browser-line") => {
            let Some(connection) = CONNECTIONS.with_borrow(|connections| connections.get(id).cloned()) else {
                close(replies, id);
                return;
            };
            let Some(call) = frame["line"].as_str().and_then(|line| serde_json::from_str::<Value>(line).ok()) else { return };
            match call["method"].as_str() {
                Some("browser_permission_response") => { connection.downloads.respond(&call["args"]); return; }
                Some("cancel_browser_call") => {
                    super::inflight::cancel(&connection.window,&connection.session,id,call.pointer("/args/id").and_then(Value::as_u64));
                    connection.downloads.cancel(None);
                    if let Some(request) = call["id"].as_u64() {
                        send(replies, id, json!({"id":request,"ok":true,"result":Value::Null}));
                    }
                    return;
                }
                _ => {}
            }
            let (Some(request), Some(method)) = (call["id"].as_u64(), call["method"].as_str()) else { return };
            let Some(window) = app.get_webview_window(&connection.window)
                .filter(|window| session_windows::trusted(window, session_windows::host_url(app)))
            else {
                super::inflight::disconnect(&connection.window,&connection.session,id);
                CONNECTIONS.with_borrow_mut(|connections| connections.remove(id));
                connection.diagnostics.close();
                connection.downloads.close();
                close(replies, id);
                return;
            };
            if method == "configure_browser" {
                connection.uploads.set(uploads_allowed(&call["args"]));
                connection.diagnostics.configure(&call["args"]);
                connection.downloads.configure(&call["args"]);
                send(replies, id, json!({"id":request,"ok":true,"result":Value::Null}));
                return;
            }
            let mut reveal = false;
            let mut changed = false;
            let result = with_tabs(&window, |tabs, browser| {
                if tabs.session.as_deref() != Some(&connection.session) {
                    return Err("Switch back to the owning conversation to use its Browser tabs".into());
                }
                if let Some(revision) = call.get("browserControlRevision") {
                    if revision.as_u64() != Some(connection.control_revision.get()) {
                        return Err(super::inflight::TAKEOVER_MESSAGE.into());
                    }
                }
                if method == "check_browser_control" {
                    ensure_control(tabs, &connection.session)?;
                    return Ok(Value::Null);
                }
                let before = (tabs.pages.len(),tabs.active,tabs.agent_tabs.get(&connection.session).copied());
                let result = action(tabs, &window, browser, &connection.session, &connection.uploads, &connection.diagnostics, id, request, method, &call["args"], &mut reveal);
                changed = before != (tabs.pages.len(),tabs.active,tabs.agent_tabs.get(&connection.session).copied());
                if before.1 != tabs.active { tabs.cancel_stale_annotation(); }
                tabs.sync_visibility(&window).map_err(|error| error.to_string())?;
                result
            });
            if changed || reveal {
                // Renderer state reads must see the restored native inventory, including deferred user requests.
                let script = if reveal { "window.dispatchEvent(new Event('hydra:browser-tab-state-changed'));window.dispatchEvent(new Event('hydra:open-native-browser'));" }
                    else { "window.dispatchEvent(new Event('hydra:browser-tab-state-changed'));" };
                if let Err(error) = window.eval(script) { eprintln!("hydra desktop: could not refresh Agent Browser tabs: {error}"); }
            }
            let line = match result {
                Ok(value) => json!({ "id": request, "ok": true, "result": value }),
                Err(error) => json!({ "id": request, "ok": false, "error": error }),
            };
            send(replies, id, line);
        }
        _ => {}
    }
}

fn uploads_allowed(settings: &Value) -> bool {
    matches!(settings["uploadPolicy"].as_str(), Some("allow" | "ask"))
}

fn ensure_control(tabs: &Tabs, session: &str) -> Result<(), String> {
    if tabs.pages.iter().any(|page| page.agent_session.as_deref() == Some(session) && page.signals.paused.get()) {
        return Err(super::inflight::TAKEOVER_MESSAGE.into());
    }
    Ok(())
}

fn action(tabs: &mut Tabs, window: &WebviewWindow, browser: &Browser, session: &str, uploads: &Cell<bool>, diagnostics: &agent::diagnostics::Policy, connection:&str,call:u64,
    method: &str, args: &Value, reveal: &mut bool) -> Result<Value, String> {
    ensure_control(tabs, session)?;
    let owned = |page: &super::Page| page.agent_session.as_deref() == Some(session);
    if method == "search_browser_history" {
        let query = args["query"].as_str().ok_or("Invalid Browser history query")?;
        let limit = args["limit"].as_u64().and_then(|value| usize::try_from(value).ok())
            .ok_or("Invalid Browser history limit")?;
        return browser.visits.search(query, limit).map_err(|error| error.to_string());
    }
    if method == "open_new_tab" || method == "navigate" && !tabs.pages.iter().any(owned) && args["tabId"].is_null() {
        let url = args["url"].as_str().map(|address| agent_url(browser, address)).transpose()?;
        let previous = tabs.active;
        let has_agent = tabs.pages.iter().any(owned);
        let personal = personal_selected(tabs);
        let background_bounds = if has_agent && personal {
            match tabs.bounds.rect(window).map_err(|error|error.to_string())? {
                Some(rect) => Some(rect),
                None => tabs.pages.iter().find(|page|owned(page)).map(|page|page.view.bounds())
                    .transpose().map_err(|error|error.to_string())?,
            }
        } else { None };
        let id = tabs.add(window, browser, url, Some(session))?;
        if let Some(bounds) = background_bounds {
            // A tab that has never been visible still needs a viewport for background page actions.
            let resize = tabs.view(id).map_err(str::to_owned)
                .and_then(|view| view.set_bounds(bounds).map_err(|error| error.to_string()));
            if let Err(error) = resize {
                tabs.pages.pop();
                tabs.active = previous;
                return Err(error);
            }
        }
        tabs.active = selection::visible_after_select(previous,has_agent,personal,id);
        tabs.agent_tabs.insert(session.into(), id);
        *reveal = tabs.active == Some(id);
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
    let diagnostic = matches!(method, "get_cdp_target" | "cdp_command" | "cdp_read_events")
        .then(|| agent::diagnostics::Request::parse(method, args)).transpose()?;
    let target = if let Some(request) = &diagnostic { request.tab() }
        else { args["tabId"].as_u64().map(u32::try_from).transpose().map_err(|_| "Invalid Browser tab")? }
        .or(selected).ok_or("Agent Browser tab has closed")?;
    let index = tabs.index(target)?;
    let page = &tabs.pages[index];
    if !owned(page) {
        return Err("Agent Browser tab has closed".into());
    }
    super::inflight::bind(window.label(),session,connection,call,target,Rc::clone(&page.signals))?;
    let current_address = page.view.url().map_err(|error| error.to_string())?;
    let current_url = Url::parse(&current_address).map_err(|error| error.to_string())?;
    if !matches!(method, "navigate" | "close_tab") && !browser.site_allowed(&current_url) {
        return Err("The site is blocked in Browser settings".into());
    }
    if page.signals.dialog.is_pending() && !matches!(method,
        "get_browser_state" | "get_page_identity" | "handle_dialog" | "navigate" | "close_tab" | "switch_to_tab") {
        return Err("Handle the pending JavaScript dialog before another page action".into());
    }
    if let Some(request) = diagnostic {
        return agent::diagnostics::perform(page, browser, diagnostics, request);
    }
    let status = match method {
        "get_history_target" => {
            let backwards=match args["direction"].as_str() {Some("back")=>true,Some("forward")=>false,_=>return Err("Choose Back or Forward".into())};
            super::agent_history::target(page,browser,backwards)?
        }
        "back" | "forward" => super::agent_history::navigate(page,browser,window,args,method=="back")?,
        "handle_dialog" => agent::viewport::handle_dialog(page, window, args)?,
        "get_upload_target" => {
            if !uploads.get() {
                return Err("Uploads are unavailable or blocked in Browser settings".into());
            }
            let url = agent_url(browser, &page.view.url().map_err(|error| error.to_string())?)?;
            if page.signals.loading.get() {
                return Err("The page is still loading. Observe the upload input again.".into());
            }
            let revision = page.signals.control_revision.get();
            if revision == u32::MAX {
                return Err("Open a new Agent tab before uploading a file".into());
            }
            json!({"origin":url.origin().ascii_serialization(),"tabId":target,"document":page.signals.document.get(),"controlRevision":revision})
        }
        "get_drop_target" => agent::drop_action::target(page, browser, uploads, args)?,
        "drop" => {
            let wsl = window.try_state::<crate::wsl_host::Environment>();
            agent::drop_action::perform(page, browser, uploads, args, wsl.as_deref())?
        }
        "upload_file" => {
            if !uploads.get() {
                return Err("Uploads are unavailable or blocked in Browser settings".into());
            }
            let wsl = window.try_state::<crate::wsl_host::Environment>();
            super::upload::perform(page, target, uploads, args, wsl.as_deref(), &browser.profile)?
        }
        "switch_to_tab" => {
            let visible = selection::visible_after_select(tabs.active,true,personal_selected(tabs),target);
            tabs.agent_tabs.insert(session.into(), target);
            tabs.active = visible;
            success("Selected a tab")
        }
        "close_tab" => {
            tabs.downloads.cancel(Some(target));
            tabs.pages.remove(index);
            if let Some(retained) = selection::logical_after_close(selected,target) { tabs.agent_tabs.insert(session.into(),retained); }
            else { tabs.agent_tabs.remove(session); }
            tabs.select_remaining();
            success("Closed a tab")
        }
        "get_page_identity" => json!({
            "tabId": target, "activeTabId": selected.unwrap_or(target),
            "url": page.view.url().map_err(|error| error.to_string())?,
            "title": page.signals.title.borrow().as_str(), "settled": !page.signals.loading.get() && !page.signals.dialog.is_pending()
        }),
        "get_browser_state" => {
            if args.get("bodyPermit").is_some() {
                if page.signals.loading.get() || page.signals.dialog.is_pending() {return Err("The network body document is unsettled".into());}
                page.signals.network.borrow().check_body_receipt(connection,target,page.signals.document.get(),
                    page.signals.control_revision.get(),&current_url.origin().ascii_serialization(),args)?;
            }
            let metadata_only = args["metadataOnly"] == true;
            let wait_for_document = !metadata_only && args["waitForReady"] == true;
            let loading = page.signals.loading.get();
            let document = page.signals.document.get();
            let snapshot = if metadata_only || page.signals.load_failed.get() || page.signals.dialog.is_pending() || (wait_for_document && loading) {
                Ok(Value::Null)
            } else {
                agent::perform(page, window, "snapshot", &Value::Null, None, None)
            };
            let dialog = super::dialog::summary(page)?;
            let address = page.view.url().map_err(|error| error.to_string())?;
            let document_pending = wait_for_document && dialog.is_none()
                && (loading || page.signals.loading.get() || document != page.signals.document.get()
                    || current_address != address);
            let snapshot = if document_pending {
                super::inflight::guard(&page.signals)?.check_control()?;
                Value::Null
            } else {
                snapshot?
            };
            let notice = CONNECTIONS.with_borrow(|connections| connections.get(connection)
                .filter(|connection| connection.window == window.label() && connection.session == session)
                .and_then(|connection| connection.downloads.observation(target, page.signals.document.get())));
            let footer = super::download_observation::footer(dialog.clone(), notice);
            let rows = tabs.pages.iter().filter(|page| owned(page)).map(|page| {
                Ok(json!({
                    "id": page.id, "url": page.view.url()?, "title": page.signals.title.borrow().as_str(),
                    "status": if page.signals.loading.get() { "loading" } else { "complete" },
                    "active": Some(page.id) == selected,
                    "panelSelected": tabs.active == Some(page.id),
                }))
            }).collect::<Result<Vec<_>, wry::Error>>().map_err(|error| error.to_string())?;
            let header = if !page.signals.loading.get() && page.signals.load_failed.get() {
                super::navigation::FAILED_PAGE
            } else {
                snapshot["text"].as_str().unwrap_or_default()
            };
            let mut state = json!({
                "url": address,
                "title": page.signals.title.borrow().as_str(), "tabId": target, "activeTabId": selected.unwrap_or(target),
                "tabs": rows, "settled": !document_pending && !page.signals.loading.get() && dialog.is_none(),
                "content": snapshot["content"].as_str().unwrap_or_default(),
                "header": header, "footer": footer,
                "capturedAt": agent::timestamp(),
            });
            if document_pending { state["documentPending"] = json!(true); }
            if args.get("bodyPermit").is_some() {
                super::agent_network::read_fixture::wait_body(page,browser)?;
                super::inflight::check(&page.signals)?;
                if page.signals.loading.get() || page.signals.dialog.is_pending() {return Err("The network body document is unsettled".into());}
                let live = Url::parse(&page.view.url().map_err(|error|error.to_string())?).map_err(|error|error.to_string())?;
                page.signals.network.borrow_mut().confirm_body(connection,target,page.signals.document.get(),
                    page.signals.control_revision.get(),&live.origin().ascii_serialization(),args)?;
            }
            state
        }
        "navigate" => {
            let url = agent_url(browser, args["url"].as_str().ok_or("Enter an absolute page URL")?)?;
            page.signals.dialog.cancel();
            *page.signals.agent_origin.borrow_mut() = Some(url.origin().ascii_serialization());
            load_agent_url(&page.view, &page.signals, &url)?;
            success("Navigated")
        }
        "click_element" | "click_at" | "input_text" | "fill_fields" | "scroll" | "scroll_horizontally"
        | "hover_element" | "press" | "select_option" | "select_text" | "find_element" | "find_frame_element" | "drag_element" => {
            if page.signals.loading.get() {
                return Err("The page is still loading. Read the page again before acting.".into());
            }
            if page.signals.load_failed.get() { return Err(super::navigation::FAILED_PAGE.into()); }
            let fixture = browser.fixture.as_ref().filter(|_| method == "click_at"
                && std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("agent-coordinate"));
            agent::perform(page, window, method, args, fixture,
                Some(agent::cross_frame::Authorization { browser, connection }))?
        }
        "console_messages" => {
            if page.agent_console.is_none() {
                return Err("Console diagnostics are unavailable in this tab".into());
            }
            let level = args["level"].as_str().ok_or("Invalid Browser console level")?;
            agent::console_messages(page, level)?
        }
        "network_requests" | "network_request" | "get_network_body_target" => {
            if page.agent_network.is_none() {return Err("Network observation is unavailable in this tab".into());}
            super::agent_network::read(page,browser,connection,method,args)?
        }
        "browser_screenshot" => agent::screenshot(page, window, target, args)?,
        "resize" => {
            if page.signals.loading.get() { return Err("The page is still loading. Read the page again before resizing.".into()); }
            agent::viewport::resize(page, window, args)?
        }
        _ => return Err("This operation is unavailable in the desktop Browser".into()),
    };
    super::popup::drain_agent(tabs, window, browser, session, target, status)
}

fn success(message: &str) -> Value {
    json!({ "success": true, "message": message })
}

fn personal_selected(tabs: &Tabs) -> bool {
    tabs.pages.iter().any(|page|Some(page.id) == tabs.active && page.agent_session.is_none())
}

fn agent_url(browser: &Browser, address: &str) -> Result<Url, String> {
    Url::parse(address).ok().filter(|url|browser.destination_allowed(url))
        .ok_or_else(|| "This address cannot be opened in the embedded browser".into())
}

pub(super) fn load_agent_url(view: &wry::WebView, signals: &super::Signals, url: &Url) -> Result<(), String> {
    let current = view.url().map_err(|error| error.to_string())?;
    let was_loading = signals.loading.get();
    // Opening another document returns before WebView2 delivers ContentLoading.
    if signals.load_failed.get() || current.split('#').next() != url.as_str().split('#').next() {
        signals.loading.set(true);
    }
    view.load_url(url.as_str()).map_err(|error| {
        signals.loading.set(was_loading);
        error.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uploads_require_an_explicit_host_policy() {
        assert!(!uploads_allowed(&Value::Null));
        assert!(!uploads_allowed(&json!({})));
        assert!(!uploads_allowed(&json!({"uploadPolicy":"block"})));
        assert!(!uploads_allowed(&json!({"uploadPolicy":"unsupported"})));
        assert!(uploads_allowed(&json!({"uploadPolicy":"ask"})));
        assert!(uploads_allowed(&json!({"uploadPolicy":"allow"})));
    }
}

/// Bind a page only when one exact live Host connection owns its chat in this window.
pub(super) fn download_owner(window: &str, session: &str, tab: u32, ui: &Rc<super::downloads::Ui>) -> Option<super::download_permissions::Owner> {
    CONNECTIONS.with_borrow(|connections| {
        let mut owners = connections.values().filter(|connection| connection.window == window && connection.session == session);
        let owner = owners.next()?;
        if owners.next().is_some() { return None; }
        Some(owner.downloads.owner(tab, ui))
    })
}

pub(super) fn download_connection_current(state: &Rc<super::download_permissions::State>) -> bool {
    CONNECTIONS.with_borrow(|connections| connections.values().filter(|connection|
        connection.window == state.window && connection.session == state.session).count() == 1
        && connections.get(&state.id).is_some_and(|connection| connection.window == state.window
            && connection.session == state.session && Rc::ptr_eq(&connection.downloads, state)))
}

pub(super) fn cancel_download_permissions(ui: &super::downloads::Ui, tab: Option<u32>, forget: bool) {
    let states = CONNECTIONS.with_borrow(|connections| connections.values().map(|connection| Rc::clone(&connection.downloads)).collect::<Vec<_>>());
    for state in states { state.cancel_ui(ui, tab, forget); }
}

pub(super) fn cancel_session_downloads(window: &str, session: &str) {
    let states = CONNECTIONS.with_borrow(|connections| connections.values().filter(|connection|
        connection.window == window && connection.session == session).map(|connection| Rc::clone(&connection.downloads)).collect::<Vec<_>>());
    for state in states { state.cancel(None); }
}

pub(super) fn revoke_session_control(window: &str, session: &str) {
    CONNECTIONS.with_borrow(|connections| {
        for (id, connection) in connections.iter().filter(|(_, connection)|
            connection.window == window && connection.session == session)
        {
            let revision = connection.control_revision.get() + 1;
            connection.control_revision.set(revision);
            send(&connection.replies, id, json!({"event":"browser:control-revoked","result":revision}));
        }
    });
}
