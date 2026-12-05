//! Read fixed CDP metrics and lifecycle milestones for the approved, settled Agent document.
use super::super::{Browser, Page, inflight};
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

#[path = "browser_cdp_policy.rs"]
mod policy;
pub(in crate::browser_platform) use policy::{Policy, Request};
#[path = "browser_agent_cdp_lifecycle.rs"]
mod lifecycle;

struct Collection<'a> {
    core: &'a ICoreWebView2,
    armed: bool,
}
impl Drop for Collection<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Domain cleanup remains queued even when takeover or a dialog interrupts the read.
            if let Err(error) = super::cdp_notify(self.core, "Performance.disable", json!({})) {
                eprintln!("hydra desktop: CDP metric collection cleanup could not queue: {error}");
            }
        }
    }
}

pub(in crate::browser_platform) fn perform(page: &Page, browser: &Browser, policy: &Policy, request: Request) -> Result<Value, String> {
    let lease: Rc<Cell<bool>> = policy.lease()?;
    let authority = inflight::guard(&page.signals)?;
    let document = page.signals.document.get();
    let control_revision = page.signals.cdp_control_revision.get();
    let url = page.view.url().map_err(|error| error.to_string())?;
    let current = browser.address(&url).map_err(str::to_owned)?;
    let origin = current.origin().ascii_serialization();
    let check = || -> Result<(), String> {
        authority.check()?;
        policy::check_lease(&lease)?;
        if control_revision == u32::MAX {
            return Err("Open a new Agent tab before reading CDP diagnostics".into());
        }
        if page.signals.loading.get() || page.signals.dialog.is_pending() {
            return Err("Wait for the Browser page to settle before reading CDP diagnostics".into());
        }
        if page.signals.document.get() != document || page.signals.cdp_control_revision.get() != control_revision
            || page.view.url().ok().as_deref() != Some(url.as_str())
            || !browser.destination_allowed(&current) {
            return Err("The approved CDP document or site permission changed. Observe the page again.".into());
        }
        Ok(())
    };
    check()?;
    let (expected_origin, expected_document, expected_control_revision) = match &request {
        Request::Target { .. } => return Ok(json!({"tabId":page.id,"origin":origin,"document":document,"controlRevision":control_revision})),
        Request::Command { origin, document, control_revision, .. }
        | Request::Events { origin, document, control_revision, .. } => (origin, *document, *control_revision),
    };
    if *expected_origin != origin || expected_document != document || expected_control_revision != control_revision {
        return Err("The approved CDP origin, document or control revision changed. Observe the page again.".into());
    }
    let core = unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let read = |method: &str, params: Value| {
        check()?;
        let result = super::cdp_wait(&core, method, params, Some(&page.signals), Some(policy::MAX_RESPONSE_BYTES));
        check()?;
        result
    };
    let method = match request {
        Request::Events { after_sequence, limit, .. } => return lifecycle::read(&core, page, &lease, after_sequence, limit, &read, &check),
        Request::Command { method, .. } => method,
        Request::Target { .. } => unreachable!("Target identity returned before a protocol read"),
    };
    let mut collection = Collection { core: &core, armed: method == "Performance.getMetrics" };
    if collection.armed && read("Performance.enable", json!({}))? != json!({}) {
        return Err("CDP metric collection could not be confirmed".into());
    }
    let result = read(method, json!({}))?;
    policy::validate_result(method, &result)?;
    if collection.armed {
        if read("Performance.disable", json!({}))? != json!({}) {
            return Err("CDP metric collection cleanup could not be confirmed".into());
        }
        collection.armed = false;
    }
    check()?;
    Ok(result)
}
