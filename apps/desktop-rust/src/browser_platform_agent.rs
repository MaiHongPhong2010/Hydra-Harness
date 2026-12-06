//! Execute fixed page operations inside the isolated world of an Agent WebView2 tab.
use serde_json::{Value, json};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::mpsc::sync_channel;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_11},
};
use windows::core::{HSTRING, Interface};
use wry::WebViewExtWindows;

#[path = "browser_agent_input.rs"]
mod input;
#[path = "browser_agent_drag.rs"]
mod drag;
#[path = "browser_agent_drop.rs"]
pub(super) mod drop_action;
#[path = "browser_agent_click.rs"]
mod click;
#[path = "browser_agent_coordinates.rs"]
mod coordinates;
#[path = "browser_agent_capture.rs"]
mod capture;
#[path = "browser_agent_viewport.rs"]
pub(super) mod viewport;
#[path = "browser_agent_ax.rs"]
mod ax;
#[path = "browser_agent_cdp.rs"]
pub(super) mod diagnostics;
#[path = "browser_agent_frame_forms.rs"]
mod frame_forms;
#[path = "browser_agent_frame_pointer.rs"]
mod frame_pointer;
#[path = "browser_agent_cross_frame.rs"]
pub(super) mod cross_frame;

pub(super) fn timestamp() -> String {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetSystemTime};
    let mut time = SYSTEMTIME::default();
    unsafe { GetSystemTime(&mut time); }
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", time.wYear, time.wMonth, time.wDay,
        time.wHour, time.wMinute, time.wSecond, time.wMilliseconds)
}

pub(super) fn cdp(browser: &ICoreWebView2, method: &str, args: Value) -> Result<Value, String> {
    cdp_wait(browser, method, args, None, None)
}

fn main_frame_world(
    browser: &ICoreWebView2,
    signals: &super::Signals,
) -> Result<(String, i64), String> {
    let frame = cdp_with_dialog(browser, "Page.getFrameTree", json!({}), signals)?;
    let frame_id = frame.pointer("/frameTree/frame/id").and_then(Value::as_str)
        .ok_or("Browser document has closed")?;
    let world = cdp_with_dialog(browser, "Page.createIsolatedWorld", json!({
        "frameId": frame_id, "worldName": "Hydra Agent"
    }), signals)?;
    let context = world.get("executionContextId").and_then(Value::as_i64)
        .ok_or("Browser document has closed")?;
    Ok((frame_id.to_owned(), context))
}

fn cdp_notify(browser: &ICoreWebView2, method: &str, args: Value) -> Result<(), String> {
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
    // Cleanup may have to wait for a page dialog. Queue it without pumping another wait.
    unsafe {
        browser.CallDevToolsProtocolMethod(
            &HSTRING::from(method), &HSTRING::from(args.to_string()), &handler,
        )
    }.map_err(|error| error.to_string())
}

fn queue_input_cleanup(browser: &ICoreWebView2, signals: &super::Signals, method: &'static str, args: Value) -> Result<(), String> {
    if !signals.dialog.is_pending() {
        return cdp_notify(browser, method, args);
    }
    let browser = browser.clone();
    signals.dialog.after_dialog(Box::new(move || {
        if let Err(error) = cdp_notify(&browser, method, args) {
            eprintln!("hydra desktop: Browser input cleanup could not queue: {error}");
        }
    }));
    Ok(())
}

pub(super) fn cdp_with_dialog(browser: &ICoreWebView2, method: &str, args: Value, signals: &super::Signals) -> Result<Value, String> {
    cdp_wait(browser, method, args, Some(signals), None)
}

pub(super) fn cdp_wait(browser: &ICoreWebView2, method: &str, args: Value, signals: Option<&super::Signals>, max_bytes: Option<usize>) -> Result<Value, String> {
    cdp_with_session(browser, None, method, args, signals, max_bytes)
}

