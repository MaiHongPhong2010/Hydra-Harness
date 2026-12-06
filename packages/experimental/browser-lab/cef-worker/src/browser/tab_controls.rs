//! Implements tab menu actions within the window presenting the Browser panel.

use super::{
    Json, Reply, STATE, State, browser_for, close_tab, document_tools, http_url, json, navigate,
    navigation, new_tab, publish_tabs, select_tab, tab_argument, tab_url,
};
use cef::rc::Rc;
use cef::{
    CefString, ImplBrowser, ImplBrowserHost, ImplFrame, ImplTask, Task, ThreadId, WrapTask,
    post_task, wrap_task,
};
use std::ops::Bound::{Excluded, Unbounded};

pub(super) fn run(args: &Json, done: Reply) {
    let window = args["windowKey"].as_u64();
    let tab = tab_argument(args).filter(|id| {
        STATE.with_borrow(|state| {
            !state.closing
                && state.panel_visible
                && window.is_some()
                && window == state.panel_window
                && state.tabs.contains_key(id)
        })
    });
    let Some(tab) = tab else {
        done(Err("The Browser tab menu is unavailable".into()));
        return;
    };
    match args["action"].as_str() {
        Some("duplicate") => duplicate(tab, done),
        Some("mute") => done(toggle_audio(tab).map(|()| Json::Null)),
        Some("close-others") => done(close_group(tab, false).map(|()| Json::Null)),
        Some("close-right") => done(close_group(tab, true).map(|()| Json::Null)),
        Some("restore") => done(restore_group(tab, args).map(|()| Json::Null)),
        _ => done(Err("Unsupported Browser tab action".into())),
    }
}

