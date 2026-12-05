//! Fixed coordinate input resolves and retains the actual main-document hit node.
use super::super::Page;
use super::{cdp_with_dialog, queue_input_cleanup};
use serde_json::{json, Value};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;

fn node(page: &Page, browser: &ICoreWebView2, point: &Value) -> Result<Value, String> {
    cdp_with_dialog(
        browser,
        "DOM.getNodeForLocation",
        json!({
            "x": point["x"],
            "y": point["y"],
            "includeUserAgentShadowDOM": false,
        }),
        &page.signals,
    )
}

fn validate_object(page: &Page, browser: &ICoreWebView2, point: &Value) -> Result<(), String> {
    let result = cdp_with_dialog(
        browser,
        "Runtime.callFunctionOn",
        json!({
            "objectId": point["coordinateObject"], "functionDeclaration": include_str!("browser_agent_coordinates.js"),
            "arguments": [{"value":{"x":point["x"],"y":point["y"]}}], "returnByValue": true,
        }),
        &page.signals,
    )?;
    let value = &result["result"]["value"];
    if value["success"] != true {
        return Err(value["message"]
            .as_str()
            .unwrap_or("The coordinate target is unavailable. Observe the page again.")
            .into());
    }
    Ok(())
}

pub(super) fn prepare(
    page: &Page,
    browser: &ICoreWebView2,
    context: i64,
    frame: &str,
    args: &Value,
) -> Result<Value, String> {
    let coordinate = |name| {
        args[name]
            .as_f64()
            .filter(|value| value.is_finite() && *value >= 0.0 && *value <= i32::MAX as f64)
            .ok_or("Choose finite coordinates inside the Browser viewport")
    };
    let (x, y) = (coordinate("x")?, coordinate("y")?);
    let button = args
        .get("button")
        .map_or(Some("left"), Value::as_str)
        .filter(|value| matches!(*value, "left" | "middle" | "right"))
        .ok_or("Choose left, middle or right for the Browser click")?;
    let count = args
        .get("clickCount")
        .map_or(Some(1), Value::as_u64)
        .filter(|value| (1..=3).contains(value))
        .ok_or("Choose a Browser click count from one to three")?;
    let metrics = cdp_with_dialog(browser, "Page.getLayoutMetrics", json!({}), &page.signals)?;
    let fits = |axis: &str, position| {
        metrics["cssVisualViewport"][axis]
            .as_f64()
            .is_some_and(|size| position < size)
    };
    if !fits("clientWidth", x) || !fits("clientHeight", y) {
        return Err("Choose coordinates inside the current Browser viewport.".into());
    }
    // CDP node lookup requires whole CSS pixels. Validate and dispatch at the same point.
    let (x, y) = (x.floor() as i64, y.floor() as i64);
    let mut point = json!({"success":true,"x":x,"y":y,"button":button,"clickCount":count,"coordinateFrame":frame});
    let target = node(page, browser, &point)?;
    if target["frameId"] != frame
        || target["backendNodeId"]
            .as_i64()
            .is_none_or(|node| node <= 0)
    {
        return Err("Choose a coordinate target in the main Browser document".into());
    }
    point["coordinateNode"] = target["backendNodeId"].clone();
    let object = cdp_with_dialog(
        browser,
        "DOM.resolveNode",
        json!({
            "backendNodeId":target["backendNodeId"],"executionContextId":context,
        }),
        &page.signals,
    )?;
    point["coordinateObject"] = object
        .pointer("/object/objectId")
        .and_then(Value::as_str)
        .ok_or("The coordinate target changed. Observe the page again.")?
        .into();
    if let Err(error) = validate_object(page, browser, &point) {
        release(page, browser, &point);
        return Err(error);
    }
    Ok(point)
}

pub(super) fn validate(page: &Page, browser: &ICoreWebView2, point: &Value) -> Result<(), String> {
    let current = node(page, browser, point)?;
    if current["frameId"] != point["coordinateFrame"]
        || current["backendNodeId"] != point["coordinateNode"]
    {
        return Err("The coordinate target changed. Observe the page again.".into());
    }
    validate_object(page, browser, point)
}

pub(super) fn release(page: &Page, browser: &ICoreWebView2, point: &Value) {
    let _ = queue_input_cleanup(
        browser,
        &page.signals,
        "Runtime.releaseObject",
        json!({"objectId":point["coordinateObject"]}),
    );
}
