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
        let result = super::cdp_with_dialog(browser, "Runtime.evaluate", json!({"contextId":context,"returnByValue":true,
            "expression":format!("{}({})",include_str!("browser_agent_click.js"),json!({"document":document}))}), &page.signals)?;
        if page.signals.dialog.is_pending() { return Ok(()); }
        let value = &result["result"]["value"];
        if value["success"] != true { return Err(value["message"].as_str().unwrap_or("The click target is unavailable").into()); }
        guard.check()
    };
    let mut pressed = false;
    let initialize_input = !page.presented.get();
    let result = (|| {
        if initialize_input {
            super::cdp_with_dialog(browser, "Emulation.setFocusEmulationEnabled", json!({"enabled":true}), &page.signals)?;
        }
        check()?;
        super::cdp_with_dialog(browser,"Input.dispatchMouseEvent",json!({"type":"mouseMoved","x":point["x"],"y":point["y"]}),&page.signals)?;
        if page.signals.dialog.is_pending() { return Ok(json!({"success":true,"message":"Page action opened a JavaScript dialog. Use browser_handle_dialog."})); }
        check()?;
        pressed = true;
        super::cdp_with_dialog(browser,"Input.dispatchMouseEvent",json!({"type":"mousePressed","x":point["x"],"y":point["y"],"button":"left","buttons":1,"clickCount":1}),&page.signals)?;
        if page.signals.dialog.is_pending() { return Ok(json!({"success":true,"message":"Page action opened a JavaScript dialog. Use browser_handle_dialog."})); }
        check()?;
        super::cdp_with_dialog(browser,"Input.dispatchMouseEvent",json!({"type":"mouseReleased","x":point["x"],"y":point["y"],"button":"left","buttons":0,"clickCount":1}),&page.signals)?;
        pressed = false;
        guard.check()?;
        Ok(json!({"success":true,"message":if page.signals.dialog.is_pending() {"Page action opened a JavaScript dialog. Use browser_handle_dialog."} else {"Clicked element"}}))
    })();
    if pressed {
        let cleanup = queue_input_cleanup(browser, &page.signals, "Input.dispatchMouseEvent",
            json!({"type":"mouseReleased","x":-1,"y":-1,"button":"left","buttons":0,"clickCount":1}));
        if let Err(error) = cleanup {
            eprintln!("hydra desktop: Browser pointer cleanup could not queue: {error}");
        }
    }
    if initialize_input {
        if let Err(error) = queue_input_cleanup(browser, &page.signals, "Emulation.setFocusEmulationEnabled", json!({"enabled":false})) {
            eprintln!("hydra desktop: Browser input emulation cleanup could not queue: {error}");
        }
    }
    let _ = queue_input_cleanup(browser, &page.signals, "Runtime.evaluate", json!({
        "contextId":context,"expression":format!("{}({{clear:true}})",include_str!("browser_agent_click.js"))
    }));
    result
}
