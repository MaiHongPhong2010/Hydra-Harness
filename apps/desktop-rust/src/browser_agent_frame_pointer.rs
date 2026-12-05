//! Trusted pointer input for an observed same-origin frame control.
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;

use super::queue_input_cleanup;
use super::super::{Page, inflight};

const OBJECT_GROUP: &str = "Hydra Agent iframe pointer";
const STALE: &str = "The iframe target changed. Find it again before acting.";
const COVERED: &str = "The iframe target moved or is covered. Find it again before acting.";

struct Objects<'a> {
    page: &'a Page,
    browser: &'a ICoreWebView2,
}

impl Drop for Objects<'_> {
    fn drop(&mut self) {
        if let Err(error) = queue_input_cleanup(self.browser, &self.page.signals,
            "Runtime.releaseObjectGroup", json!({"objectGroup":OBJECT_GROUP})) {
            eprintln!("hydra desktop: iframe pointer cleanup could not queue: {error}");
        }
    }
}

pub(super) fn observed_ref(args: &Value) -> Option<&str> {
    let target = args["target"].as_str()?;
    let (document, counter) = target.strip_prefix('e')?.split_once('i')?;
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    (digits(document) && digits(counter)).then_some(target)
}

fn point(quad: &Value, width: f64, height: f64) -> Option<Value> {
    let quad = quad.as_array().filter(|quad| quad.len() == 8)?;
    let coordinate = |axis: usize, limit: f64| {
        let total = quad.iter().skip(axis).step_by(2).try_fold(0.0, |total, value| {
            value.as_f64().filter(|value| value.is_finite()).map(|value| total + value)
        })?;
        let center = (total / 4.0f64).floor();
        (center >= 0.0 && center < limit && center <= f64::from(i32::MAX)).then_some(center as i64)
    };
    Some(json!({"success":true,"x":coordinate(0, width)?,"y":coordinate(1, height)?}))
}

pub(super) fn perform(
    page: &Page, browser: &ICoreWebView2, context: i64, method: &str, args: &Value, target: &str,
) -> Result<Value, String> {
    if args.get("index").is_some() || args.get("name").is_some() {
        return Err("Provide one iframe ref as the pointer target.".into());
    }
    let authority = inflight::guard(&page.signals)?;
    let revision = page.signals.control_revision.get();
    let check_authority = || {
        authority.check()?;
        if page.signals.loading.get() || page.signals.control_revision.get() != revision {
            return Err(STALE.to_owned());
        }
        Ok(())
    };
    let read = |method, params| {
        check_authority()?;
        let result = super::cdp_wait(browser, method, params, Some(&page.signals), Some(128 * 1024))?;
        check_authority()?;
        if page.signals.dialog.is_pending() { return Err("Handle the pending JavaScript dialog before another page action".into()); }
        Ok::<_, String>(result)
    };
    let _objects = Objects { page, browser };
    let command = json!({"method":"resolve_frame_find","target":target,
        "document":page.signals.document.get(),"controlRevision":revision});
    let observed = read("Runtime.evaluate", json!({
        "expression":format!("{}(Object.assign({command}, {{frameOwner: {}}}))",
            include_str!("browser_agent_find.js"), super::frame_forms::OWNER),
        "contextId":context,"objectGroup":OBJECT_GROUP,
    }))?;
    let observed = observed.pointer("/result/objectId").and_then(Value::as_str).ok_or(STALE)?;
    let element = read("Runtime.callFunctionOn", json!({
        "objectId":observed,"objectGroup":OBJECT_GROUP,
        "functionDeclaration":"function () { return this.current(true) ? this.element : null }",
    }))?;
    let element = element.pointer("/result/objectId").and_then(Value::as_str).ok_or(STALE)?;
    read("DOM.scrollIntoViewIfNeeded", json!({"objectId":element}))?;
    let quads = read("DOM.getContentQuads", json!({"objectId":element}))?;
    let metrics = read("Page.getLayoutMetrics", json!({}))?;
    let width = metrics["cssVisualViewport"]["clientWidth"].as_f64().ok_or(COVERED)?;
    let height = metrics["cssVisualViewport"]["clientHeight"].as_f64().ok_or(COVERED)?;
    let check = |point: &Value| {
        let hit = read("DOM.getNodeForLocation", json!({
            "x":point["x"],"y":point["y"],"includeUserAgentShadowDOM":false,
        }))?;
        let node = hit["backendNodeId"].as_i64().filter(|id| *id > 0).ok_or(COVERED)?;
        let hit = read("DOM.resolveNode", json!({
            "backendNodeId":node,"executionContextId":context,"objectGroup":OBJECT_GROUP,
        }))?;
        let hit = hit.pointer("/object/objectId").and_then(Value::as_str).ok_or(COVERED)?;
        let result = read("Runtime.callFunctionOn", json!({
            "objectId":observed,"functionDeclaration":include_str!("browser_agent_frame_pointer.js"),
            "arguments":[{"objectId":hit}],"returnByValue":true,
        }))?;
        match result.pointer("/result/value") {
            Some(Value::Null) => Ok(()),
            Some(Value::String(message)) => Err(message.clone()),
            _ => Err(STALE.into()),
        }
    };
    // Quad centers and Chromium's hit test both use the top viewport, including transformed frames.
    let mut selected = None;
    for point in quads["quads"].as_array().into_iter().flatten().take(8).filter_map(|quad| point(quad, width, height)) {
        match check(&point) {
            Ok(()) => { selected = Some(point); break; }
            Err(error) if error == COVERED => {}
            Err(error) => return Err(error),
        }
    }
    let point = selected.ok_or(COVERED)?;
    let result = if method == "click_element" {
        super::click::dispatch(page, browser, &point, || check(&point))?
    } else {
        super::input::hover(browser, point.clone(), &page.signals)?
    };
    if result["success"] == true && !page.signals.dialog.is_pending() && check_authority().is_ok() {
        let kind = if method == "click_element" { "click" } else { "hover" };
        super::show_feedback(browser, &page.signals, context, json!({"kind":kind,"x":point["x"],"y":point["y"]}));
    }
    Ok(result)
}
