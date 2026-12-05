//! Resolve an approved Chromium history entry before navigating the owning Agent tab.
use super::{agent, Browser, Page};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{cell::Cell, rc::Rc, sync::mpsc::sync_channel};
use tauri::WebviewWindow;
use webview2_com::{
    take_pwstr, HistoryChangedEventHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
};
use windows::core::{BOOL, PWSTR};
use wry::WebViewExtWindows;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    id: i32,
    current_id: i32,
    url: String,
    source_url: String,
}

fn history_target(history: &Value, backwards: bool) -> Result<Option<Target>, String> {
    let entries = history["entries"]
        .as_array()
        .ok_or("Browser history is unavailable")?;
    let current = history["currentIndex"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .filter(|index| *index < entries.len())
        .ok_or("Browser history is unavailable")?;
    let index = if backwards {
        current.checked_sub(1)
    } else {
        current
            .checked_add(1)
            .filter(|index| *index < entries.len())
    };
    let Some(index) = index else { return Ok(None) };
    let id = |entry: &Value| {
        entry["id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or("Invalid Browser history entry")
    };
    let url = |entry: &Value| {
        entry["url"]
            .as_str()
            .map(str::to_owned)
            .ok_or("Invalid Browser history entry")
    };
    Ok(Some(Target {
        id: id(&entries[index])?,
        current_id: id(&entries[current])?,
        url: url(&entries[index])?,
        source_url: url(&entries[current])?,
    }))
}

fn read(page: &Page, backwards: bool) -> Result<Option<Target>, String> {
    let core =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let history =
        agent::cdp_with_dialog(&core, "Page.getNavigationHistory", json!({}), &page.signals)?;
    history_target(&history, backwards)
}

pub(super) fn target(page: &Page, browser: &Browser, backwards: bool) -> Result<Value, String> {
    let document = page.signals.document.get();
    let target = read(page, backwards)?;
    if let Some(target) = &target {
        browser.address(&target.url).map_err(str::to_owned)?;
    }
    super::inflight::check(&page.signals)?;
    Ok(json!({"tabId":page.id,"document":document,"target":target}))
}

struct Subscription {
    core: ICoreWebView2,
    starting: Option<i64>,
    completed: Option<i64>,
    history: Option<i64>,
}
impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe {
            if let Some(token) = self.starting {
                let _ = self.core.remove_NavigationStarting(token);
            }
            if let Some(token) = self.completed {
                let _ = self.core.remove_NavigationCompleted(token);
            }
            if let Some(token) = self.history {
                let _ = self.core.remove_HistoryChanged(token);
            }
        }
    }
}