fn cdp_with_session(
    browser: &ICoreWebView2, session: Option<&str>, method: &str, args: Value,
    signals: Option<&super::Signals>, max_bytes: Option<usize>,
) -> Result<Value, String> {
    if let Some(signals)=signals { super::inflight::check(signals)?; }
    let dialog=signals.map(|signals|&signals.dialog);
    let opened = || json!({"result":{"value":{"success":true,"message":"Page action opened a JavaScript dialog. Use browser_handle_dialog."}}});
    if dialog.is_some_and(|dialog| dialog.is_pending()) { return Ok(opened()); }
    let (send, receive) = sync_channel(1);
    if let Some(signals)=signals {
        let send=send.clone();
        super::inflight::wake_on_revoke(signals,Some(Box::new(move |error| {let _=send.try_send(Err(error));})));
    }
    if let Some(dialog) = dialog {
        let send = send.clone();
        dialog.wake_on_dialog(Some(Box::new(move || { let _ = send.try_send(Ok(opened().to_string())); })));
    }
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, data| {
        let _ = send.try_send(status.map(|_| data).map_err(|error| error.to_string()));
        Ok(())
    }));
    // The method and callback use the WebView2 UI thread.
    let result = (|| {
        let method = HSTRING::from(method);
        let args = HSTRING::from(args.to_string());
        unsafe { match session {
            Some(id) => browser.cast::<ICoreWebView2_11>().and_then(|browser| {
                browser.CallDevToolsProtocolMethodForSession(&HSTRING::from(id), &method, &args, &handler)
            }),
            None => browser.CallDevToolsProtocolMethod(&method, &args, &handler),
        }}.map_err(|error| error.to_string())?;
        webview2_com::wait_with_pump(receive).map_err(|error| error.to_string())?
    })();
    if let Some(dialog) = dialog { dialog.wake_on_dialog(None); }
    if let Some(signals)=signals {
        super::inflight::wake_on_revoke(signals,None);
        super::inflight::check(signals)?;
    }
    let result = result?;
    if max_bytes.is_some_and(|limit| result.len() > limit) {
        return Err("Browser protocol response exceeds the bounded read limit".into());
    }
    serde_json::from_str(&result).map_err(|error| error.to_string())
}

/// Reconcile a provisional navigation against its live controller before restoring bounded evidence.
pub(super) fn console_messages(page: &super::Page, level: &str) -> Result<Value, String> {
    if page.signals.console.borrow().needs_recovery() {
        let result = (|| {
            let browser = unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
            let tree = cdp_with_dialog(&browser, "Page.getFrameTree", json!({}), &page.signals)?;
            super::inflight::check(&page.signals)?;
            let frame = tree.pointer("/frameTree/frame").filter(|frame| frame.get("parentId").is_none());
            let identity = frame.and_then(|frame| Some((frame["id"].as_str()?, frame["loaderId"].as_str()?,
                super::Url::parse(frame["url"].as_str()?).ok()?)));
            let current = super::Url::parse(&page.view.url().map_err(|error| error.to_string())?)
                .map_err(|error| error.to_string())?;
            let origin = current.origin().ascii_serialization();
            let proof = identity.as_ref().filter(|(_, _, url)| url.origin().ascii_serialization() == origin)
                .map(|(id, loader, _)| (*id, *loader, origin.as_str()));
            page.signals.console.borrow_mut().recover(page.signals.document.get(), page.signals.control_revision.get(), proof);
            Ok::<_, String>(())
        })();
        if let Err(error) = result {
            page.signals.console.borrow_mut().recover(page.signals.document.get(), page.signals.control_revision.get(), None);
            return Err(error);
        }
    }
    page.signals.console.borrow().read(level)
}

