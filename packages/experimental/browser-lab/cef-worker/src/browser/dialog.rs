use super::{Json, STATE, cancel_navigation, http_url, json, publish_tabs, tab_inventory};
use cef::rc::Rc;
use cef::{
    Browser, CefString, ImplBrowser, ImplJsdialogCallback, ImplJsdialogHandler, ImplTask,
    JsdialogCallback, JsdialogHandler, JsdialogType, Task, ThreadId, WrapJsdialogHandler, WrapTask,
    post_task, wrap_jsdialog_handler, wrap_task,
};
use std::cell::RefCell;

const MAX_PROMPT: usize = 2_048;

pub(super) struct ActiveDialog {
    id: u64,
    kind: &'static str,
    origin: String,
    message: String,
    default_prompt: String,
    callback: JsdialogCallback,
}

impl ActiveDialog {
    pub(super) fn id(&self) -> u64 { self.id }

    pub(super) fn origin(&self) -> &str { &self.origin }

    pub(super) fn info(&self, include_prompt: bool) -> Json {
        let mut info =
            json!({"id":self.id,"kind":self.kind,"origin":self.origin,"message":self.message});
        if include_prompt && self.kind == "prompt" {
            info["defaultPrompt"] = json!(self.default_prompt);
        }
        info
    }
}

