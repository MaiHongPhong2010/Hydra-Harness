//! Capture an approved replay through one temporary receiver; retain no background event history.
use super::policy::{Lifecycle, lifecycle_frame};
use super::super::super::{Page, inflight};
use serde_json::{Value, json};
use std::{cell::{Cell, RefCell}, rc::Rc};
use webview2_com::{
    CoTaskMemPWSTR, DevToolsProtocolEventReceivedEventHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2DevToolsProtocolEventReceiver},
};
use windows::core::{HSTRING, PWSTR};

struct Subscription {
    core: ICoreWebView2,
    receiver: ICoreWebView2DevToolsProtocolEventReceiver,
    token: Option<i64>,
    active: Rc<Cell<bool>>,
    enabled: bool,
}
impl Subscription {
    fn detach(&mut self) -> Result<(), String> {
        self.active.set(false);
        if let Some(token) = self.token {
            unsafe { self.receiver.remove_DevToolsProtocolEventReceived(token) }.map_err(|error| error.to_string())?;
            self.token = None;
        }
        Ok(())
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.active.set(false);
        if self.enabled {
            if let Err(error) = super::super::cdp_notify(&self.core, "Page.setLifecycleEventsEnabled", json!({"enabled":false})) {
                eprintln!("hydra desktop: lifecycle event cleanup could not queue: {error}");
            }
        }
        if let Err(error) = self.detach() {
            eprintln!("hydra desktop: lifecycle event receiver cleanup failed: {error}");
        }
    }
}

pub(super) fn read(core: &ICoreWebView2, page: &Page, lease: &Rc<Cell<bool>>, after_sequence: u64, limit: usize,
    read: &impl Fn(&str, Value) -> Result<Value, String>, check: &impl Fn() -> Result<(), String>) -> Result<Value, String> {
    check()?;
    let pinned = lifecycle_frame(&read("Page.getFrameTree", json!({}))?)?;
    let state = Rc::new(RefCell::new(Lifecycle::new(pinned.0.clone(), pinned.1.clone())));
    let receiver = unsafe { core.GetDevToolsProtocolEventReceiver(&HSTRING::from("Page.lifecycleEvent")) }.map_err(|error| error.to_string())?;
    let active = Rc::new(Cell::new(true));
    let mut subscription = Subscription { core: core.clone(), receiver, token: None, active: Rc::clone(&active), enabled: false };
    let owner = Rc::downgrade(&state);
    let authority = inflight::guard(&page.signals)?;
    let signals = Rc::downgrade(&page.signals);
    let lease = Rc::clone(lease);
    let document = page.signals.document.get();
    let revision = page.signals.cdp_control_revision.get();
    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
        let (Some(state), Some(signals), Some(args)) = (owner.upgrade(), signals.upgrade(), args) else { return Ok(()) };
        if !active.get() || !lease.get() || authority.check().is_err() || signals.document.get() != document
            || signals.cdp_control_revision.get() != revision || signals.loading.get() || signals.dialog.is_pending() { return Ok(()); }
        let mut raw = PWSTR::null();
        unsafe { args.ParameterObjectAsJson(&mut raw)?; }
        let _memory = CoTaskMemPWSTR::from(raw);
        if raw.is_null() { return Ok(()); }
        let wide = unsafe { raw.as_wide() };
        if wide.len() > 4096 { return Ok(()); }
        let payload = String::from_utf16_lossy(wide);
        if payload.len() <= 4096 {
            if let Ok(value) = serde_json::from_str(&payload) {
                state.borrow_mut().event(&value, super::super::timestamp());
            }
        }
        Ok(())
    }));
    let mut token = 0;
    unsafe { subscription.receiver.add_DevToolsProtocolEventReceived(&handler, &mut token) }.map_err(|error| error.to_string())?;
    subscription.token = Some(token);
    check()?;
    subscription.enabled = true;
    if read("Page.setLifecycleEventsEnabled", json!({"enabled":true}))? != json!({}) {
        return Err("CDP lifecycle replay could not be confirmed".into());
    }
    if read("Page.setLifecycleEventsEnabled", json!({"enabled":false}))? != json!({}) {
        return Err("CDP lifecycle replay cleanup could not be confirmed".into());
    }
    subscription.enabled = false;
    if lifecycle_frame(&read("Page.getFrameTree", json!({}))?)? != pinned {
        return Err("The approved CDP frame or loader changed. Observe the page again.".into());
    }
    subscription.detach()?;
    drop(subscription);
    check()?;
    let result = state.borrow().page(document, after_sequence, limit);
    check()?;
    Ok(result)
}