pub(super) fn perform(page: &super::Page, window: &tauri::WebviewWindow, method: &str, args: &Value,
    fixture: Option<&super::Url>, frame: Option<cross_frame::Authorization<'_>>) -> Result<Value, String> {
    if !matches!(method,"click_element"|"click_at"|"fill_fields"|"fill_field")
        && !(method == "hover_element" && (frame_pointer::observed_ref(args).is_some() || cross_frame::has_refs(args))) {
        return perform_in_document(page,method,args,fixture,frame);
    }
    let browser = unsafe {page.view.controller().CoreWebView2()}.map_err(|error|error.to_string())?;
    let owner = window.hwnd().map_err(|error|error.to_string())?.0;
    input::with_focus_emulation(page,&browser,||capture::with_rendering(&page.view,owner,|hidden| {
        if hidden {
            let (_,context) = main_frame_world(&browser,&page.signals)?;
            if !input::animation_frame(page,&browser,context)? {
                return Err("The hidden Browser page could not render a frame. Observe the page again.".into());
            }
            if page.signals.dialog.is_pending() {return Err("Handle the pending JavaScript dialog before another page action".into());}
        }
        super::inflight::check(&page.signals)?;
        perform_in_document(page,method,args,fixture,frame)
    }))
}

fn perform_in_document(page: &super::Page, method: &str, args: &Value, fixture: Option<&super::Url>,
    frame: Option<cross_frame::Authorization<'_>>) -> Result<Value, String> {
    if method == "find_frame_element" {
        return cross_frame::find(page, frame.ok_or("Iframe search is unavailable")?, args);
    }
    if cross_frame::has_refs(args) {
        return cross_frame::perform_refs(page, method, frame.ok_or("Iframe target is unavailable")?, args);
    }
    if method == "find_element" { page.signals.scoped_find.borrow_mut().take(); }
    if let Some(plan) = frame_forms::plan(method, args)? { return frame_forms::perform(page, plan, frame, args); }
    if args.get("framePermit").is_some() { return Err("The approved iframe form target changed.".into()); }
    if method == "fill_fields" {
        let fields=args["fields"].as_array().filter(|fields| !fields.is_empty() && fields.len()<=32)
            .ok_or("Provide between 1 and 32 form fields")?;
        let total=fields.len();
        for (completed,field) in fields.iter().enumerate() {
            let result=perform_in_document(page,"fill_field",field,None,None)
                .map_err(|error|format!("Batch stopped after confirming {completed} of {total} fields. Earlier fields may already be applied. {error}"))?;
            if page.signals.dialog.is_pending() {
                return Ok(json!({"success":false,"message":format!("Batch stopped after confirming {completed} of {total} fields. Earlier fields may already be applied. Handle the JavaScript dialog before continuing. Use browser_handle_dialog.")}));
            }
            if result["success"]!=true {
                return Ok(json!({"success":false,"message":format!("Batch stopped after confirming {completed} of {total} fields. Earlier fields may already be applied. {}",result["message"].as_str().unwrap_or("The field could not be confirmed"))}));
            }
        }
        return Ok(json!({"success":true,"message":format!("Filled {total} browser fields.")}));
    }
    if method == "drag_element" { return drag::perform(page, args); }
    let view = &page.view;
    let document = page.signals.document.get();
    let control_revision = page.signals.control_revision.get();
    let snapshot_url = if method == "snapshot" { Some(view.url().map_err(|error| error.to_string())?) } else { None };
    let browser = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    if page.signals.paused.get() {
        return Err("The user took over this Browser. Wait for them to return control.".into());
    }
    let (frame_id, context) = main_frame_world(&browser, &page.signals)?;
    let frame_id = frame_id.as_str();
    if page.signals.document.get() != document {
        return Err("Browser document changed; observe the page again".into());
    }
    if page.signals.paused.get() {
        return Err("The user took over this Browser. Wait for them to return control.".into());
    }
    page.signals.feedback_context.set(Some(context));
    if matches!(method, "click_element" | "hover_element") {
        if let Some(target) = frame_pointer::observed_ref(args) {
            return frame_pointer::perform(page, &browser, context, method, args, target);
        }
    }
    if method == "click_at" {
        return input::with_focus_emulation(page, &browser, || {
            if let Some(fixture) = fixture {
                let current = view.url().map_err(|error| error.to_string())?;
                let current = super::Url::parse(&current).map_err(|error| error.to_string())?;
                if current.origin() != fixture.origin() {
                    return Err("Coordinate smoke input requires its private loopback page".into());
                }
                cdp_with_dialog(&browser, "Runtime.evaluate", json!({
                    "contextId": context, "awaitPromise": true, "returnByValue": true,
                    "expression": "fetch('/coordinate/hold').then(response => response.ok)",
                }), &page.signals)?;
            }
            let point = coordinates::prepare(page, &browser, context, frame_id, args)?;
            let result = click::perform(page, &browser, context, point.clone());
            if result.as_ref().is_ok_and(|result| result["success"] == true)
                && !page.signals.dialog.is_pending() && page.signals.document.get() == document && !page.signals.paused.get() {
                show_feedback(&browser, &page.signals, context, json!({"kind":"click","x":point["x"],"y":point["y"]}));
            }
            result
        });
    }
    if method == "press" {
        let value = input::with_focus_emulation(page, &browser, || {
            let _popup_input = super::popup::input(page);
            input::press(&browser, args, &page.signals)
        })?;
        if page.signals.document.get() == document && !page.signals.paused.get() {
            show_feedback(&browser, &page.signals, context, json!({"kind":"key"}));
        }
        return Ok(value);
    }
    let mut command = args.as_object().cloned().unwrap_or_default();
    command.insert("method".into(), json!(method));
    command.insert("document".into(), json!(document));
    command.insert("controlRevision".into(), json!(control_revision));
    if method == "snapshot" { command.insert("structuredSnapshot".into(), json!(true)); }
    let frame_owner = if page.signals.loading.get() { "undefined" } else { frame_forms::OWNER };
    let expression = format!("{}(Object.assign({}, {{feedback: {}, find: {}, frameOwner: {frame_owner}}}))",
        include_str!("browser_agent_page.js"), Value::Object(command), include_str!("browser_agent_feedback.js"),
        include_str!("browser_agent_find.js"));
    let mut evaluation = json!({
        "expression": expression, "contextId": context, "returnByValue": true
    });
    if method == "find_element" { evaluation["timeout"] = json!(1000); }
    let result = cdp_with_dialog(&browser, "Runtime.evaluate", evaluation, &page.signals)?;
    if page.signals.document.get() != document || page.signals.control_revision.get() != control_revision {
        return Err("Browser document changed; observe the page again".into());
    }
    let mut value = result.pointer("/result/value").cloned().ok_or_else(|| "Browser document could not be read".to_string())?;
    if page.signals.paused.get() {
        clear_feedback(page);
        return Err("The user took over this Browser. Wait for them to return control.".into());
    }
    if page.signals.dialog.is_pending() { return Ok(value); }
    if let Some(text) = value["editableText"].as_str() {
        let result = input::replace_editable(page, &browser, None, text, |method| {
            cdp_with_dialog(&browser, "Runtime.evaluate", json!({
                "contextId":context,"returnByValue":true,
                "expression":format!("{}({})",include_str!("browser_agent_page.js"),json!({"method":method,"document":document})),
            }), &page.signals).and_then(|result| result.pointer("/result/value").cloned().ok_or_else(|| "The editor could not be confirmed".into()))
        });
        let _ = queue_input_cleanup(&browser, &page.signals, "Runtime.evaluate", json!({
            "contextId":context,"expression":"delete globalThis.__hydraBrowserEditable",
        }));
        if result.as_ref().is_ok_and(|result| result["success"] == true) && page.signals.document.get() == document && !page.signals.paused.get() {
            show_feedback(&browser, &page.signals, context, json!({"kind":"type"}));
        }
        return result;
    }
    let checked_fill=value["fillChecked"].is_boolean();
    if method == "click_element" || checked_fill {
        let result=(|| {
            let result = if value["success"] == true {
                input::with_focus_emulation(page, &browser, || click::perform(page, &browser, context, value.clone()))?
            } else {
                value.clone()
            };
            if checked_fill && result["success"]==true && !page.signals.dialog.is_pending() {
                let verified=cdp_with_dialog(&browser,"Runtime.evaluate",json!({"contextId":context,"returnByValue":true,
                    "expression":format!("{}({})",include_str!("browser_agent_page.js"),json!({"method":"verify_fill","document":document}))}),&page.signals)?;
                return verified.pointer("/result/value").cloned().ok_or_else(||"The checked field could not be confirmed".into());
            }
            Ok(result)
        })();
        if checked_fill {
            let _=queue_input_cleanup(&browser,&page.signals,"Runtime.evaluate",json!({"contextId":context,"expression":"delete globalThis.__hydraBrowserFill"}));
        }
        if result.as_ref().is_ok_and(|result|result["success"]==true) && !page.signals.dialog.is_pending() && page.signals.document.get() == document && !page.signals.paused.get() {
            show_feedback(&browser, &page.signals, context, json!({"kind":"click","x":value["x"],"y":value["y"]}));
        }
        return result;
    }
    if method == "snapshot" {
        if page.signals.loading.get() {
            value["text"] = json!("Page loading; accessibility context pending. Observe again after it settles.");
            return Ok(value);
        }
        let tree = cdp_wait(&browser, "Accessibility.getFullAXTree", json!({"frameId":frame_id,"depth":6}),
            Some(&page.signals), Some(ax::MAX_RESPONSE_BYTES));
        let current = super::inflight::check(&page.signals).and_then(|()| {
            if page.signals.loading.get() || view.url().ok().as_ref() != snapshot_url.as_ref() {
                return Err("Browser document changed; observe the page again".into());
            }
            Ok(())
        });
        if let Err(error) = current {
            let _ = queue_input_cleanup(&browser, &page.signals, "Runtime.evaluate", json!({
                "expression":"delete globalThis.__hydraBrowserElements", "contextId":context,
            }));
            return Err(error);
        }
        if page.signals.dialog.is_pending() { return Ok(Value::Null); }
        value["text"] = json!(match tree {
            Ok(tree) => ax::context(&tree, frame_id).unwrap_or_else(|_| {
                "Accessibility context unavailable; observed DOM controls only. Use browser_find for page text.".into()
            }),
            Err(_) => "Accessibility read unavailable or exceeds its limit; observed DOM controls only. Use browser_find for page text.".into(),
        });
        return Ok(value);
    }
    if method == "hover_element" {
        if value["success"] != true { return Ok(value); }
        let result = input::with_focus_emulation(page, &browser, || input::hover(&browser, value.clone(), &page.signals))?;
        if result["success"] == true && page.signals.document.get() == document && !page.signals.paused.get() {
            show_feedback(&browser, &page.signals, context, json!({"kind":"hover","x":value["x"],"y":value["y"]}));
        }
        Ok(result)
    } else { Ok(value) }
}