pub(super) fn navigate(
    page: &Page,
    browser: &Browser,
    window: &WebviewWindow,
    args: &Value,
    backwards: bool,
) -> Result<Value, String> {
    if args["expectedDocument"].as_u64() != Some(u64::from(page.signals.document.get())) {
        return Err("The approved Browser document changed. Observe its history again.".into());
    }
    let expected: Target = serde_json::from_value(args["historyTarget"].clone())
        .map_err(|_| "The approved Browser history entry is unavailable")?;
    if read(page, backwards)?.as_ref() != Some(&expected) {
        return Err(
            "The approved Browser history entry changed. Observe its history again.".into(),
        );
    }
    let destination = browser.address(&expected.url).map_err(str::to_owned)?;
    let core =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let mut subscription = Subscription {
        core: core.clone(),
        starting: None,
        completed: None,
        history: None,
    };
    let (send, receive) = sync_channel::<Result<bool, String>>(8);
    let started = Rc::new(Cell::new(None));
    let start_id = Rc::clone(&started);
    let start_send = send.clone();
    let expected_url = expected.url.clone();
    let mut token = 0;
    unsafe {
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut id = 0;
                args.NavigationId(&mut id)?;
                let mut address = PWSTR::null();
                args.Uri(&mut address)?;
                let address = take_pwstr(address);
                let mut cancelled = BOOL::default();
                args.Cancel(&mut cancelled)?;
                if start_id.get().is_none() && address == expected_url {
                    start_id.set(Some(id));
                }
                if cancelled.as_bool() || start_id.get() != Some(id) {
                    let _ = start_send.try_send(Err(
                        "Browser history navigation was blocked or replaced".into(),
                    ));
                }
                Ok(())
            })),
            &mut token,
        )
        .map_err(|error| error.to_string())?;
    }
    subscription.starting = Some(token);
    let completed_id = Rc::clone(&started);
    let completed_success = Rc::new(Cell::new(None));
    let completed_state = Rc::clone(&completed_success);
    let completed_send = send.clone();
    unsafe {
        core.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut id = 0;
                args.NavigationId(&mut id)?;
                if completed_id.get() != Some(id) {
                    return Ok(());
                }
                let mut successful = BOOL::default();
                args.IsSuccess(&mut successful)?;
                completed_state.set(Some(successful.as_bool()));
                let _ = completed_send.try_send(if successful.as_bool() {
                    Ok(true)
                } else {
                    Err("Browser history navigation did not complete successfully".into())
                });
                Ok(())
            })),
            &mut token,
        )
        .map_err(|error| error.to_string())?;
    }
    subscription.completed = Some(token);
    let history_send = send.clone();
    let history_started = Rc::clone(&started);
    unsafe {
        core.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                if history_started.get().is_none() {
                    let _ = history_send.try_send(Ok(false));
                }
                Ok(())
            })),
            &mut token,
        )
        .map_err(|error| error.to_string())?;
    }
    subscription.history = Some(token);
    let dialog_send = send.clone();
    page.signals.dialog.wake_on_dialog(Some(Box::new(move || {
        let _ = dialog_send.try_send(Ok(false));
    })));
    super::inflight::wake_on_revoke(
        &page.signals,
        Some(Box::new(move |error| {
            let _ = send.try_send(Err(error));
        })),
    );
    *page.signals.agent_origin.borrow_mut() = Some(destination.origin().ascii_serialization());
    let result = (|| {
        super::inflight::check(&page.signals)?;
        agent::cdp(
            &core,
            "Page.navigateToHistoryEntry",
            json!({"entryId":expected.id}),
        )?;
        let _ = webview2_com::wait_with_pump(receive).map_err(|error| error.to_string())??;
        super::inflight::check_window(window.label())?;
        if page.signals.dialog.is_pending() {
            return Ok(
                json!({"success":false,"message":"History navigation is waiting for a JavaScript dialog. Use browser_handle_dialog, then observe the page."}),
            );
        }
        if started.get().is_some() && completed_success.get() != Some(true) {
            return Err(
                "Browser history navigation has not completed. Observe the page again.".into(),
            );
        }
        let state = agent::cdp(&core, "Page.getNavigationHistory", json!({}))?;
        let entries = state["entries"]
            .as_array()
            .ok_or("Browser history is unavailable")?;
        let current = state["currentIndex"]
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| entries.get(index))
            .ok_or("Browser history is unavailable")?;
        if current["id"] != expected.id || current["url"] != expected.url {
            return Err("The browser did not commit the approved history entry".into());
        }
        Ok(
            json!({"success":true,"message":format!("Went {} to {}",if backwards {"back"} else {"forward"},expected.url)}),
        )
    })();
    super::inflight::wake_on_revoke(&page.signals, None);
    page.signals.dialog.wake_on_dialog(None);
    if result.is_err() {
        let _ = unsafe { core.Stop() };
    }
    *page.signals.agent_origin.borrow_mut() = page
        .view
        .url()
        .ok()
        .and_then(|url| tauri::Url::parse(&url).ok())
        .map(|url| url.origin().ascii_serialization());
    drop(subscription);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_real_entry_ids_without_assuming_consecutive_ids() {
        let state = json!({"currentIndex":1,"entries":[{"id":7,"url":"https://a.test/first"},{"id":21,"url":"https://b.test/second"},{"id":93,"url":"https://a.test/last"}]});
        let back = history_target(&state, true).unwrap().unwrap();
        assert_eq!(back.id, 7);
        assert_eq!(back.current_id, 21);
        assert_eq!(back.url, "https://a.test/first");
        assert_eq!(history_target(&state, false).unwrap().unwrap().id, 93);
    }
    #[test]
    fn missing_adjacent_entries_are_unavailable_and_bad_indexes_fail() {
        let state = json!({"currentIndex":0,"entries":[{"id":4,"url":"https://a.test"}]});
        assert_eq!(history_target(&state, true).unwrap(), None);
        assert_eq!(history_target(&state, false).unwrap(), None);
        assert!(history_target(&json!({"currentIndex":2,"entries":[]}), true).is_err());
    }
}
