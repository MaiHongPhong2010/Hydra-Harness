//! Runs the Browser panel's find and zoom commands on the visible user document.

use super::{
    Json, Reply, STATE, annotation, browser_for, devtools, http_url, json, publish_tabs, send,
    tab_controls::{self, ShortcutAction},
    user_page::UserPage,
};
use cef::sys::{MSG, cef_event_flags_t};
use cef::*;
use std::cell::{Cell, RefCell};

struct Find {
    page: UserPage,
    text: String,
    last_identifier: i32,
    pending: Option<(u64, Reply)>,
}

thread_local! {
    static SEARCH: RefCell<Option<Find>> = const { RefCell::new(None) };
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn zoom_factor(browser: &Browser) -> f64 {
    let level = browser.host().map_or(0.0, |host| host.zoom_level());
    1.2_f64.powf(level)
}

pub(super) fn zoom_percent(browser: &Browser) -> u32 {
    (zoom_factor(browser) * 100.0).round() as u32
}

pub(super) fn zoom(page: UserPage, action: &str, done: Reply) {
    let Some(browser) = browser_for(page.tab) else {
        done(Err("The Browser tab is unavailable".into()));
        return;
    };
    let current = i32::try_from(zoom_percent(&browser)).unwrap_or(100);
    let percent = match action {
        "in" => (current + 10).clamp(30, 300),
        "out" => (current - 10).clamp(30, 300),
        "reset" => 100,
        _ => {
            done(Err("Unknown page zoom command".into()));
            return;
        }
    };
    let other = STATE
        .with_borrow(|state| state.agent_tab)
        .and_then(browser_for)
        .and_then(|browser| browser.main_frame())
        .and_then(|frame| http_url(&CefString::from(&frame.url()).to_string()));
    let shared_host = other
        .is_some_and(|url| http_url(&page.url).is_some_and(|current| current.host() == url.host()));
    let isolated = STATE.with_borrow(|state| {
        state
            .tabs
            .get(&page.tab)
            .is_some_and(|tab| tab.isolated_zoom_document == Some(tab.document_instance))
    });
    if !shared_host || isolated {
        done(apply_zoom(&page, percent, false));
        return;
    }
    devtools::isolate_zoom(
        page.clone(),
        Box::new(move |result| {
            done(result.and_then(|_| apply_zoom(&page, percent, true)));
        }),
    );
}

fn apply_zoom(page: &UserPage, percent: i32, just_isolated: bool) -> Result<Json, String> {
    if !page.current() {
        return Err("The visible page changed before zoom could be applied".into());
    }
    let browser = browser_for(page.tab).ok_or("The Browser tab is unavailable")?;
    let host = browser.host().ok_or("The Browser tab is unavailable")?;
    host.set_zoom_level((f64::from(percent) / 100.0).log(1.2));
    STATE.with_borrow_mut(|state| {
        if just_isolated && let Some(tab) = state.tabs.get_mut(&page.tab) {
            tab.isolated_zoom_document = Some(tab.document_instance);
        }
        state.view_revision += 1;
    });
    annotation::cancel_if_stale();
    cancel_if_stale();
    publish_tabs();
    Ok(json!(zoom_percent(&browser)))
}

pub(super) fn cancel(tab: Option<i32>) {
    let search = SEARCH.with_borrow_mut(|search| {
        search
            .as_ref()
            .filter(|entry| tab.is_none_or(|tab| tab == entry.page.tab))?;
        search.take()
    });
    if let Some(search) = search {
        if let Some(host) = browser_for(search.page.tab).and_then(|browser| browser.host()) {
            host.stop_finding(1);
        }
        if let Some((_, done)) = search.pending {
            done(Ok(Json::Null));
        }
    }
}

pub(super) fn cancel_if_stale() {
    let stale =
        SEARCH.with_borrow(|search| search.as_ref().is_some_and(|entry| !entry.page.current()));
    if stale {
        cancel(None);
    }
}

pub(super) fn clear(tab: Option<i32>, window: Option<u64>) {
    let tab = SEARCH.with_borrow(|search| {
        search
            .as_ref()
            .filter(|entry| Some(entry.page.tab) == tab && entry.page.window == window)
            .map(|entry| entry.page.tab)
    });
    if let Some(tab) = tab {
        cancel(Some(tab));
    }
}

pub(super) fn find(page: UserPage, args: &Json, done: Reply) {
    let Some(host) = browser_for(page.tab).and_then(|browser| browser.host()) else {
        done(Err("The Browser tab is unavailable".into()));
        return;
    };
    let action = args["action"].as_str().unwrap_or_default();
    let direction = action != "previous";
    let page_match = |entry: &Find| entry.page == page;
    let (text, last_identifier) = match action {
        "search" => {
            cancel(None);
            let Some(text) = args["text"]
                .as_str()
                .filter(|text| !text.is_empty() && text.encode_utf16().count() <= 1024)
            else {
                done(Err("Enter up to 1024 characters to find".into()));
                return;
            };
            (text.to_owned(), -1)
        }
        "next" | "previous" => {
            let current = SEARCH.with_borrow(|search| {
                search
                    .as_ref()
                    .filter(|entry| page_match(entry) && entry.pending.is_none())
                    .map(|entry| (entry.text.clone(), entry.last_identifier))
            });
            let Some(current) = current else {
                done(Ok(Json::Null));
                return;
            };
            current
        }
        _ => {
            done(Err("Unknown Browser find command".into()));
            return;
        }
    };
    let ticket = NEXT.get() + 1;
    NEXT.set(ticket);
    SEARCH.replace(Some(Find {
        page,
        text: text.clone(),
        last_identifier,
        pending: Some((ticket, done)),
    }));
    if post_delayed_task(ThreadId::UI, Some(&mut FindTimeout::new(ticket)), 5000) == 0 {
        expire(ticket);
        return;
    }
    host.find(
        Some(&CefString::from(text.as_str())),
        i32::from(direction),
        0,
        1,
    );
}

fn expire(ticket: u64) {
    let pending = SEARCH.with_borrow_mut(|search| {
        let pending = &mut search.as_mut()?.pending;
        pending.as_ref().filter(|(id, _)| *id == ticket)?;
        pending.take()
    });
    if let Some((_, done)) = pending {
        cancel(None);
        done(Err("Browser find did not return results".into()));
    }
}

wrap_task! {
    struct FindTimeout { ticket: u64 }
    impl Task { fn execute(&self) { expire(self.ticket); } }
}

wrap_find_handler! {
    pub(super) struct FindHandlerImpl;
    impl FindHandler {
        fn on_find_result(&self, browser: Option<&mut Browser>, identifier: i32, count: i32, _selection: Option<&Rect>, ordinal: i32, final_update: i32) {
            if final_update == 0 { return; }
            let Some(browser) = browser else { return; };
            let done = SEARCH.with_borrow_mut(|search| {
                let current = search.as_mut().filter(|entry| entry.page.tab == browser.identifier() && entry.page.current() && entry.last_identifier < identifier)?;
                current.last_identifier = identifier;
                current.pending.take().map(|(_, done)| done)
            });
            if let Some(done) = done { done(Ok(json!({"count":count.max(0),"ordinal":ordinal.max(0)}))); }
        }
    }
}

wrap_keyboard_handler! {
    pub(super) struct Keys;
    impl KeyboardHandler {
        fn on_pre_key_event(&self, browser: Option<&mut Browser>, event: Option<&KeyEvent>, os_event: Option<&mut MSG>, _shortcut: Option<&mut i32>) -> i32 {
            let Some((browser, event)) = browser.zip(event) else { return 0; };
            let ctrl = cef_event_flags_t::CEF_EVENTFLAG_CONTROL_DOWN.0 as u32;
            let alt = cef_event_flags_t::CEF_EVENTFLAG_ALT_DOWN.0 as u32;
            let shift = cef_event_flags_t::CEF_EVENTFLAG_SHIFT_DOWN.0 as u32;
            if event.type_ != KeyEventType::RAWKEYDOWN || event.modifiers & alt != 0 {
                return 0;
            }
            let tools = (event.windows_key_code == 0x7b && event.modifiers & (ctrl | shift) == 0)
                || (event.windows_key_code == 0x49 && event.modifiers & (ctrl | shift) == (ctrl | shift));
            if tools {
                let Some(page) = UserPage::for_tab(browser.identifier()) else { return 0; };
                if event.modifiers & cef_event_flags_t::CEF_EVENTFLAG_IS_REPEAT.0 as u32 == 0 {
                    super::devtools::menu_command(page, None);
                }
                return 1;
            }
            let controlled = event.modifiers & ctrl != 0;
            let shifted = event.modifiers & shift != 0;
            if event.windows_key_code == 0x74 || (controlled && event.windows_key_code == 0x52) {
                if os_event.is_none() { return 0; }
                let repeat = event.modifiers & cef_event_flags_t::CEF_EVENTFLAG_IS_REPEAT.0 as u32 != 0;
                let _ = tab_controls::shortcut(browser.identifier(), ShortcutAction::Reload { ignore_cache: shifted }, repeat);
                return 1;
            }
            if !controlled { return 0; }
            let tab_shortcut = match event.windows_key_code {
                0x54 if !shifted => Some(ShortcutAction::Open),
                0x57 if !shifted => Some(ShortcutAction::Close),
                0x4c if os_event.is_some() && !shifted => Some(ShortcutAction::Address),
                0x48 if os_event.is_some() && !shifted => Some(ShortcutAction::History),
                0x4a if os_event.is_some() && !shifted => Some(ShortcutAction::Downloads),
                0x09 if os_event.is_some() => Some(if shifted {
                    ShortcutAction::Previous
                } else {
                    ShortcutAction::Next
                }),
                code @ 0x31..=0x39 if os_event.is_some() && !shifted => {
                    Some(ShortcutAction::Select((code - 0x31) as usize))
                }
                _ => None,
            };
            if let Some(action) = tab_shortcut {
                let repeat = event.modifiers & cef_event_flags_t::CEF_EVENTFLAG_IS_REPEAT.0 as u32 != 0;
                return i32::from(tab_controls::shortcut(browser.identifier(), action, repeat));
            }
            let action = match event.windows_key_code {
                0x44 => "bookmark",
                0x46 => "find",
                0x50 => "print",
                0x55 => "source",
                0xbb | 0x6b => "in",
                0xbd | 0x6d => "out",
                0x30 | 0x60 => "reset",
                _ => return 0,
            };
            let page = if action == "find" { UserPage::find_tab(browser.identifier()) } else { UserPage::for_tab(browser.identifier()) };
            let Some(page) = page else { return 0; };
            if action == "bookmark" {
                if event.modifiers & cef_event_flags_t::CEF_EVENTFLAG_IS_REPEAT.0 as u32 == 0 {
                    send(json!({"type":"event","event":"hydra-desktop:cef-toggle-bookmark","value":{"windowKey":page.window,"tabId":page.tab,"url":page.url}}));
                }
            } else if matches!(action, "print" | "source") {
                if event.modifiers & cef_event_flags_t::CEF_EVENTFLAG_IS_REPEAT.0 as u32 == 0 {
                    let command = if action == "print" { super::document_tools::PRINT } else { super::document_tools::VIEW_SOURCE };
                    super::document_tools::menu_command(page, command);
                }
            } else if action == "find" {
                send(json!({"type":"event","event":"hydra-desktop:cef-show-find","value":{"windowKey":page.window,"tabId":page.tab}}));
            } else {
                let tab = page.tab;
                let window = page.window;
                zoom(page, action, Box::new(move |result| {
                    if let Err(message) = result {
                        send(json!({"type":"event","event":"hydra-desktop:cef-page-error","value":{"windowKey":window,"tabId":tab,"message":message}}));
                    }
                }));
            }
            1
        }
    }
}
