//! Associates each detached developer window with its user-controlled Browser tab.

use super::{STATE, browser_for, finish_close, profile_data, publish_tabs, user_page::UserPage};
use cef::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ptr,
};

pub(super) const INSPECT: i32 = 27_304;
type Handoff = Box<dyn FnOnce(Result<(), String>)>;

struct Window {
    token: u64,
    popup: Option<Browser>,
    closing: bool,
    handoff: Option<Handoff>,
}

thread_local! {
    static WINDOWS: RefCell<BTreeMap<i32, Window>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn active() -> bool {
    WINDOWS.with_borrow(|windows| !windows.is_empty())
}

pub(super) fn tracked(tab: i32) -> bool {
    WINDOWS.with_borrow(|windows| windows.contains_key(&tab))
}

pub(super) fn shown(tab: i32) -> bool {
    WINDOWS.with_borrow(|windows| {
        windows
            .get(&tab)
            .is_some_and(|window| window.popup.is_some() && !window.closing)
    })
}

pub(super) fn toggle(page: UserPage) -> Result<(), String> {
    if !page.current() {
        return Err("The page changed before opening Developer Tools".into());
    }
    if tracked(page.tab) {
        close_tab(page.tab);
        Ok(())
    } else {
        show(page, None)
    }
}

pub(super) fn inspect(page: UserPage, point: Point) -> Result<(), String> {
    show(page, Some(point))
}

fn show(page: UserPage, point: Option<Point>) -> Result<(), String> {
    if !page.current() {
        return Err("The page changed before opening Developer Tools".into());
    }
    let tab = page.tab;
    let host = browser_for(tab)
        .and_then(|browser| browser.host())
        .ok_or("The Browser tab is unavailable")?;
    if tracked(tab) {
        if !shown(tab) {
            return Err("Developer Tools are changing windows".into());
        }
        host.show_dev_tools(
            None,
            None,
            Some(&BrowserSettings::default()),
            point.as_ref(),
        );
        return Ok(());
    }
    let token = NEXT.get() + 1;
    NEXT.set(token);
    WINDOWS.with_borrow_mut(|windows| {
        windows.insert(
            tab,
            Window {
                token,
                popup: None,
                closing: false,
                handoff: None,
            },
        );
    });
    let info = WindowInfo::default().set_as_popup(sys::HWND(ptr::null_mut()), "Developer Tools");
    host.show_dev_tools(
        Some(&info),
        Some(&mut ToolsClient::new(tab, token)),
        Some(&BrowserSettings::default()),
        point.as_ref(),
    );
    if host.has_dev_tools() == 0 && !shown(tab) {
        WINDOWS.with_borrow_mut(|windows| windows.remove(&tab));
        return Err("CEF could not open Developer Tools".into());
    }
    Ok(())
}

pub(super) fn menu_command(page: UserPage, point: Option<Point>) {
    let tab = page.tab;
    let window = page.window;
    let result = if let Some(point) = point {
        inspect(page, point)
    } else {
        toggle(page)
    };
    if let Err(message) = result {
        super::send(
            super::json!({"type":"event","event":"hydra-desktop:cef-page-error","value":{"windowKey":window,"tabId":tab,"message":message}}),
        );
    }
}

pub(super) fn close_tab(tab: i32) {
    let popup = WINDOWS.with_borrow_mut(|windows| {
        let window = windows.get_mut(&tab)?;
        if window.closing {
            return None;
        }
        window.closing = true;
        Some(window.popup.clone())
    });
    match popup {
        Some(Some(popup)) => {
            if let Some(host) = popup.host() {
                host.close_browser(1);
            }
        }
        Some(None) => {
            if let Some(host) = browser_for(tab).and_then(|browser| browser.host()) {
                host.close_dev_tools();
            }
        }
        None => return,
    }
    publish_tabs();
}

pub(super) fn close_all() {
    let tabs = WINDOWS.with_borrow(|windows| windows.keys().copied().collect::<Vec<_>>());
    for tab in tabs {
        close_tab(tab);
    }
}

pub(super) fn close_for_agent(tab: i32, handoff: Handoff) {
    let mut handoff = Some(handoff);
    let token = WINDOWS.with_borrow_mut(|windows| {
        let window = windows.get_mut(&tab)?;
        if window.handoff.is_some() {
            return None;
        }
        window.handoff = handoff.take();
        Some(window.token)
    });
    let Some(token) = token else {
        if let Some(handoff) = handoff {
            handoff(Err("Developer Tools already have a pending handoff".into()));
        }
        return;
    };
    if post_delayed_task(
        ThreadId::UI,
        Some(&mut HandoffTimeout::new(tab, token)),
        5_000,
    ) == 0
    {
        expire(tab, token);
    }
    close_tab(tab);
}

pub(super) fn cancel_handoffs(tab: Option<i32>, reason: &str) {
    let canceled = WINDOWS.with_borrow_mut(|windows| {
        windows
            .iter_mut()
            .filter(|(id, _)| tab.is_none_or(|tab| tab == **id))
            .filter_map(|(_, window)| window.handoff.take())
            .collect::<Vec<_>>()
    });
    for handoff in canceled {
        handoff(Err(reason.into()));
    }
}

fn expire(tab: i32, token: u64) {
    let handoff = WINDOWS.with_borrow_mut(|windows| {
        windows
            .get_mut(&tab)
            .filter(|window| window.token == token)
            .and_then(|window| window.handoff.take())
    });
    if let Some(handoff) = handoff {
        handoff(Err("Developer Tools did not close".into()));
    }
}

fn window_closed(tab: i32, token: u64) {
    let window = WINDOWS.with_borrow_mut(|windows| {
        windows.get(&tab).filter(|window| window.token == token)?;
        windows.remove(&tab)
    });
    let Some(window) = window else {
        return;
    };
    publish_tabs();
    if let Some(handoff) = window.handoff {
        handoff(Ok(()));
    }
    if !active()
        && STATE.with_borrow(|state| state.closing && state.tabs.is_empty())
        && !profile_data::active()
    {
        finish_close();
    }
}

wrap_client! {
    struct ToolsClient { tab: i32, token: u64 }
    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(ToolsWindow::new(self.tab, self.token)) }
    }
}

wrap_life_span_handler! {
    struct ToolsWindow { tab: i32, token: u64 }
    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return; };
            let close = WINDOWS.with_borrow_mut(|windows| {
                let Some(window) = windows.get_mut(&self.tab).filter(|window| window.token == self.token) else { return true; };
                window.popup = Some(browser.clone());
                window.closing
            });
            if close && let Some(host) = browser.host() { host.close_browser(1); }
            publish_tabs();
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            if post_task(ThreadId::UI, Some(&mut WindowClosed::new(self.tab, self.token))) == 0 {
                expire(self.tab, self.token);
                window_closed(self.tab, self.token);
            }
        }
    }
}

wrap_task! {
    struct WindowClosed { tab: i32, token: u64 }
    impl Task { fn execute(&self) { window_closed(self.tab, self.token); } }
}

wrap_task! {
    struct HandoffTimeout { tab: i32, token: u64 }
    impl Task { fn execute(&self) { expire(self.tab, self.token); } }
}