fn show_feedback(browser: &ICoreWebView2, signals: &super::Signals, context: i64, update: Value) {
    let result = cdp_with_dialog(browser, "Runtime.evaluate", json!({
        "expression":format!("{}({update})",include_str!("browser_agent_feedback.js")),
        "contextId":context,"returnByValue":true,
    }), signals);
    if result.is_err() { eprintln!("hydra desktop: Browser input feedback could not update"); }
}

pub(super) fn clear_feedback(page: &super::Page) {
    let Some(context) = page.signals.feedback_context.take() else { return; };
    if let Ok(browser) = unsafe { page.view.controller().CoreWebView2() } {
        let _ = queue_input_cleanup(&browser, &page.signals, "Runtime.evaluate", json!({
            "expression":format!("{}({{kind:'clear'}})",include_str!("browser_agent_feedback.js")),
            "contextId":context,"returnByValue":true,
        }));
    }
}

pub(super) fn popup_smoke_input(page: &super::Page, window: &tauri::WebviewWindow) -> Result<(), String> {
    let browser = unsafe {page.view.controller().CoreWebView2()}.map_err(|error|error.to_string())?;
    let owner = window.hwnd().map_err(|error|error.to_string())?.0;
    let document = page.signals.document.get();
    let revision = page.signals.control_revision.get();
    let check = || {
        if !page.signals.paused.get() || page.signals.document.get() != document
            || page.signals.control_revision.get() != revision {
            return Err("The taken-over popup fixture page changed".to_string());
        }
        Ok(())
    };
    capture::with_rendering(&page.view,owner,|hidden| {
        cdp(&browser,"Emulation.setFocusEmulationEnabled",json!({"enabled":true}))?;
        let result = (|| {
            if hidden {
                let frame = cdp(&browser,"Runtime.evaluate",json!({"awaitPromise":true,"returnByValue":true,
                    "expression":"new Promise(r=>{const t=setTimeout(()=>r(false),2000);requestAnimationFrame(()=>{clearTimeout(t);r(true)})})"}))?;
                if frame.pointer("/result/value") != Some(&Value::Bool(true)) { return Err("The popup fixture did not render a frame".into()); }
            }
            check()?;
            let point = cdp(&browser,"Runtime.evaluate",json!({"returnByValue":true,
                "expression":"(()=>{const e=document.getElementById('manual-popup');if(!e)return null;e.scrollIntoView({block:'center',inline:'center'});const r=e.getBoundingClientRect(),x=r.x+r.width/2,y=r.y+r.height/2;return document.elementFromPoint(x,y)===e?{x,y}:null})()"}))?;
            let point = &point["result"]["value"];
            let x = point["x"].as_f64().filter(|value|value.is_finite()&&*value>=0.0).ok_or("Popup fixture link is unavailable")?;
            let y = point["y"].as_f64().filter(|value|value.is_finite()&&*value>=0.0).ok_or("Popup fixture link is unavailable")?;
            for (kind,buttons) in [("mouseMoved",0),("mousePressed",1),("mouseReleased",0)] {
                check()?;
                cdp(&browser,"Input.dispatchMouseEvent",json!({"type":kind,"x":x,"y":y,"button":"left","buttons":buttons,"clickCount":1}))?;
            }
            check()
        })();
        if result.is_err() {
            let _ = cdp(&browser,"Input.dispatchMouseEvent",json!({"type":"mouseReleased","x":-1,"y":-1,"button":"left","buttons":0,"clickCount":1}));
        }
        let cleanup=cdp(&browser,"Emulation.setFocusEmulationEnabled",json!({"enabled":false}));
        result.and_then(|()|cleanup.map(|_|()))
    })
}