fn origin(url: &str) -> String {
    http_url(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default()
}

fn open(
    tab_id: i32,
    kind: &'static str,
    origin: String,
    message: String,
    default_prompt: String,
    callback: &JsdialogCallback,
) -> bool {
    let id = STATE.with_borrow_mut(|state| {
        if state.closing
            || !state
                .tabs
                .get(&tab_id)
                .is_some_and(|tab| tab.dialog.is_none())
        {
            return None;
        }
        state.next_dialog += 1;
        let id = state.next_dialog;
        let tab = state.tabs.get_mut(&tab_id)?;
        tab.document += 1;
        tab.dialog = Some(ActiveDialog {
            id,
            kind,
            origin,
            message,
            default_prompt,
            callback: callback.clone(),
        });
        Some(id)
    });
    let Some(id) = id else { return false };
    let _ = post_task(ThreadId::UI, Some(&mut ReportDialog::new(tab_id, id)));
    true
}

wrap_jsdialog_handler! {
    pub(super) struct Handler;
    impl JsdialogHandler {
        fn on_jsdialog(&self, browser: Option<&mut Browser>, origin_url: Option<&CefString>, dialog_type: JsdialogType,
            message: Option<&CefString>, default_prompt: Option<&CefString>, callback: Option<&mut JsdialogCallback>, suppress: Option<&mut i32>) -> i32 {
            let kind = match dialog_type {
                JsdialogType::ALERT => Some("alert"),
                JsdialogType::CONFIRM => Some("confirm"),
                JsdialogType::PROMPT => Some("prompt"),
                _ => None,
            };
            if let Some(((browser, callback), kind)) = browser.zip(callback).zip(kind) {
                let origin = origin_url.map(|url| origin(&url.to_string())).unwrap_or_default();
                let message = message.map(|text| text.to_string().chars().take(2_048).collect()).unwrap_or_default();
                let default_prompt = default_prompt.map(|text| {
                    let mut length = 0;
                    text.to_string().chars().take_while(|ch| {
                        length += ch.len_utf16();
                        length <= MAX_PROMPT
                    }).collect()
                }).unwrap_or_default();
                if !origin.is_empty() && open(browser.identifier(), kind, origin, message, default_prompt, callback) { return 1; }
            }
            if let Some(suppress) = suppress { *suppress = 1; }
            0
        }

        fn on_before_unload_dialog(&self, browser: Option<&mut Browser>, _message: Option<&CefString>, reload: i32,
            callback: Option<&mut JsdialogCallback>) -> i32 {
            let Some((browser, callback)) = browser.zip(callback) else { return 0 };
            let tab_id = browser.identifier();
            let origin = STATE.with_borrow(|state| state.tabs.get(&tab_id)
                .and_then(|tab| tab.last_visit.as_deref()).map(origin).unwrap_or_default());
            let message = if reload == 1 { "Reloading this page may discard changes." } else { "Leaving this page may discard changes." };
            i32::from(open(tab_id, "before-unload", origin, message.into(), String::new(), callback))
        }

        fn on_reset_dialog_state(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser { reset(browser.identifier()); }
        }
    }
}

wrap_task! {
    struct ReportDialog { tab_id: i32, dialog_id: u64, }
    impl Task {
        fn execute(&self) {
            let pending = STATE.with_borrow_mut(|state| {
                let tab = state.tabs.get_mut(&self.tab_id)?;
                if tab.dialog.as_ref().map(|dialog| dialog.id) != Some(self.dialog_id) { return None; }
                let navigation = if state.agent_tab == Some(self.tab_id) {
                    tab.navigation.as_mut().filter(|nav| !matches!(nav.actor, super::navigation::Actor::PageAgent(_)))
                        .and_then(|nav| nav.done.take())
                } else { None };
                let waiting: Vec<_> = state.pending.iter().filter_map(|(key, command)| {
                    (key.0 == self.tab_id && command.reports_dialog).then_some(*key)
                }).collect();
                Some(waiting.into_iter().filter_map(|key| state.pending.remove(&key).map(|command| command.done))
                    .chain(navigation).collect::<Vec<_>>())
            });
            let Some(pending) = pending else { return };
            publish_tabs();
            super::page_agent::dialog_opened(self.tab_id, self.dialog_id);
            for done in pending {
                done(Ok(json!({"success":true,"dialogOpen":true,"message":"Browser dialog opened."})));
            }
        }
    }
}

wrap_task! {
    struct CancelDialog { callback: RefCell<Option<JsdialogCallback>>, }
    impl Task {
        fn execute(&self) {
            if let Some(callback) = self.callback.borrow_mut().take() { callback.cont(0, None); }
        }
    }
}

pub(super) fn reset(id: i32) {
    let dialog = STATE.with_borrow_mut(|state| state.tabs.get_mut(&id)?.dialog.take());
    if let Some(dialog) = dialog {
        if dialog.kind == "before-unload" {
            cancel_navigation(id, &dialog.origin);
        }
        // CEF may call reset while its dialog manager is still unwinding.
        let _ = post_task(
            ThreadId::UI,
            Some(&mut CancelDialog::new(RefCell::new(Some(dialog.callback)))),
        );
        publish_tabs();
    }
}

pub(super) fn is_open(id: i32) -> bool {
    STATE.with_borrow(|state| state.tabs.get(&id).is_some_and(|tab| tab.dialog.is_some()))
}

pub(super) fn respond(id: Option<i32>, args: &Json, renderer: bool) -> Result<Json, String> {
    let id = id.ok_or("Expected a Browser tab id")?;
    let accept = args["accept"]
        .as_bool()
        .ok_or("Expected a Browser dialog decision")?;
    let expected = args
        .get("dialogId")
        .map(|value| {
            value
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or("Expected a Browser dialog id")
        })
        .transpose()?;
    let prompt = args
        .get("promptText")
        .map(|value| {
            value
                .as_str()
                .filter(|text| text.encode_utf16().count() <= MAX_PROMPT)
                .ok_or("Browser prompt must contain at most 2048 characters")
        })
        .transpose()?;
    let dialog = STATE.with_borrow_mut(|state| {
        if renderer && (state.visible_tab != Some(id) || expected.is_none()) {
            return Err("Show the Browser dialog before responding");
        }
        let tab = state
            .tabs
            .get_mut(&id)
            .ok_or("The Browser tab is unavailable")?;
        if expected.is_some_and(|id| tab.dialog.as_ref().map(|dialog| dialog.id) != Some(id)) {
            return Err("Browser dialog expired");
        }
        Ok(tab.dialog.take())
    })?;
    let Some(dialog) = dialog else {
        return Ok(json!({"success":false,"message":"No dialog visible."}));
    };
    if !accept && dialog.kind == "before-unload" {
        cancel_navigation(id, &dialog.origin);
    }
    let text = (dialog.kind == "prompt" && accept)
        .then(|| CefString::from(prompt.unwrap_or(&dialog.default_prompt)));
    dialog.callback.cont(i32::from(accept), text.as_ref());
    publish_tabs();
    Ok(
        json!({"success":true,"message":if accept { "Accepted browser dialog." } else { "Dismissed browser dialog." }}),
    )
}

pub(super) fn observation(id: i32, url: &str, raw: bool) -> Option<Json> {
    let (document, title, dialog) = STATE.with_borrow(|state| {
        let tab = state.tabs.get(&id)?;
        Some((
            tab.document,
            tab.title.clone(),
            tab.dialog.as_ref()?.info(false),
        ))
    })?;
    let mut output = tab_inventory(false);
    output["tabId"] = json!(id);
    output["document"] = json!(document);
    output["url"] = json!(url);
    output["title"] = json!(title);
    output["settled"] = json!(false);
    output["truncated"] = json!(false);
    if raw {
        output["dialog"] = dialog;
        output["nodes"] = json!([]);
    } else {
        let origin = dialog["origin"].as_str().unwrap_or_default();
        let message = dialog["message"].as_str().unwrap_or_default();
        let kind = dialog["kind"].as_str().unwrap_or_default();
        output["content"] = json!(format!("JavaScript {kind} dialog from {origin}\n{message}"));
        output["header"] = json!("Use browser_handle_dialog to respond to the page dialog.");
        output["footer"] = json!("");
    }
    Some(output)
}
