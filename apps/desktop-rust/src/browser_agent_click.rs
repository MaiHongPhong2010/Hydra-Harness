//! Trusted input for one resolved element in the owning Agent document.
use serde_json::{json, Value};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use super::queue_input_cleanup;

pub(super) fn perform(page: &super::super::Page, browser: &ICoreWebView2, context: i64, point: Value) -> Result<Value, String> {
    if point["success"] != true { return Ok(point); }
    let guard = super::super::inflight::guard(&page.signals)?;
    let document = page.signals.document.get();
    let check = || {
        guard.check()?;
        if page.signals.loading.get() || page.signals.document.get() != document {
            return Err("Browser document changed; observe the page again".to_string());
        }
        if point.get("coordinateNode").is_some() {
            super::coordinates::validate(page, browser, &point)?;
            return guard.check();
        }
        let result = super::cdp_with_dialog(browser, "Runtime.evaluate", json!({"contextId":context,"returnByValue":true,
            "expression":format!("{}({})",include_str!("browser_agent_click.js"),json!({"document":document}))}), &page.signals)?;
        if page.signals.dialog.is_pending() { return Ok(()); }
        let value = &result["result"]["value"];
        if value["success"] != true { return Err(value["message"].as_str().unwrap_or("The click target is unavailable").into()); }
        guard.check()
    };
    let result = dispatch(page, browser, &point, check);
    let _ = queue_input_cleanup(browser, &page.signals, "Runtime.evaluate", json!({
        "contextId":context,"expression":format!("{}({{clear:true}})",include_str!("browser_agent_click.js"))
    }));
    if point.get("coordinateNode").is_some() { super::coordinates::release(page, browser, &point); }
    result
}

pub(super) fn dispatch(
    page: &super::super::Page, browser: &ICoreWebView2, point: &Value,
    check: impl Fn() -> Result<(), String>,
) -> Result<Value, String> {
    let button = point["button"].as_str().unwrap_or("left");
    let buttons = match button { "right" => 2, "middle" => 4, _ => 1 };
    let count = point["clickCount"].as_u64().unwrap_or(1);
    let mut pressed = false;
    let result = (|| {
        check()?;
        super::cdp_with_dialog(browser,"Input.dispatchMouseEvent",json!({"type":"mouseMoved","x":point["x"],"y":point["y"]}),&page.signals)?;
        if page.signals.dialog.is_pending() { return Ok(json!({"success":true,"message":"Page action opened a JavaScript dialog. Use browser_handle_dialog."})); }
        check()?;
        let _popup_input = super::super::popup::input(page);
        pressed = true;
        super::cdp_with_dialog(browser,"Input.dispatchMouseEvent",json!({"type":"mousePressed","x":point["x"],"y":point["y"],"button":button,"buttons":buttons,"clickCount":count}),&page.signals)?;
        if page.signals.dialog.is_pending() { return Ok(json!({"success":true,"message":"Page action opened a JavaScript dialog. Use browser_handle_dialog."})); }
        check()?;
        super::cdp_with_dialog(browser,"Input.dispatchMouseEvent",json!({"type":"mouseReleased","x":point["x"],"y":point["y"],"button":button,"buttons":0,"clickCount":count}),&page.signals)?;
        pressed = false;
        super::super::inflight::check(&page.signals)?;
        Ok(json!({"success":true,"message":if page.signals.dialog.is_pending() {"Page action opened a JavaScript dialog. Use browser_handle_dialog."} else {"Clicked element"}}))
    })();
    if pressed {
        let cleanup = queue_input_cleanup(browser, &page.signals, "Input.dispatchMouseEvent",
            json!({"type":"mouseReleased","x":-1,"y":-1,"button":button,"buttons":0,"clickCount":count}));
        if let Err(error) = cleanup {
            eprintln!("hydra desktop: Browser pointer cleanup could not queue: {error}");
        }
    }
    result
}