fn screenshot_region(metrics: &Value, args: &Value) -> Result<(&'static str, Value), String> {
    let full = match &args["fullPage"] {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) => true,
        _ => return Err("fullPage must be a boolean".into()),
    };
    let viewport = &metrics["cssVisualViewport"];
    let content = &metrics["cssContentSize"];
    let dimension = |area: &Value, key: &str| {
        area[key].as_f64().filter(|value| value.is_finite() && *value >= 1.0 && *value <= 100_000.0)
            .ok_or("Browser screenshot bounds are unavailable or too large")
    };
    let position = |area: &Value, key: &str| {
        area[key].as_f64().filter(|value| value.is_finite())
            .ok_or("Browser screenshot position is unavailable")
    };
    dimension(viewport,"clientWidth")?;
    dimension(viewport,"clientHeight")?;
    position(viewport,"pageX")?;
    position(viewport,"pageY")?;
    let clip = &args["clip"];
    let (mode, x, y, width, height) = if full && clip.is_null() {
        ("full-page", position(content, "x")?, position(content, "y")?,
            dimension(content, "width")?.ceil(), dimension(content, "height")?.ceil())
    } else {
        let x = position(viewport, "pageX")?;
        let y = position(viewport, "pageY")?;
        let viewport_width = dimension(viewport, "clientWidth")?;
        let viewport_height = dimension(viewport, "clientHeight")?;
        if clip.is_null() {
            ("viewport", x, y, viewport_width, viewport_height)
        } else {
            let invalid = "clip must be a non-negative integer rectangle up to 10000 pixels";
            if full || !clip.is_object() {
                return Err(invalid.into());
            }
            let clip_position = |key: &str| clip[key].as_u64().filter(|value| *value <= 9_007_199_254_740_991)
                .map(|value| value as f64).ok_or(invalid);
            let clip_size = |key: &str| clip[key].as_u64().filter(|value| (1..=10_000).contains(value))
                .map(|value| value as f64).ok_or(invalid);
            let (left, top) = (clip_position("x")?, clip_position("y")?);
            let (width, height) = (clip_size("width")?, clip_size("height")?);
            if left + width > viewport_width || top + height > viewport_height {
                return Err("The screenshot clip must fit inside the visible viewport".into());
            }
            ("clip", x + left, y + top, width, height)
        }
    };
    let scale = (1000.0 / width.max(height)).min(1.0);
    Ok((mode, json!({ "x": x, "y": y, "width": width, "height": height, "scale": scale })))
}

