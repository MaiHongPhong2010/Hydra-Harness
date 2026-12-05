//! A fixed loopback barrier used only by the isolated hidden Network lifecycle fixture.
use super::{agent, Browser, Page};
use serde_json::{json, Value};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

pub(super) fn wait(page: &Page, browser: &Browser, core: &ICoreWebView2, tree: &Value) -> Result<(), String> {
    if std::env::var("HYDRA_DESKTOP_BROWSER_NETWORK_LIFECYCLE").as_deref() != Ok("1") { return Ok(()); }
    barrier(page,browser,core,tree,"agent-network","/network/agent","fetch('/network/read-barrier').then(response => response.ok)")
}

pub(in crate::browser_platform) fn wait_body(page: &Page, browser: &Browser) -> Result<(), String> {
    if std::env::var("HYDRA_DESKTOP_BROWSER_NETWORK_LIFECYCLE").as_deref() != Ok("body-receipt") { return Ok(()); }
    let core = unsafe { page.view.controller().CoreWebView2() }.map_err(|error|error.to_string())?;
    let tree = agent::cdp_wait(&core,"Page.getFrameTree",json!({}),Some(&page.signals),Some(64*1024))?;
    barrier(page,browser,&core,&tree,"agent-network-body","/body/page","fetch('/body/read-barrier').then(response => response.ok)")
}

fn barrier(page: &Page, browser: &Browser, core: &ICoreWebView2, tree: &Value, phase: &str, path: &str, expression: &str) -> Result<(), String> {
    let fixture = browser
        .fixture
        .as_ref()
        .filter(|_| {
            std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok(phase)
        })
        .ok_or("Network lifecycle fixture requires the hidden loopback Browser")?;
    if fixture.scheme() != "http" || fixture.host_str() != Some("127.0.0.1") {
        return Err("Network lifecycle fixture requires IPv4 loopback".into());
    }
    let current = tauri::Url::parse(&page.view.url().map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    if current.origin() != fixture.origin() || current.path() != path {
        return Err("Network lifecycle fixture requires its assigned loopback document".into());
    }
    let frame = tree
        .pointer("/frameTree/frame/id")
        .and_then(Value::as_str)
        .ok_or("Network lifecycle fixture lost its main frame")?;
    let world = agent::cdp_with_dialog(
        core,
        "Page.createIsolatedWorld",
        json!({
            "frameId":frame, "worldName":"Hydra Network lifecycle fixture",
        }),
        &page.signals,
    )?;
    let context = world["executionContextId"]
        .as_i64()
        .ok_or("Network lifecycle fixture lost its context")?;
    let result = agent::cdp_wait(
        core,
        "Runtime.evaluate",
        json!({
            "contextId":context, "awaitPromise":true, "returnByValue":true,
            "expression":expression,
        }),
        Some(&page.signals),
        Some(1024),
    )?;
    if result.pointer("/result/value") != Some(&Value::Bool(true)) {
        return Err("Network lifecycle fixture barrier did not complete".into());
    }
    Ok(())
}
