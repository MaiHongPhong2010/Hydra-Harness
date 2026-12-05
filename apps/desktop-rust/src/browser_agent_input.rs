//! Fixed keyboard and pointer input delivered to the owning WebView2 document.
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use windows::core::BOOL;
use wry::WebViewExtWindows;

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

fn key_event(value: &str) -> Result<Value, String> {
    let mut parts = value.split('+').collect::<Vec<_>>();
    let key = parts
        .pop()
        .filter(|key| !key.is_empty())
        .ok_or("Choose a supported page key")?;
    let mut modifiers = 0;
    for part in parts {
        let flag = match part {
            "Alt" => 1,
            "Control" | "Ctrl" => 2,
            "Meta" => 4,
            "Shift" => 8,
            _ => return Err("Choose Control, Alt, Meta or Shift modifiers".into()),
        };
        if modifiers & flag != 0 {
            return Err("Do not repeat keyboard modifiers".into());
        }
        modifiers |= flag;
    }
    let (name, code, virtual_key) = match key {
        "Enter" => ("Enter".into(), "Enter".into(), 13),
        "Tab" => ("Tab".into(), "Tab".into(), 9),
        "Escape" | "Esc" => ("Escape".into(), "Escape".into(), 27),
        "Backspace" => ("Backspace".into(), "Backspace".into(), 8),
        "Delete" => ("Delete".into(), "Delete".into(), 46),
        "Space" | " " => (" ".into(), "Space".into(), 32),
        "ArrowLeft" => ("ArrowLeft".into(), "ArrowLeft".into(), 37),
        "ArrowUp" => ("ArrowUp".into(), "ArrowUp".into(), 38),
        "ArrowRight" => ("ArrowRight".into(), "ArrowRight".into(), 39),
        "ArrowDown" => ("ArrowDown".into(), "ArrowDown".into(), 40),
        "Home" => ("Home".into(), "Home".into(), 36),
        "End" => ("End".into(), "End".into(), 35),
        "PageUp" => ("PageUp".into(), "PageUp".into(), 33),
        "PageDown" => ("PageDown".into(), "PageDown".into(), 34),
        value if value.len() == 1 && value.as_bytes()[0].is_ascii_alphanumeric() => {
            let character = value.as_bytes()[0];
            let upper = character.to_ascii_uppercase();
            let text = if modifiers & 8 != 0 { upper as char } else { character as char };
            (text.to_string(), format!("{}{}", if character.is_ascii_alphabetic() { "Key" } else { "Digit" }, upper as char), upper as u32)
        }
        _ => return Err("Choose Enter, Tab, Escape, Backspace, Delete, Space, an arrow, Home, End, PageUp, PageDown or a letter or digit".into()),
    };
    let mut event =
        json!({"key":name,"code":code,"windowsVirtualKeyCode":virtual_key,"modifiers":modifiers});
    if modifiers & 7 == 0 {
        if name.len() == 1 {
            event["text"] = json!(name);
        }
        if name == "Enter" {
            event["text"] = json!("\r");
        }
    }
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
