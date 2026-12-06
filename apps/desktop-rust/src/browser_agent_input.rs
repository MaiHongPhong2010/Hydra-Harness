//! Fixed keyboard and pointer input delivered to the owning WebView2 document.
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use windows::core::BOOL;
use wry::WebViewExtWindows;

#[path = "browser_agent_keys.rs"]
mod keys;

pub(super) fn with_focus_emulation<T>(
    page: &super::super::Page,
    browser: &ICoreWebView2,
    action: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let mut visible = BOOL::default();
    unsafe { page.view.controller().IsVisible(&mut visible) }.map_err(|error| error.to_string())?;
    if visible.as_bool() {
        return action();
    }
    let result = super::cdp_with_dialog(browser, "Emulation.setFocusEmulationEnabled", json!({"enabled": true}), &page.signals)
        .and_then(|_| action());
    let cleanup = super::queue_input_cleanup(browser, &page.signals, "Emulation.setFocusEmulationEnabled", json!({"enabled": false}));
    if let Err(error) = &cleanup {
        eprintln!("hydra desktop: Browser input emulation cleanup could not queue: {error}");
    }
    result.and_then(|value| cleanup.map(|()| value))
}

pub(super) fn animation_frame(page: &super::super::Page, browser: &ICoreWebView2, context: i64) -> Result<bool,String> {
    let paint = super::cdp_with_dialog(browser, "Runtime.evaluate", json!({
        "contextId":context,"awaitPromise":true,"returnByValue":true,
        "expression":r#"new Promise(resolve => {
            const frame = requestAnimationFrame(() => {
                clearTimeout(deadline);
                resolve(true);
            });
            const deadline = setTimeout(() => {
                cancelAnimationFrame(frame);
                resolve(false);
            }, 2000);
        })"#,
    }), &page.signals)?;
    Ok(page.signals.dialog.is_pending() || paint.pointer("/result/value") == Some(&Value::Bool(true)))
}

pub(super) fn replace_editable(
    page: &super::super::Page,
    browser: &ICoreWebView2,
    session: Option<&str>,
    text: &str,
    inspect: impl Fn(&'static str) -> Result<Value, String>,
) -> Result<Value, String> {
    with_focus_emulation(page, browser, || {
        let ready = inspect("validate_editable")?;
        if ready["success"] != true || page.signals.dialog.is_pending() {
            return Ok(ready);
        }
        super::cdp_with_session(browser, session, "Input.insertText", json!({"text": text}), Some(&page.signals), None)?;
        if page.signals.dialog.is_pending() {
            return Ok(json!({"success":false,"message":"The editor opened a JavaScript dialog. Handle it before continuing."}));
        }
        inspect("verify_editable")
    })
}

fn key_event(value: &str) -> Result<Value, String> {
    let key = keys::parse(value)?;
    let mut event = json!({"key":key.key,"code":key.code,
        "windowsVirtualKeyCode":key.virtual_key,"modifiers":key.modifiers});
    if let Some(text) = key.text { event["text"] = json!(text); }
    Ok(event)
}

pub(super) fn press(
    browser: &ICoreWebView2,
    args: &Value,
    signals: &super::super::Signals,
) -> Result<Value, String> {
    let mut event = key_event(args["key"].as_str().ok_or("Choose a supported page key")?)?;
    event["type"] = json!("keyDown");
    let down = super::cdp_with_dialog(browser, "Input.dispatchKeyEvent", event.clone(), signals);
    event.as_object_mut().unwrap().remove("text");
    event["type"] = json!("keyUp");
    if down.is_err() || signals.dialog.is_pending() {
        let _ = super::queue_input_cleanup(browser, signals, "Input.dispatchKeyEvent", event);
        down?;
        return Ok(json!({"success":true,"message":"Page action opened a JavaScript dialog. Use browser_handle_dialog."}));
    }
    super::cdp_with_dialog(browser, "Input.dispatchKeyEvent", event, signals)?;
    Ok(json!({"success":true,"message":"Pressed key"}))
}

pub(super) fn hover(
    browser: &ICoreWebView2,
    point: Value,
    signals: &super::super::Signals,
) -> Result<Value, String> {
    if point["success"] != true {
        return Ok(point);
    }
    let x = point["x"]
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or("Invalid Browser pointer target")?;
    let y = point["y"]
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or("Invalid Browser pointer target")?;
    super::cdp_with_dialog(
        browser,
        "Input.dispatchMouseEvent",
        json!({"type":"mouseMoved","x":x,"y":y}),
        signals,
    )?;
    Ok(json!({"success":true,"message":"Hovered element"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_scoped_page_keys_and_rejects_unrecognized_commands() {
        assert_eq!(key_event("Shift+Tab").unwrap()["modifiers"], 8);
        assert_eq!(key_event("Control+a").unwrap()["windowsVirtualKeyCode"], 65);
        assert!(key_event("Control+a").unwrap().get("text").is_none());
        assert_eq!(key_event("Shift+a").unwrap()["text"], "A");
        assert_eq!(key_event("Enter").unwrap()["text"], "\r");
        for key in [
            "",
            "Control+",
            "Control+Control+a",
            "Win+R",
            "F12",
            "Power",
            "a;b",
        ] {
            assert!(key_event(key).is_err(), "{key}");
        }
    }
}