pub(super) fn screenshot(page: &super::Page, window: &tauri::WebviewWindow, tab: u32, args: &Value) -> Result<Value, String> {
    let view = &page.view;
    let url = view.url().map_err(|error| error.to_string())?;
    let document = page.signals.document.get();
    let check_page = || {
        if page.signals.paused.get() {
            return Err("The user took over this Browser. Wait for them to return control.");
        }
        if page.signals.dialog.is_pending() {
            return Err("Answer the JavaScript dialog before capturing a Browser screenshot.");
        }
        if page.signals.loading.get() || page.signals.document.get() != document
            || view.url().ok().as_deref() != Some(url.as_str()) {
            return Err("Browser document changed; observe the page again");
        }
        Ok(())
    };
    check_page()?;
    let browser = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let owner = window.hwnd().map_err(|error| error.to_string())?.0;
    let (mode, clip, metrics, data, needs_fresh_viewport) = capture::with_rendering(view, owner, |_| {
        check_page()?;
        let bounds = view.bounds().map_err(|error| error.to_string())?;
        let metrics = cdp_with_dialog(&browser, "Page.getLayoutMetrics", json!({}), &page.signals)?;
        check_page()?;
        let (mode, clip) = screenshot_region(&metrics, args)?;
        let data = cdp_with_dialog(&browser, "Page.captureScreenshot", json!({
            "format": "png", "captureBeyondViewport": mode == "full-page", "clip": clip,
        }), &page.signals)?;
        check_page()?;
        let current = cdp_with_dialog(&browser, "Page.getLayoutMetrics", json!({}), &page.signals)?;
        check_page()?;
        let before = &metrics["cssVisualViewport"];
        let after = &current["cssVisualViewport"];
        let unchanged = |key: &str| before[key].as_f64() == after[key].as_f64();
        let stable = ["pageX", "pageY", "clientHeight", "scale", "zoom"].into_iter().all(unchanged)
            && view.bounds().map_err(|error| error.to_string())? == bounds;
        let width_changed = !unchanged("clientWidth");
        // Full-document CDP mode can temporarily remove the vertical scrollbar.
        let scrollbar_hidden = mode == "full-page" && width_changed
            && before["clientWidth"].as_f64().zip(after["clientWidth"].as_f64())
                .is_some_and(|(before, after)| after > before)
            && metrics["cssContentSize"]["height"].as_f64().zip(before["clientHeight"].as_f64())
                .is_some_and(|(content, viewport)| content > viewport);
        if !stable || (width_changed && !scrollbar_hidden) {
            return Err("Browser viewport changed during capture; take another screenshot".into());
        }
        Ok((mode, clip, metrics, data, scrollbar_hidden))
    })?;
    check_page()?;
    let encoded = data["data"].as_str().filter(|data| data.len() <= 4_666_668)
        .ok_or("Browser screenshot is too large")?;
    let png = STANDARD.decode(encoded).map_err(|error| error.to_string())?;
    let kind = png.get(12..16).unwrap_or_default();
    if kind != b"IHDR" || png.len() > 3_500_000 || png.len() < 24 {
        return Err("Browser screenshot is invalid".into());
    }
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    if !(1..=2000).contains(&width) || !(1..=2000).contains(&height) {
        return Err("Browser screenshot is outside the supported size".into());
    }
    let mut title = windows::core::PWSTR::null();
    unsafe { browser.DocumentTitle(&mut title) }.map_err(|error| error.to_string())?;
    let mut screenshot = json!({
        "mediaType": "image/png", "data": encoded, "bytes": png.len(),
        "width": width, "height": height,
        "tabId": tab, "mode": mode, "url": url,
        "title": webview2_com::take_pwstr(title), "capturedAt": timestamp(),
        "coordinates": {
            "viewport":{"width":metrics["cssVisualViewport"]["clientWidth"],"height":metrics["cssVisualViewport"]["clientHeight"]},
            "region":{"x":clip["x"].as_f64().unwrap()-metrics["cssVisualViewport"]["pageX"].as_f64().unwrap(),
                "y":clip["y"].as_f64().unwrap()-metrics["cssVisualViewport"]["pageY"].as_f64().unwrap(),
                "width":clip["width"],"height":clip["height"]}
        }
    });
    if needs_fresh_viewport {
        screenshot["coordinates"]["requiresFreshViewport"] = json!(true);
    }
    if mode == "clip" {
        screenshot["clip"] = args["clip"].clone();
    }
    Ok(screenshot)
}

