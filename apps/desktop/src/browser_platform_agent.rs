//! Execute fixed page operations inside the isolated world of an Agent WebView2 tab.
use serde_json::{Value, json};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::mpsc::sync_channel;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler,
    Microsoft::Web::WebView2::Win32::ICoreWebView2,
};
use windows::core::HSTRING;
use wry::WebViewExtWindows;

pub(super) fn timestamp() -> String {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetSystemTime};
    let mut time = SYSTEMTIME::default();
    unsafe { GetSystemTime(&mut time); }
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", time.wYear, time.wMonth, time.wDay,
        time.wHour, time.wMinute, time.wSecond, time.wMilliseconds)
}

fn cdp(browser: &ICoreWebView2, method: &str, args: Value) -> Result<Value, String> {
    let (send, receive) = sync_channel(1);
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, data| {
        let _ = send.send(status.map(|_| data).map_err(|error| error.to_string()));
        Ok(())
    }));
    // The method and callback use the WebView2 UI thread.
    unsafe {
        browser.CallDevToolsProtocolMethod(
            &HSTRING::from(method), &HSTRING::from(args.to_string()), &handler,
        )
    }.map_err(|error| error.to_string())?;
    let result = webview2_com::wait_with_pump(receive).map_err(|error| error.to_string())??;
    serde_json::from_str(&result).map_err(|error| error.to_string())
}

pub(super) fn perform(page: &super::Page, method: &str, args: &Value) -> Result<Value, String> {
    let view = &page.view;
    let document = page.signals.document.get();
    let browser = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let frame = cdp(&browser, "Page.getFrameTree", json!({}))?;
    let frame_id = frame.pointer("/frameTree/frame/id").and_then(Value::as_str)
        .ok_or("Browser document has closed")?;
    let world = cdp(&browser, "Page.createIsolatedWorld", json!({
        "frameId": frame_id, "worldName": "Hydra Agent"
    }))?;
    let context = world.get("executionContextId").and_then(Value::as_i64)
        .ok_or("Browser document has closed")?;
    if page.signals.document.get() != document {
        return Err("Browser document changed; observe the page again".into());
    }
    let mut command = args.as_object().cloned().unwrap_or_default();
    command.insert("method".into(), json!(method));
    command.insert("document".into(), json!(document));
    let expression = format!("{}({})", include_str!("browser_agent_page.js"), Value::Object(command));
    let result = cdp(&browser, "Runtime.evaluate", json!({
        "expression": expression, "contextId": context, "returnByValue": true
    }))?;
    if page.signals.document.get() != document {
        return Err("Browser document changed; observe the page again".into());
    }
    result.pointer("/result/value").cloned().ok_or_else(|| "Browser document could not be read".into())
}

pub(super) fn screenshot(page: &super::Page) -> Result<Value, String> {
    if page.signals.loading.get() {
        return Err("The page is still loading. Read the page again before capturing it.".into());
    }
    let view = &page.view;
    let document = page.signals.document.get();
    let url = view.url().map_err(|error| error.to_string())?;
    if !matches!(tauri::Url::parse(&url).as_ref().map(tauri::Url::scheme), Ok("http" | "https")) {
        return Err("Open an HTTP or HTTPS page before taking a screenshot".into());
    }
    let browser = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let metrics = cdp(&browser, "Page.getLayoutMetrics", json!({}))?;
    let viewport = &metrics["cssVisualViewport"];
    let width = viewport["clientWidth"].as_f64().filter(|value| *value > 0.0)
        .ok_or("Browser viewport is unavailable")?;
    let height = viewport["clientHeight"].as_f64().filter(|value| *value > 0.0)
        .ok_or("Browser viewport is unavailable")?;
    let data = cdp(&browser, "Page.captureScreenshot", json!({
        "format": "png", "captureBeyondViewport": false,
        "clip": { "x": viewport["pageX"], "y": viewport["pageY"], "width": width, "height": height,
            "scale": (1000.0 / width.max(height)).min(1.0) }
    }))?;
    let encoded = data["data"].as_str().filter(|data| data.len() <= 4_666_668)
        .ok_or("Browser screenshot is too large")?;
    let png = STANDARD.decode(encoded).map_err(|error| error.to_string())?;
    let kind = png.get(12..16).unwrap_or_default();
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") || kind != b"IHDR" || png.len() > 3_500_000 || png.len() < 24 {
        return Err("Browser screenshot is invalid".into());
    }
    if page.signals.document.get() != document || view.url().ok().as_deref() != Some(url.as_str()) {
        return Err("Browser document changed; observe the page again".into());
    }
    let mut title = windows::core::PWSTR::null();
    unsafe { browser.DocumentTitle(&mut title) }.map_err(|error| error.to_string())?;
    Ok(json!({
        "mediaType": "image/png", "data": encoded, "bytes": png.len(),
        "width": u32::from_be_bytes(png[16..20].try_into().unwrap()),
        "height": u32::from_be_bytes(png[20..24].try_into().unwrap()),
        "tabId": page.id, "mode": "viewport", "url": url,
        "title": webview2_com::take_pwstr(title), "capturedAt": timestamp()
    }))
}
