//! Fixed event subscriptions and revocable reads for sanitized Agent network metadata.
#[path = "browser_network_read_fixture.rs"]
pub(super) mod read_fixture;
#[path = "browser_network_body.rs"]
mod body;
#[path = "browser_network_state.rs"]
mod state;
use super::{agent, inflight, Browser, Page, Signals};
use serde_json::{json, Value};
pub(super) use state::State;
use state::{identity, EVENTS, MAX_EVENT};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR,
    DevToolsProtocolEventReceivedEventHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2DevToolsProtocolEventReceiver},
};
use windows::core::{HSTRING, PWSTR};
use wry::WebViewExtWindows;

fn network_options() -> Value {
    json!({"maxTotalBufferSize":256*1024,"maxResourceBufferSize":64*1024,"maxPostDataSize":0})
}

pub(in crate::browser_platform) struct Subscription {
    state: Weak<RefCell<State>>,
    epoch: u64,
    receivers: Vec<(ICoreWebView2DevToolsProtocolEventReceiver, i64)>,
}
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            let mut state = state.borrow_mut();
            if state.epoch == self.epoch {
                state.suspend();
                state.failed = true;
                state.epoch = state.epoch.saturating_add(1);
            }
        }
        for (receiver, token) in self.receivers.drain(..) {
            if let Err(error) = unsafe { receiver.remove_DevToolsProtocolEventReceived(token) } {
                eprintln!("hydra desktop: network event teardown failed: {error}");
            }
        }
    }
}

pub(in crate::browser_platform) fn attach(
    browser: &ICoreWebView2,
    state: Rc<RefCell<State>>,
    frame: &str,
    signals: Weak<Signals>,
) -> Result<Subscription, String> {
    let epoch = state.borrow_mut().begin(frame)?;
    let weak = Rc::downgrade(&state);
    let mut subscription = Subscription {
        state: weak.clone(),
        epoch,
        receivers: Vec::new(),
    };
    for event in EVENTS {
        let receiver = unsafe { browser.GetDevToolsProtocolEventReceiver(&HSTRING::from(event)) }
            .map_err(|error| error.to_string())?;
        let weak = weak.clone();
        let signals = signals.clone();
        let handler =
            DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                let (Some(state), Some(signals)) =
                    (weak.upgrade(), signals.upgrade())
                else {
                    return Ok(());
                };
                if state.borrow().epoch != epoch {
                    return Ok(());
                }
                if signals.paused.get() {
                    state.borrow_mut().suspend();
                    return Ok(());
                }
                let Some(args) = args else {
                    state.borrow_mut().observation_lost(epoch, event);
                    return Ok(());
                };
                let mut raw = PWSTR::null();
                let read = unsafe { args.ParameterObjectAsJson(&mut raw) };
                let _memory = CoTaskMemPWSTR::from(raw);
                if let Err(error) = read {
                    state.borrow_mut().observation_lost(epoch, event);
                    return Err(error);
                }
                if raw.is_null() {
                    state.borrow_mut().observation_lost(epoch, event);
                    return Ok(());
                }
                let wide = unsafe { raw.as_wide() };
                if wide.len() > MAX_EVENT {
                    state.borrow_mut().observation_lost(epoch, event);
                    return Ok(());
                }
                let Ok(payload) = String::from_utf16(wide) else {
                    state.borrow_mut().observation_lost(epoch, event);
                    return Ok(());
                };
                state.borrow_mut().observe(epoch, event, &payload, signals.agent_origin.borrow().as_deref());
                Ok(())
            }));
        let mut token = 0;
        unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &mut token) }
            .map_err(|error| error.to_string())?;
        subscription.receivers.push((receiver, token));
    }
    for method in ["Page.enable", "Network.enable"] {
        let weak = weak.clone();
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, payload| {
                if let Some(state) = weak.upgrade() {
                    let success = status.is_ok()
                        && payload.len() <= 256
                        && serde_json::from_str::<Value>(&payload)
                            .is_ok_and(|value| value.is_object() && value.get("error").is_none());
                    state.borrow_mut().enable(epoch, method, success);
                }
                Ok(())
            }));
        let args = if method == "Network.enable" {
            network_options()
        } else {
            json!({})
        };
        unsafe {
            browser.CallDevToolsProtocolMethod(
                &HSTRING::from(method),
                &HSTRING::from(args.to_string()),
                &handler,
            )
        }
        .map_err(|error| error.to_string())?;
    }
    Ok(subscription)
}

pub(in crate::browser_platform) fn read(
    page: &Page,
    browser: &Browser,
    connection: &str,
    method: &str,
    args: &Value,
) -> Result<Value, String> {
    let authority = inflight::guard(&page.signals)?;
    let document = page.signals.document.get();
    let revision = page.signals.control_revision.get();
    let url = page.view.url().map_err(|error| error.to_string())?;
    let current = browser.address(&url).map_err(str::to_owned)?;
    let check = || {
        authority.check()?;
        if revision == u32::MAX
            || page.signals.document.get() != document
            || page.signals.control_revision.get() != revision
            || page.signals.loading.get()
            || page.signals.dialog.is_pending()
            || page.view.url().ok().as_deref() != Some(url.as_str())
            || !browser.destination_allowed(&current)
        {
            return Err(
                "The network document or control changed. Observe the page again.".to_owned(),
            );
        }
        Ok(())
    };
    check()?;
    page.signals
        .network
        .borrow_mut()
        .bind_connection(connection);
    page.signals.network.borrow().ready()?;
    let core =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let call = |method, args| {
        check()?;
        let result = agent::cdp_wait(&core, method, args, Some(&page.signals), Some(MAX_EVENT))?;
        check()?;
        Ok::<_, String>(result)
    };
    let tree = call("Page.getFrameTree", json!({}))?;
    let proof = identity(&tree["frameTree"]["frame"])
        .filter(|proof| proof.origin == current.origin().ascii_serialization())
        .ok_or("Network observation requires the current main document")?;
    read_fixture::wait(page, browser, &core, &tree)?;
    check()?;
    if !page.signals.network.borrow().active {
        // Domain acknowledgements fence events queued before manual control ended.
        if call("Network.disable", json!({}))? != json!({})
            || call("Network.enable", network_options())? != json!({})
        {
            return Err("Network observation could not restart".into());
        }
        page.signals.network.borrow_mut().resume(&proof);
    }
    let result = if method == "get_network_body_target" {
        page.signals.network.borrow_mut().prepare_body(
            &proof,
            connection,
            page.id,
            document,
            revision,
            args,
            uuid::Uuid::new_v4().simple().to_string(),
        )?
    } else if method == "network_request"
        && matches!(
            args["part"].as_str(),
            Some("request-body" | "response-body")
        )
    {
        let permit = page
            .signals
            .network
            .borrow_mut()
            .consume_body(&proof, connection, page.id, document, revision, args)?;
        let (protocol, request) = permit.protocol();
        let value = call(protocol, json!({"requestId":request}))?;
        page.signals
            .network
            .borrow()
            .validate_body(&proof, &permit)?;
        let result = body::result(
            &value,
            args["part"].as_str().unwrap_or_default(),
            args["index"].as_u64().unwrap_or_default(),
        )?;
        page.signals.network.borrow_mut().complete_body(permit)?;
        result
    } else {
        page.signals.network.borrow().read(&proof, method, args)?
    };
    check()?;
    Ok(result)
}
