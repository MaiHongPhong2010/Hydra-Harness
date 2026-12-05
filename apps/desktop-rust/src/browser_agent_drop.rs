//! Deliver a bounded Host-approved copy gesture to a pinned tab and observed element.
use super::{cdp_with_dialog, input, queue_input_cleanup};
use super::super::{Browser, Page, Url, inflight, upload};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

const MAX_FILES: usize = 32;
const MAX_TEXT_BYTES: usize = 65_536;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DropRequest {
    index: u64,
    tab_id: u32,
    expected_origin: String,
    expected_document: u32,
    expected_control_revision: u32,
    expected_node: u64,
    file_paths: Vec<String>,
    data: BTreeMap<String, String>,
}

impl DropRequest {
    fn items(&self) -> Result<Vec<Value>, String> {
        if self.file_paths.len() > MAX_FILES || self.file_paths.iter().any(|file| file.is_empty())
            || (self.file_paths.is_empty() && self.data.is_empty()) {
            return Err("Drop requires plain text or up to 32 approved files".into());
        }
        self.data.iter().map(|(mime, text)| {
            if mime != "text/plain" || text.len() > MAX_TEXT_BYTES {
                return Err("Drop supports text/plain up to 64 KiB".into());
            }
            Ok(json!({"mimeType":mime,"data":text}))
        }).collect()
    }
}

#[derive(PartialEq)]
struct Lease {
    origin: String,
    tab: u32,
    document: u32,
    revision: u32,
}

fn lease(page: &Page, browser: &Browser, uploads: &Cell<bool>, files: bool) -> Result<Lease, String> {
    inflight::check(&page.signals)?;
    if files && !uploads.get() {
        return Err("Uploads are unavailable or blocked in Browser settings".into());
    }
    let revision = page.signals.control_revision.get();
    if page.signals.paused.get() || page.signals.loading.get() || revision == u32::MAX {
        return Err("The drop target or tab control changed. Observe the page again.".into());
    }
    if page.signals.dialog.is_pending() {
        return Err("The drop opened a JavaScript dialog. Use browser_handle_dialog.".into());
    }
    let url = Url::parse(&page.view.url().map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    if !matches!(url.scheme(), "http" | "https") || !browser.site_allowed(&url) {
        return Err("The drop origin is unavailable or blocked in Browser settings".into());
    }
    Ok(Lease {
        origin: url.origin().ascii_serialization(),
        tab: page.id,
        document: page.signals.document.get(),
        revision,
    })
}

fn with_element<T>(
    page: &Page, index: u64, document: u32,
    run: impl FnOnce(&ICoreWebView2, &str, u64) -> Result<T, String>,
) -> Result<T, String> {
    let browser = unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let call = |method, args| cdp_with_dialog(&browser, method, args, &page.signals);
    let frame = call("Page.getFrameTree", json!({}))?;
    let frame_id = frame.pointer("/frameTree/frame/id").and_then(Value::as_str)
        .ok_or("The drop document has closed")?;
    let world = call("Page.createIsolatedWorld", json!({"frameId":frame_id,"worldName":"Hydra Agent"}))?;
    let context = world["executionContextId"].as_i64().ok_or("The drop document has closed")?;
    let command = json!({"method":"drop_element","index":index,"document":document});
    let expression = format!("{}({command})", include_str!("browser_agent_page.js"));
    let element = call("Runtime.evaluate", json!({"expression":expression,"contextId":context,"returnByValue":false}))?;
    let object = element.pointer("/result/objectId").and_then(Value::as_str)
        .ok_or("The drop target changed. Observe the page again.")?;
    let result = (|| {
        let description = call("DOM.describeNode", json!({"objectId":object}))?;
        let node = description.pointer("/node/backendNodeId").and_then(Value::as_u64)
            .filter(|id| *id > 0 && *id <= i32::MAX as u64).ok_or("The drop target is unavailable")?;
        run(&browser, object, node)
    })();
    let _ = queue_input_cleanup(&browser, &page.signals, "Runtime.releaseObject", json!({"objectId":object}));
    result
}

pub(in crate::browser_platform) fn target(
    page: &Page, browser: &Browser, uploads: &Cell<bool>, args: &Value,
) -> Result<Value, String> {
    let index = args["index"].as_u64().ok_or("Choose an observed drop target")?;
    let files = args["hasFiles"].as_bool().ok_or("Invalid drop payload kind")?;
    let expected = lease(page, browser, uploads, files)?;
    with_element(page, index, expected.document, |_, _, node| {
        if lease(page, browser, uploads, files)? != expected {
            return Err("The drop target or tab control changed. Observe the page again.".into());
        }
        Ok(json!({"origin":expected.origin,"tabId":expected.tab,"document":expected.document,
            "controlRevision":expected.revision,"node":node}))
    })
}

const POINT: &str = r#"function(scroll) {
    if (!this.isConnected || this.matches(':disabled,[aria-disabled=true],iframe,frame,object,embed')
        || this.closest('[hidden],[aria-hidden=true]') || getComputedStyle(this).visibility !== 'visible') return null;
    if (scroll) this.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'});
    const rect = this.getBoundingClientRect();
    const left = Math.max(0, rect.left), right = Math.min(innerWidth, rect.right);
    const top = Math.max(0, rect.top), bottom = Math.min(innerHeight, rect.bottom);
    if (right <= left || bottom <= top) return null;
    const x = (left + right) / 2, y = (top + bottom) / 2;
    const hit = document.elementFromPoint(x, y);
    if (!hit || hit.matches('iframe,frame,object,embed') || (hit !== this && !this.contains(hit))) return null;
    return {x, y};
}"#;

