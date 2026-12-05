//! A CSS viewport override belongs to one Agent WebView2 and ends on takeover.
use super::super::Page;
use super::{cdp, cdp_with_dialog};
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

fn apply(browser: &ICoreWebView2, size: Option<(u32, u32)>) -> Result<(), String> {
    let (method, args) = command(size);
    cdp(browser, method, args).map(|_| ())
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

pub(in crate::browser_platform) fn resize(page: &Page, args: &Value) -> Result<Value, String> {
    let size = dimensions(args)?;
    let browser =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    super::super::inflight::check(&page.signals)?;
    let document = page.signals.document.get();
    let previous = page.signals.viewport_override.replace(Some(size));
    let result = (|| {
        let (method, args) = command(Some(size));
        cdp_with_dialog(&browser, method, args, &page.signals)?;
        let metrics = cdp_with_dialog(&browser, "Page.getLayoutMetrics", json!({}), &page.signals)?;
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
        let restore = if page.signals.paused.get() || page.signals.document.get() != document {
            None
        } else {
            previous
        };
        apply(&browser, restore)
            .map_err(|error| format!("Viewport restoration failed: {error}"))?;
        page.signals.viewport_override.set(restore);
    }
    result
}

pub(in crate::browser_platform) fn clear(page: &Page) -> Result<(), String> {
    if page.signals.viewport_override.get().is_none() {
        return Ok(());
    }
    let browser =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    apply(&browser, None)?;
    page.signals.viewport_override.set(None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::dimensions;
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
}
