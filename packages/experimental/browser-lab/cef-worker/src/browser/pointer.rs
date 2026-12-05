//! Paints accepted agent input in a worker-owned layered child, outside Chromium's page and capture.

use super::pointer_scope::{Scope, Ticket};
use super::pointer_window::Window;
use super::{cdp, json, navigation, page_controls, Json, State, STATE};
use cef::ImplBrowser;
use windows_sys::Win32::{
    Foundation::RECT,
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetClientRect},
};

#[derive(Default)]
pub(super) struct Indicator {
    epoch: u64,
    sequence: u64,
    window: Option<Window>,
    unavailable: bool,
}

impl Indicator {
    pub fn clear(&mut self) {
        self.epoch += 1;
        self.window = None;
        self.unavailable = false;
    }
}

fn scope(state: &State, tab_id: i32) -> Option<Scope> {
    if state.agent_tab != Some(tab_id) || state.pointer.unavailable {
        return None;
    }
    let tab = state.displayed_tab(tab_id)?;
    if tab.viewport_overridden
        || tab.navigation.is_some()
        || tab.dialog.is_some()
        || tab.browser.is_loading() != 0
        || tab.origin.as_deref().is_none_or(navigation::browse_blocked)
    {
        return None;
    }
    let mut rect = RECT::default();
    let dpi = unsafe { GetDpiForWindow(tab.surface) };
    let zoom = page_controls::zoom_factor(&tab.browser);
    if !(48..=768).contains(&dpi)
        || !zoom.is_finite()
        || unsafe { GetClientRect(tab.surface, &mut rect) } == 0
        || rect.right <= 0
        || rect.bottom <= 0
    {
        return None;
    }
    Some(Scope {
        tab: tab_id,
        document: tab.document,
        view: state.view_revision,
        epoch: state.pointer.epoch,
        parent: tab.surface as usize,
        width: rect.right,
        height: rect.bottom,
        dpi,
        zoom,
    })
}

pub(super) fn prepare(tab: i32, args: &Json) -> Option<Ticket> {
    if !matches!(
        args["type"].as_str(),
        Some("mouseMoved" | "mousePressed" | "mouseReleased" | "mouseWheel")
    ) {
        return None;
    }
    let (x, y) = args["x"].as_f64().zip(args["y"].as_f64())?;
    if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
        return None;
    }
    STATE.with_borrow_mut(|state| {
        let Some(scope) = scope(state, tab) else {
            state.pointer.window = None;
            return None;
        };
        state.pointer.sequence += 1;
        Some(Ticket {
            scope,
            sequence: state.pointer.sequence,
            x,
            y,
        })
    })
}

pub(super) fn accepted(ticket: Ticket) {
    if !STATE
        .with_borrow(|state| ticket.current(scope(state, ticket.scope.tab), state.pointer.sequence))
    {
        return;
    }
    cdp(
        ticket.scope.tab,
        "Page.getLayoutMetrics",
        json!({}),
        Box::new(move |metrics| {
            STATE.with_borrow_mut(|state| {
                if !ticket.current(scope(state, ticket.scope.tab), state.pointer.sequence) {
                    return;
                }
                let result = metrics.and_then(|metrics| {
                    let visual = &metrics["cssVisualViewport"];
                    let position = visual["clientWidth"]
                        .as_f64()
                        .zip(visual["clientHeight"].as_f64())
                        .zip(visual["scale"].as_f64())
                        .and_then(|((width, height), scale)| ticket.position(width, height, scale))
                        .ok_or(
                            "The agent pointer viewport could not be mapped to its native surface",
                        )?;
                    if state.pointer.window.is_none() {
                        state.pointer.window = Some(Window::new(ticket.scope)?);
                    }
                    state
                        .pointer
                        .window
                        .as_ref()
                        .unwrap()
                        .show(ticket.scope, position)
                });
                if let Err(error) = result {
                    state.pointer.window = None;
                    state.pointer.unavailable = true;
                    eprintln!("CEF agent pointer indicator: {error}");
                }
            });
        }),
    );
}