fn restore_group(tab: i32, args: &Json) -> Result<(), String> {
    let placeholder = STATE.with_borrow(|state| {
        let page = state
            .visible_user_tab(tab)
            .ok_or("Select a tab under your control to restore Browser tabs")?;
        if page.dialog.is_some() {
            return Err("Respond to the open Browser dialog before restoring tabs");
        }
        Ok(state.tabs.len() == 1
            && page.source.is_none()
            && page.browser.is_loading() == 0
            && tab_url(page) == "about:blank")
    })?;
    let urls = args["urls"]
        .as_array()
        .and_then(|urls| {
            urls.iter()
                .map(|entry| entry.as_str().and_then(http_url))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or("Invalid Browser recovery addresses")?;
    let selected = args["selected"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .filter(|index| *index < urls.len())
        .ok_or("Invalid Browser recovery selection")?;
    let mut created = Vec::with_capacity(urls.len());
    for _ in &urls {
        let id = match new_tab(false) {
            Ok(id) => id,
            Err(error) => {
                for (id, _) in created {
                    let _ = close_tab(Some(id));
                }
                return Err(error);
            }
        };
        let Some(browser) = browser_for(id).filter(|browser| browser.main_frame().is_some()) else {
            let _ = close_tab(Some(id));
            for (id, _) in created {
                let _ = close_tab(Some(id));
            }
            return Err("A new Browser tab could not be restored".into());
        };
        created.push((id, browser));
    }
    if let Err(error) = select_tab(Some(created[selected].0)) {
        for (id, _) in created {
            let _ = close_tab(Some(id));
        }
        return Err(error);
    }
    if placeholder {
        let _ = close_tab(Some(tab));
    }
    for ((_, browser), url) in created.into_iter().zip(urls) {
        navigate(
            &browser,
            Some(url.as_str()),
            navigation::Actor::User,
            Box::new(|_| {}),
        );
    }
    Ok(())
}

fn duplicate(tab: i32, done: Reply) {
    if document_tools::is_source(tab) {
        document_tools::duplicate_source(tab, done);
        return;
    }
    let Some(frame) = browser_for(tab).and_then(|browser| browser.main_frame()) else {
        done(Err("The Browser tab is unavailable".into()));
        return;
    };
    let url = CefString::from(&frame.url()).to_string();
    if url != "about:blank" && http_url(&url).is_none() {
        done(Err(
            "The Browser tab has no website address to duplicate".into()
        ));
        return;
    }
    open_user_tab(&url, done);
}

pub(super) fn open_user_tab(url: &str, done: Reply) {
    let id = match new_tab(true) {
        Ok(id) => id,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    if url == "about:blank" {
        done(Ok(json!({"tabId":id,"url":url})));
    } else if let Some(browser) = browser_for(id) {
        navigate(&browser, Some(url), navigation::Actor::User, done);
    } else {
        done(Err("The new Browser tab is unavailable".into()));
    }
}

fn toggle_audio(tab: i32) -> Result<(), String> {
    let host = browser_for(tab)
        .and_then(|browser| browser.host())
        .ok_or("The Browser tab is unavailable")?;
    host.set_audio_muted(i32::from(host.is_audio_muted() == 0));
    publish_tabs();
    Ok(())
}

fn close_group(tab: i32, to_right: bool) -> Result<(), String> {
    let (targets, select_anchor) = STATE.with_borrow(|state| {
        let targets = state
            .tabs
            .keys()
            .copied()
            .filter(|id| {
                Some(*id) != state.agent_tab && if to_right { *id > tab } else { *id != tab }
            })
            .collect::<Vec<_>>();
        let select_anchor = state.visible_tab.is_some_and(|id| targets.contains(&id));
        (targets, select_anchor)
    });
    if select_anchor {
        select_tab(Some(tab))?;
    }
    for id in targets {
        close_tab(Some(id))?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum ShortcutAction {
    Open,
    Close,
    Next,
    Previous,
    Select(usize),
    Reload { ignore_cache: bool },
    Address,
    History,
    Downloads,
}

impl ShortcutAction {
    fn available(self, state: &State, tab: i32) -> bool {
        match self {
            Self::Open | Self::Close | Self::Reload { .. } | Self::History | Self::Downloads => {
                state.visible_user_tab(tab).is_some()
            }
            Self::Next | Self::Previous | Self::Address => state.displayed_tab(tab).is_some(),
            Self::Select(position) => {
                state.displayed_tab(tab).is_some() && position < state.tabs.len()
            }
        }
    }

    fn run(self, tab: i32, window: u64, done: Reply) {
        let result = match self {
            Self::Open => new_tab(true).map(|_| ()),
            Self::Close => close_tab(Some(tab)).map(|_| ()),
            Self::Reload { ignore_cache } => {
                let command = if ignore_cache { "reload-ignore-cache" } else { "reload" };
                super::tab_navigation(tab, command, true, done);
                return;
            }
            Self::Address | Self::History | Self::Downloads => {
                let event = match self {
                    Self::Address => "hydra-desktop:cef-focus-address",
                    Self::History => "hydra-desktop:cef-show-history",
                    Self::Downloads => "hydra-desktop:cef-show-downloads",
                    _ => unreachable!(),
                };
                super::send(json!({"type":"event","event":event,"value":{"windowKey":window,"tabId":tab}}));
                Ok(())
            }
            _ => self.select(tab),
        };
        done(result.map(|()| Json::Null));
    }

    fn select(self, tab: i32) -> Result<(), String> {
        let target = STATE.with_borrow(|state| {
            let tabs = &state.tabs;
            match self {
                Self::Next => tabs
                    .range((Excluded(tab), Unbounded))
                    .next()
                    .or_else(|| tabs.first_key_value()),
                Self::Previous => tabs
                    .range(..tab)
                    .next_back()
                    .or_else(|| tabs.last_key_value()),
                Self::Select(position) => tabs.iter().nth(position),
                _ => unreachable!("Only tab selection shortcuts can select an existing tab"),
            }
            .map(|(&id, _)| id)
        });
        match target {
            Some(id) if id != tab => {
                select_tab(Some(id))?;
                if let Some(host) = browser_for(id).and_then(|browser| browser.host()) {
                    host.set_focus(1);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

pub(super) fn shortcut(tab: i32, action: ShortcutAction, repeat: bool) -> bool {
    let window = STATE.with_borrow(|state| {
        state.panel_window.filter(|_| action.available(state, tab))
    });
    let Some(window) = window else {
        return false;
    };
    repeat || post_task(ThreadId::UI, Some(&mut Shortcut::new(tab, window, action))) != 0
}

wrap_task! {
    struct Shortcut { tab: i32, window: u64, action: ShortcutAction }
    impl Task {
        fn execute(&self) {
            if !STATE.with_borrow(|state| state.panel_window == Some(self.window) && self.action.available(state, self.tab)) { return; }
            let (window, tab) = (self.window, self.tab);
            self.action.run(tab, window, Box::new(move |result| {
                if let Err(message) = result {
                    super::send(json!({"type":"event","event":"hydra-desktop:cef-page-error","value":{"windowKey":window,"tabId":tab,"message":message}}));
                }
            }));
        }
    }
}
