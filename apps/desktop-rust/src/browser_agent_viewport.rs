//! A CSS viewport override belongs to one Agent WebView2 and ends on takeover.
use super::super::{Page, dialog};
use super::{capture, cdp_notify, cdp_with_dialog, main_frame_world};
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

fn cancel_cleanup(signals: &super::super::Signals) {
    if let Some(ticket) = signals.viewport_cleanup.borrow_mut().take() {
        ticket.set(false);
    }
}

fn cleanup_ticket(signals: &super::super::Signals) -> Rc<Cell<bool>> {
    cancel_cleanup(signals);
    let ticket = Rc::new(Cell::new(true));
    *signals.viewport_cleanup.borrow_mut() = Some(Rc::clone(&ticket));
    ticket
}

fn restore(page: &Page, browser: &ICoreWebView2, size: Option<(u32, u32)>) -> Result<(), String> {
    // Restoration can itself open a dialog; protocol completion must never hold user control.
    if !page.signals.dialog.is_pending() {
        cancel_cleanup(&page.signals);
        let (method, args) = command(size);
        cdp_notify(browser, method, args)?;
        page.signals.viewport_override.set(size);
        return Ok(());
    }
    let ticket = cleanup_ticket(&page.signals);
    page.signals.viewport_override.set(size);
    let signals = Rc::downgrade(&page.signals);
    let browser = browser.clone();
    // A later resize or takeover replaces this restoration before the dialog resumes.
    page.signals.dialog.after_dialog(Box::new(move || {
        if !ticket.replace(false) {
            return;
        }
        let Some(signals) = signals.upgrade() else {
            return;
        };
        signals.viewport_cleanup.borrow_mut().take();
        let size = if signals.paused.get() { None } else { size };
        signals.viewport_override.set(size);
        let (method, args) = command(size);
        if let Err(error) = cdp_notify(&browser, method, args) {
            eprintln!("hydra desktop: could not queue Browser viewport restoration: {error}");
        }
    }));
    Ok(())
}

fn command(size: Option<(u32, u32)>) -> (&'static str, Value) {
    match size {
        Some((width, height)) => (
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width":width,"height":height,"deviceScaleFactor":1,"mobile":false,
            }),
        ),
        None => ("Emulation.clearDeviceMetricsOverride", json!({})),
    }
}

fn dimensions(args: &Value) -> Result<(u32, u32), String> {
    let size = |name| {
        args[name]
            .as_u64()
            .filter(|value| (1..=8192).contains(value))
            .map(|value| value as u32)
            .ok_or_else(|| "Viewport dimensions must be integers from 1 to 8192".to_owned())
    };
    Ok((size("width")?, size("height")?))
}

pub(in crate::browser_platform) fn resize(
    page: &Page,
    window: &tauri::WebviewWindow,
    args: &Value,
) -> Result<Value, String> {
    let size = dimensions(args)?;
    let owner = window.hwnd().map_err(|error| error.to_string())?.0;
    capture::with_rendering(&page.view, owner, |was_hidden| resize_view(page, size, was_hidden))
}

pub(in crate::browser_platform) fn handle_dialog(
    page: &Page,
    window: &tauri::WebviewWindow,
    args: &Value,
) -> Result<Value, String> {
    if page.signals.viewport_cleanup.borrow().is_none() {
        return dialog::handle(page, args);
    }
    let owner = window.hwnd().map_err(|error| error.to_string())?.0;
    capture::with_rendering(&page.view, owner, |was_hidden| {
        let decision = dialog::handle(page, args)?;
        if was_hidden && !page.signals.dialog.is_pending() {
            let browser = unsafe { page.view.controller().CoreWebView2() }
                .map_err(|error| error.to_string())?;
            let (_, context) = main_frame_world(&browser, &page.signals)?;
            wait_for_frame(page, &browser, context)?;
        }
        Ok(decision)
    })
}

