//! Shows pending agent commands on the displayed tab without touching its document.

use super::{Reply, STATE, State, pointer_window::Window};
use cef::rc::Rc;
use cef::{ImplTask, Task, ThreadId, WrapTask, post_task, wrap_task};
use std::collections::BTreeMap;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetClientRect},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Surface {
    parent: HWND,
    dpi: u32,
    width: i32,
    height: i32,
}

#[derive(Default)]
pub(super) struct Activity {
    next: u64,
    pending: BTreeMap<u64, i32>,
    strip: Option<(Surface, Window)>,
}

pub(super) fn track(tab: i32, done: Reply) -> Reply {
    let pending = STATE.with_borrow_mut(|state| {
        state.activity.next += 1;
        let key = state.activity.next;
        state.activity.pending.insert(key, tab);
        sync(state);
        Pending(key)
    });
    Box::new(move |result| {
        drop(pending);
        done(result);
    })
}

struct Pending(u64);

impl Drop for Pending {
    fn drop(&mut self) {
        let _ = STATE.try_with(|cell| {
            if let Ok(mut state) = cell.try_borrow_mut() {
                finish(&mut state, self.0);
            } else {
                let _ = post_task(ThreadId::UI, Some(&mut FinishActivity::new(self.0)));
            }
        });
    }
}

wrap_task! {
    struct FinishActivity { key: u64 }
    impl Task {
        fn execute(&self) { STATE.with_borrow_mut(|state| finish(state, self.key)); }
    }
}

fn finish(state: &mut State, key: u64) {
    if state.activity.pending.remove(&key).is_some() {
        sync(state);
    }
}

pub(super) fn release(state: &mut State, tab: Option<i32>) {
    state
        .activity
        .pending
        .retain(|_, id| tab.is_some_and(|tab| tab != *id));
    sync(state);
}

fn displayed_surface(state: &State) -> Option<Surface> {
    let id = state.agent_tab?;
    let tab = state.displayed_tab(id)?;
    if !state.activity.pending.values().any(|tab| *tab == id) {
        return None;
    }
    let mut rect = RECT::default();
    let dpi = unsafe { GetDpiForWindow(tab.surface) };
    if !(48..=768).contains(&dpi)
        || unsafe { GetClientRect(tab.surface, &mut rect) } == 0
        || rect.right <= 0
        || rect.bottom <= 0
    {
        return None;
    }
    Some(Surface {
        parent: tab.surface,
        dpi,
        width: rect.right,
        height: rect.bottom,
    })
}

pub(super) fn sync(state: &mut State) {
    let surface = displayed_surface(state);
    if state.activity.strip.as_ref().map(|(surface, _)| *surface) == surface {
        return;
    }
    state.activity.strip = None;
    if let Some(surface) = surface {
        match Window::activity(surface.parent, surface.dpi, surface.width, surface.height) {
            Ok(window) => state.activity.strip = Some((surface, window)),
            Err(error) => eprintln!("CEF Browser activity indicator: {error}"),
        }
    }
}