fn point(
    page: &Page, browser: &ICoreWebView2, object: &str, scroll: bool,
) -> Result<(f64, f64), String> {
    let response = cdp_with_dialog(browser, "Runtime.callFunctionOn", json!({
        "objectId":object, "functionDeclaration":POINT, "arguments":[{"value":scroll}], "returnByValue":true,
    }), &page.signals)?;
    let coordinate = |axis: &str| response.pointer("/result/value").and_then(|value| value.get(axis))
        .and_then(Value::as_f64).filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or("The drop target changed or is covered. Observe the page again.");
    Ok((coordinate("x")?, coordinate("y")?))
}

pub(in crate::browser_platform) fn perform(
    page: &Page, browser: &Browser, uploads: &Cell<bool>, args: &Value,
    wsl: Option<&crate::wsl_host::Environment>,
) -> Result<Value, String> {
    let request = serde_json::from_value::<DropRequest>(args.clone()).map_err(|_| "The Host drop target is incomplete")?;
    let items = request.items()?;
    let files = !request.file_paths.is_empty();
    let expected = Lease { origin:request.expected_origin, tab:request.tab_id,
        document:request.expected_document, revision:request.expected_control_revision };
    let check = || {
        if wsl.is_some_and(|environment| !environment.is_running()) || lease(page, browser, uploads, files)? != expected {
            return Err("The drop target or tab control changed. Observe the page again.".into());
        }
        Ok(())
    };
    check()?;
    with_element(page, request.index, expected.document, |controller, object, node| {
        if node != request.expected_node { return Err("The drop target changed. Observe the page again.".into()); }
        check()?;
        let copies = upload::prepare_drop_files(page, &browser.profile, &request.file_paths, wsl, check)?;
        input::with_focus_emulation(page, controller, || {
            check()?;
            let (x, y) = point(page, controller, object, true)?;
            check()?;
            let payload = json!({"items":items,"files":copies.retain()?,"dragOperationsMask":1});
            let result = (|| {
                for kind in ["dragEnter", "dragOver", "drop"] {
                    check()?;
                    let (current_x, current_y) = point(page, controller, object, false)?;
                    check()?;
                    if (current_x-x).abs() > 1.0 || (current_y-y).abs() > 1.0 {
                        return Err("The drop target moved. Observe the page again.".into());
                    }
                    cdp_with_dialog(controller, "Input.dispatchDragEvent",
                        json!({"type":kind,"x":x,"y":y,"data":payload}), &page.signals)?;
                }
                check()
            })();
            if result.is_err() {
                let _ = queue_input_cleanup(controller, &page.signals, "Input.cancelDragging", json!({}));
            }
            result
        })?;
        Ok(json!({"success":true,"message":"Dropped approved files or data on the observed element."}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_accepts_only_bounded_plain_text_and_files() {
        let request = |files: usize, mime: &str, text: String| DropRequest {
            index:0, tab_id:1, expected_origin:"https://example.test".into(), expected_document:0,
            expected_control_revision:1, expected_node:1, file_paths:vec!["approved.txt".into();files],
            data:BTreeMap::from([(mime.into(),text)]),
        };
        assert!(request(32,"text/plain","ok".into()).items().is_ok());
        assert!(request(33,"text/plain","ok".into()).items().is_err());
        assert!(request(0,"text/html","hello".into()).items().is_err());
        assert!(request(0,"text/plain","é".repeat(32_768)).items().is_ok());
        assert!(request(0,"text/plain","é".repeat(32_769)).items().is_err());
    }
}
