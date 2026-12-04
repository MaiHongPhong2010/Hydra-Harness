//! Deferred dialogs for Agent tabs and their manual takeover controls.
use super::{Page, Signals};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use tauri::Url;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT, COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM,
        COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT, ICoreWebView2Deferral,
        ICoreWebView2ScriptDialogOpeningEventArgs,
    },
    ScriptDialogOpeningEventHandler, take_pwstr,
};
use windows::core::{HSTRING, PWSTR};
use wry::{WebView, WebViewExtWindows};

#[path = "browser_dialog_state.rs"]
mod state;
use state::{Kind, Pending, Slot, Target};

struct Completion {
    args: ICoreWebView2ScriptDialogOpeningEventArgs,
    deferral: ICoreWebView2Deferral,
}

impl Drop for Completion {
    fn drop(&mut self) {
        if let Err(error) = unsafe { self.deferral.Complete() } {
            eprintln!("hydra desktop: could not complete a Browser dialog decision: {error}");
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    active: Cell<bool>,
    pending: RefCell<Slot<Completion>>,
    wakeup: RefCell<Option<Box<dyn FnOnce()>>>,
    after: RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl State {
    pub fn set_active(&self, active: bool) {
        self.active.set(active);
        if !active {
            self.cancel();
        }
    }
    pub fn is_pending(&self) -> bool {
        self.pending.borrow().is_pending()
    }
    pub fn cancel(&self) {
        let pending = self.pending.borrow_mut().cancel();
        drop(pending);
        self.flush_after_dialog();
    }
    pub fn wake_on_dialog(&self, wakeup: Option<Box<dyn FnOnce()>>) {
        *self.wakeup.borrow_mut() = wakeup;
    }
    pub fn after_dialog(&self, cleanup: Box<dyn FnOnce()>) {
        self.after.borrow_mut().push(cleanup);
        self.flush_after_dialog();
    }
    fn flush_after_dialog(&self) {
        flush_after_dialog(self.is_pending(), &self.after);
    }
}

fn flush_after_dialog(pending: bool, after: &RefCell<Vec<Box<dyn FnOnce()>>>) {
    if pending { return; }
    let cleanups = std::mem::take(&mut *after.borrow_mut());
    for cleanup in cleanups { cleanup(); }
}

fn target(page: &Page) -> Result<Target, String> {
    let session = page.agent_session.clone().ok_or("Select an Agent tab")?;
    let url = Url::parse(&page.view.url().map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    Ok(Target {
        session,
        tab: page.id,
        document: page.signals.document.get(),
        origin: url.origin().ascii_serialization(),
    })
}

pub(super) fn summary(page: &Page) -> Result<Option<String>, String> {
    let target = target(page)?;
    let slot = page.signals.dialog.pending.borrow();
    Ok(slot.current(&target).map(|pending| format!("JavaScript dialog: {:?}\nMessage: {}\nDefault response: {}\nUse browser_handle_dialog to accept or dismiss this dialog.", pending.kind, pending.message, pending.default_text)))
}

pub(super) fn detail(page: &Page) -> Result<Value, String> {
    let target = target(page)?;
    Ok(page.signals.dialog.pending.borrow().current(&target).map_or(Value::Null, |pending| json!({
        "id":pending.id,"document":pending.target.document,"message":pending.message,"defaultText":pending.default_text,
        "kind":match pending.kind { Kind::Alert => "alert", Kind::Confirm => "confirm", Kind::Prompt => "prompt" }
    })))
}

pub(super) fn handle_user(
    page: &Page,
    document: u32,
    id: &str,
    accept: bool,
    text: Option<String>,
) -> Result<(), String> {
    let target = target(page)?;
    if !page.signals.paused.get() || document != target.document {
        return Err(
            "This dialog is no longer under your control. Read the Browser state again.".into(),
        );
    }
    handle_checked(page, &json!({"accept":accept,"promptText":text}), Some(id))?;
    Ok(())
}

pub(super) fn handle(page: &Page, args: &Value) -> Result<Value, String> {
    handle_checked(page, args, None)
}

fn handle_checked(page: &Page, args: &Value, ticket: Option<&str>) -> Result<Value, String> {
    let accept = args["accept"].as_bool().ok_or("accept must be a boolean")?;
    let text = match &args["promptText"] {
        Value::Null => None,
        Value::String(text) if text.len() <= 4_096 => Some(text),
        _ => return Err("promptText must be text up to 4096 bytes".into()),
    };
    let target = target(page)?;
    if text.is_some()
        && page
            .signals
            .dialog
            .pending
            .borrow()
            .current(&target)
            .is_some_and(|pending| pending.kind != Kind::Prompt)
    {
        return Err("promptText applies only to prompt dialogs".into());
    }
    let pending = page
        .signals
        .dialog
        .pending
        .borrow_mut()
        .take(&target, ticket)
        .ok_or("No current JavaScript dialog in this Agent tab")?;
    let decision = (|| -> windows::core::Result<()> { unsafe {
        if accept {
            if pending.kind == Kind::Prompt {
                let text = text.unwrap_or(&pending.default_text);
                pending
                    .completion
                    .args
                    .SetResultText(&HSTRING::from(text.as_str()))?;
            }
            pending
                .completion
                .args
                .Accept()?;
        }
        Ok(())
    } })();
    drop(pending);
    page.signals.dialog.flush_after_dialog();
    decision.map_err(|error| error.to_string())?;
    Ok(
        json!({"success":true,"message":if accept { "Accepted dialog" } else { "Dismissed dialog" }}),
    )
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[test]
    fn input_cleanup_waits_for_dialog_decision_and_runs_once() {
        let called = Rc::new(Cell::new(0));
        let counter = Rc::clone(&called);
        let pending: RefCell<Vec<Box<dyn FnOnce()>>> = RefCell::new(vec![Box::new(move || counter.set(counter.get()+1))]);
        flush_after_dialog(true,&pending);
        assert_eq!(called.get(),0);
        flush_after_dialog(false,&pending);
        assert_eq!(called.get(),1);
        flush_after_dialog(false,&pending);
        assert_eq!(called.get(),1);
    }
}

pub(super) fn user_control(page: &Page, enabled: bool) {
    if page.signals.paused.replace(enabled)!=enabled { page.signals.dialog.cancel(); }
}

pub(super) fn attach(
    view: &WebView,
    tab: u32,
    session: Option<&str>,
    signals: Rc<Signals>,
) -> Result<(), String> {
    let Some(session) = session.map(str::to_owned) else {
        return Ok(());
    };
    signals.dialog.set_active(true);
    let browser = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    (|| -> windows::core::Result<()> {
        unsafe {
            browser
                .Settings()?
                .SetAreDefaultScriptDialogsEnabled(false)?;
            browser.add_ScriptDialogOpening(
                &ScriptDialogOpeningEventHandler::create(Box::new(move |sender, args| {
                    let (Some(sender), Some(args)) = (sender, args) else {
                        return Ok(());
                    };
                    if !signals.dialog.active.get() {
                        return Ok(());
                    }
                    let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT;
                    args.Kind(&mut kind)?;
                    let kind = match kind {
                        COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT => Kind::Alert,
                        COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM => Kind::Confirm,
                        COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT => Kind::Prompt,
                        _ => return Ok(()),
                    };
                    let mut address = PWSTR::null();
                    args.Uri(&mut address)?;
                    let source = Url::parse(&take_pwstr(address)).ok();
                    sender.Source(&mut address)?;
                    let top = Url::parse(&take_pwstr(address)).ok();
                    let Some((source, top)) = source.zip(top).filter(|(source, top)| {
                        matches!(source.scheme(), "http" | "https")
                            && source.origin() == top.origin()
                    }) else {
                        return Ok(());
                    };
                    if !signals.paused.get()
                        && signals.agent_origin.borrow().as_deref()
                            != Some(top.origin().ascii_serialization().as_str())
                    {
                        return Ok(());
                    }
                    let mut message = PWSTR::null();
                    args.Message(&mut message)?;
                    let message = take_pwstr(message).chars().take(1_024).collect::<String>();
                    let default_text = if kind == Kind::Prompt {
                        let mut default_text = PWSTR::null();
                        args.DefaultText(&mut default_text)?;
                        take_pwstr(default_text)
                    } else {
                        String::new()
                    };
                    if default_text.len() > 4_096 {
                        return Ok(());
                    }
                    let completion = Completion {
                        deferral: args.GetDeferral()?,
                        args,
                    };
                    let pending = Pending {
                        id: uuid::Uuid::new_v4().to_string(),
                        target: Target {
                            session: session.clone(),
                            tab,
                            document: signals.document.get(),
                            origin: source.origin().ascii_serialization(),
                        },
                        kind,
                        message,
                        default_text,
                        completion,
                    };
                    let inserted = signals.dialog.pending.borrow_mut().open(pending);
                    if let Err(rejected) = inserted {
                        drop(rejected);
                        return Ok(());
                    }
                    let wakeup = signals.dialog.wakeup.borrow_mut().take();
                    if let Some(wakeup) = wakeup {
                        wakeup();
                    }
                    Ok(())
                })),
                &mut 0,
            )
        }
    })()
    .map_err(|error| error.to_string())
}