#[cfg(test)]
mod tests {
    use super::screenshot_region;
    use serde_json::json;

    #[test]
    fn converts_viewport_clips_to_document_coordinates() {
        let metrics = json!({
            "cssVisualViewport": {"pageX": 12, "pageY": 240, "clientWidth": 800, "clientHeight": 500},
            "cssContentSize": {"x": 0, "y": 0, "width": 900, "height": 2500},
        });
        let (mode, viewport) = screenshot_region(&metrics, &json!({})).unwrap();
        assert_eq!(mode, "viewport");
        assert_eq!(viewport, json!({"x":12.0,"y":240.0,"width":800.0,"height":500.0,"scale":1.0}));
        let (mode, clip) = screenshot_region(&metrics, &json!({"clip":{"x":5,"y":10,"width":80,"height":40}})).unwrap();
        assert_eq!(mode, "clip");
        assert_eq!(clip, json!({"x":17.0,"y":250.0,"width":80.0,"height":40.0,"scale":1.0}));
        let (mode, full) = screenshot_region(&metrics, &json!({"fullPage":true})).unwrap();
        assert_eq!(mode, "full-page");
        assert_eq!(full, json!({"x":0.0,"y":0.0,"width":900.0,"height":2500.0,"scale":0.4}));
        assert!(screenshot_region(&metrics, &json!({"clip":{"x":799,"y":0,"width":2,"height":1}})).is_err());
        assert!(screenshot_region(&metrics, &json!({"fullPage":true,"clip":{"x":0,"y":0,"width":1,"height":1}})).is_err());
        assert!(screenshot_region(&metrics, &json!({"clip":{"x":0.5,"y":0,"width":1,"height":1}})).is_err());
    }
}