fn wait_for_frame(page: &Page, browser: &ICoreWebView2, context: i64) -> Result<(), String> {
    // The frame runs after page resize handlers, without a capture changing device metrics.
    let paint = cdp_with_dialog(browser, "Runtime.evaluate", json!({
        "contextId": context,
        "awaitPromise": true,
        "returnByValue": true,
        "expression": r#"new Promise(resolve => {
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
    if !page.signals.dialog.is_pending() && paint.pointer("/result/value") != Some(&Value::Bool(true)) {
        return Err("The resized Browser viewport could not render a frame".into());
    }
    Ok(())
}

fn resize_view(page: &Page, size: (u32, u32), was_hidden: bool) -> Result<Value, String> {
    let browser =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    super::super::inflight::check(&page.signals)?;
    let document = page.signals.document.get();
    let context = was_hidden
        .then(|| main_frame_world(&browser, &page.signals).map(|(_, context)| context))
        .transpose()?;
    cancel_cleanup(&page.signals);
    let previous = page.signals.viewport_override.replace(Some(size));
    let result = (|| {
        let (method, args) = command(Some(size));
        cdp_with_dialog(&browser, method, args, &page.signals)?;
        if let Some(context) = context.filter(|_| !page.signals.dialog.is_pending()) {
            wait_for_frame(page, &browser, context)?;
        }
        let metrics = cdp_with_dialog(&browser, "Page.getLayoutMetrics", json!({}), &page.signals)?;
        if page.signals.dialog.is_pending() {
            return Err("Viewport resize opened a JavaScript dialog. Use browser_handle_dialog before continuing.".into());
        }
        if page.signals.document.get() != document || page.signals.loading.get() {
            return Err("Browser document changed; observe the page again".into());
        }
        let viewport = &metrics["cssVisualViewport"];
        if !["clientWidth", "clientHeight"].iter().all(|key| {
            viewport[*key]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0)
        }) {
            return Err("The resized Browser viewport could not be confirmed".into());
        }
        Ok(
            json!({"success":true,"message":format!("Resized viewport to {} × {} CSS pixels. Visible CSS region: {} × {}.",
            size.0,size.1,viewport["clientWidth"],viewport["clientHeight"])}),
        )
    })();
    if result.is_err() {
        let previous = if page.signals.paused.get() || page.signals.document.get() != document {
            None
        } else {
            previous
        };
        restore(page, &browser, previous)
            .map_err(|error| format!("Viewport restoration failed: {error}"))?;
    }
    result
}

pub(in crate::browser_platform) fn clear(page: &Page) -> Result<(), String> {
    if page.signals.viewport_override.get().is_none()
        && page.signals.viewport_cleanup.borrow().is_none()
    {
        return Ok(());
    }
    let browser =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    restore(page, &browser, None)
}

#[cfg(test)]
mod tests {
    use super::{cancel_cleanup, cleanup_ticket, dimensions};
    use serde_json::json;

    #[test]
    fn rejects_invalid_sizes_before_selecting_a_native_command() {
        for size in [
            json!(0),
            json!(-1),
            json!(8193),
            json!(1.5),
            json!("800"),
            json!(null),
        ] {
            assert!(dimensions(&json!({"width":size,"height":600})).is_err());
            assert!(dimensions(&json!({"width":800,"height":size})).is_err());
        }
        assert_eq!(
            dimensions(&json!({"width":8192,"height":1})).unwrap(),
            (8192, 1)
        );
    }

    #[test]
    fn replaced_or_closed_viewports_revoke_deferred_restoration() {
        let signals = super::super::super::Signals::default();
        let original = cleanup_ticket(&signals);
        let replacement = cleanup_ticket(&signals);
        assert!(!original.replace(false));
        assert!(replacement.get());
        cancel_cleanup(&signals);
        assert!(!replacement.replace(false));
        assert!(signals.viewport_cleanup.borrow().is_none());
    }
}
