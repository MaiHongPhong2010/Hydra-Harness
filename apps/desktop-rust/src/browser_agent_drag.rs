//! A bounded in-page pointer gesture with cancellation and button cleanup.
use super::{cdp_with_dialog, queue_input_cleanup};
use super::super::{Page, Signals, inflight};
use serde_json::{json, Value};
use std::{cell::RefCell, rc::Rc};
use webview2_com::{DevToolsProtocolEventReceivedEventHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2, take_pwstr};
use windows::core::{BOOL, HSTRING, PWSTR};
use wry::WebViewExtWindows;

fn evaluation(context: i64, command: Value) -> Value {
    json!({"contextId":context,"returnByValue":true,
        "expression":format!("{}({command})",include_str!("browser_agent_drag.js"))})
}

fn evaluate(browser: &ICoreWebView2, signals: &Signals, context: i64, command: Value) -> Result<Value, String> {
    let result = cdp_with_dialog(browser, "Runtime.evaluate", evaluation(context, command), signals)?;
    if signals.dialog.is_pending() { return Err("The drag opened a JavaScript dialog. Use browser_handle_dialog.".into()); }
    let value = result.pointer("/result/value").cloned().ok_or("The drag document is unavailable")?;
    if value["success"] != true {
        return Err(value["message"].as_str().unwrap_or("The drag targets are unavailable").into());
    }
    Ok(value)
}

pub(super) fn perform(page: &Page, args: &Value) -> Result<Value, String> {
    let document = page.signals.document.get();
    let guard = inflight::guard(&page.signals)?;
    let check = || {
        guard.check()?;
        if page.signals.loading.get() {
            return Err("Browser document changed; observe the page again".to_string());
        }
        if page.signals.dialog.is_pending() { return Err("The drag opened a JavaScript dialog. Use browser_handle_dialog.".into()); }
        Ok(())
    };
    check()?;
    let browser = unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let frame = cdp_with_dialog(&browser, "Page.getFrameTree", json!({}), &page.signals)?;
    check()?;
    let frame = frame.pointer("/frameTree/frame/id").and_then(Value::as_str).ok_or("Browser document has closed")?;
    let world = cdp_with_dialog(&browser, "Page.createIsolatedWorld", json!({"frameId":frame,"worldName":"Hydra Agent"}), &page.signals)?;
    let context = world["executionContextId"].as_i64().ok_or("Browser document has closed")?;
    check()?;
    let data = Rc::new(RefCell::new(None::<Result<Value, String>>));
    let observed = Rc::clone(&data);
    let receiver = unsafe { browser.GetDevToolsProtocolEventReceiver(&HSTRING::from("Input.dragIntercepted")) }
        .map_err(|error| error.to_string())?;
    let mut token = 0;
    unsafe {
        receiver.add_DevToolsProtocolEventReceived(&DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut value = PWSTR::null();
                args.ParameterObjectAsJson(&mut value)?;
                let payload = take_pwstr(value);
                *observed.borrow_mut() = Some(if payload.len() > 65_536 {
                    Err("Drag data exceeds the supported size".into())
                } else {
                    serde_json::from_str::<Value>(&payload).ok()
                        .and_then(|event| event.get("data").filter(|data| data.is_object()).cloned())
                        .ok_or_else(|| "Browser drag data is invalid".into())
                });
            }
            Ok(())
        })), &mut token).map_err(|error| error.to_string())?;
    }
    let result = (|| {
        let points = evaluate(&browser, &page.signals, context, json!({"phase":"prepare","document":document,
            "startIndex":args["startIndex"],"endIndex":args["endIndex"]}))?;
        super::input::with_focus_emulation(page, &browser, || {
            let mut visible = BOOL::default();
            unsafe { page.view.controller().IsVisible(&mut visible) }.map_err(|error| error.to_string())?;
            check()?;
            gesture(&points, &data, visible.as_bool(), |method, args| {
                check()?;
                cdp_with_dialog(&browser, method, args, &page.signals)?;
                check()
            }, |method, args| queue_input_cleanup(&browser, &page.signals, method, args), |starting| {
                check()?;
                evaluate(&browser, &page.signals, context, json!({"phase":if starting {"start"} else {"validate"},"document":document}))?;
                check()
            })
        })
    })();
    let removed = unsafe { receiver.remove_DevToolsProtocolEventReceived(token) }.map_err(|error| error.to_string());
    let _ = queue_input_cleanup(&browser, &page.signals, "Runtime.evaluate", evaluation(context, json!({"phase":"clear"})));
    result?;
    removed?;
    check()?;
    Ok(json!({"success":true,"message":"Dragged element"}))
}

fn gesture(points: &Value, data: &Rc<RefCell<Option<Result<Value, String>>>>, visible: bool,
    mut send: impl FnMut(&str, Value) -> Result<(), String>,
    mut cleanup: impl FnMut(&'static str, Value) -> Result<(), String>,
    mut validate: impl FnMut(bool) -> Result<(), String>) -> Result<(), String> {
    let coordinate = |point: &str, axis: &str| points[point][axis].as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0).ok_or("Invalid drag coordinates".to_string());
    let (sx, sy, ex, ey) = (coordinate("start","x")?,coordinate("start","y")?,coordinate("end","x")?,coordinate("end","y")?);
    let mut pressed = false;
    let mut position = (sx, sy);
    let result = (|| {
        validate(true)?;
        send("Input.setInterceptDrags", json!({"enabled":true}))?;
        send("Input.dispatchMouseEvent", json!({"type":"mouseMoved","x":sx,"y":sy}))?;
        validate(true)?;
        pressed = true;
        send("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":sx,"y":sy,"button":"left","buttons":1,"clickCount":1}))?;
        let steps: u32 = if visible { 12 } else { 4 };
        for step in 1..=steps {
            validate(false)?;
            let t = f64::from(step) / f64::from(steps);
            position = (sx+(ex-sx)*t,sy+(ey-sy)*t);
            send("Input.dispatchMouseEvent", json!({"type":"mouseMoved","x":position.0,"y":position.1,"button":"left","buttons":1}))?;
            if data.borrow().is_some() { break; }
        }
        let intercepted = data.borrow().clone().transpose()?;
        if let Some(data) = intercepted.as_ref() {
            if data.get("files").and_then(Value::as_array).is_some_and(|files| !files.is_empty()) {
                return Err("File dragging is unavailable. Use the approved upload tool.".into());
            }
            position = (ex, ey);
            for kind in ["dragEnter", "dragOver", "drop"] {
                validate(false)?;
                send("Input.dispatchDragEvent", json!({"type":kind,"x":ex,"y":ey,"data":data}))?;
            }
        } else { validate(false)?; }
        send("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":position.0,"y":position.1,
            "button":"left","buttons":0,"clickCount":1}))?;
        pressed = false;
        Ok(())
    })();
    let mut failures = Vec::new();
    if result.is_err() {
        if let Err(error) = cleanup("Input.cancelDragging", json!({})) { failures.push(error); }
    }
    if pressed {
        if let Err(error) = cleanup("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":-1,"y":-1,
            "button":"left","buttons":0,"clickCount":1})) {
            failures.push(error);
        }
    }
    if let Err(error) = cleanup("Input.setInterceptDrags", json!({"enabled":false})) { failures.push(error); }
    match (result, failures.is_empty()) {
        (Err(error), false) => Err(format!("{error}; drag input cleanup failed: {}", failures.join("; "))),
        (Err(error), true) => Err(error),
        (Ok(()), false) => Err(format!("Drag input cleanup failed: {}",failures.join("; "))),
        (Ok(()), true) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_gesture_uses_four_directional_moves_and_releases_at_the_endpoint() {
        for (visible, steps) in [(true, 12), (false, 4)] {
            let points = json!({"start":{"x":10,"y":20},"end":{"x":100,"y":200}});
            let data = Rc::new(RefCell::new(None));
            let calls = RefCell::new(Vec::new());
            let mut checks = Vec::new();
            let record = |method: &str, args| { calls.borrow_mut().push((method.to_string(),args)); Ok(()) };
            gesture(&points, &data, visible, record, record, |starting| { checks.push(starting); Ok(()) }).unwrap();
            assert_eq!(checks, [vec![true, true], vec![false; steps + 1]].concat());
            let calls = calls.into_inner();
            let moves = calls.iter().filter(|(_,args)| args["type"] == "mouseMoved").map(|(_,args)| args).collect::<Vec<_>>();
            assert_eq!(moves.len(), steps + 1);
            assert_eq!((moves[0]["x"].as_f64(),moves[0]["y"].as_f64()), (Some(10.),Some(20.)));
            assert_eq!((moves.last().unwrap()["x"].as_f64(),moves.last().unwrap()["y"].as_f64()), (Some(100.),Some(200.)));
            assert!(moves[1..].iter().all(|args| args["buttons"] == 1));
            let release = calls.iter().find(|(_,args)| args["type"] == "mouseReleased").unwrap();
            assert_eq!(release.1, json!({"type":"mouseReleased","x":100.0,"y":200.0,"button":"left","buttons":0,"clickCount":1}));
            assert_eq!(calls.last().unwrap().1["enabled"], false);
        }
    }

    #[test]
    fn cancellation_releases_button_and_disables_drag_interception() {
        let points = json!({"start":{"x":10,"y":20},"end":{"x":100,"y":200}});
        let data = Rc::new(RefCell::new(None));
        let calls = RefCell::new(Vec::new());
        let mut checks = 0;
        let record = |method: &str, args| { calls.borrow_mut().push((method.to_string(),args)); Ok(()) };
        let result = gesture(&points, &data, false, record, record, |_| {
            checks += 1;
            if checks == 4 { Err("takeover".into()) } else { Ok(()) }
        });
        assert!(result.is_err());
        let calls = calls.into_inner();
        assert!(calls.iter().any(|(method,_)|method=="Input.cancelDragging"));
        assert!(calls.iter().any(|(_,args)|args["type"]=="mouseReleased" && args["buttons"]==0 && args["x"] == -1));
        assert_eq!(calls.last().unwrap().1["enabled"],false);
    }

    #[test]
    fn file_drag_payload_is_cancelled_without_dispatching_a_drop() {
        let points = json!({"start":{"x":10,"y":20},"end":{"x":100,"y":200}});
        let data = Rc::new(RefCell::new(Some(Ok(json!({"files":["synthetic.txt"]})))));
        let calls = RefCell::new(Vec::new());
        let record = |method: &str, args| { calls.borrow_mut().push((method.to_string(),args)); Ok(()) };
        let result = gesture(&points, &data, true, record, record, |_| Ok(()));
        assert!(result.unwrap_err().contains("File dragging is unavailable"));
        let calls = calls.into_inner();
        assert!(!calls.iter().any(|(method,_)|method=="Input.dispatchDragEvent"));
        assert!(calls.iter().any(|(_,args)|args["type"]=="mouseReleased"));
        assert_eq!(calls.last().unwrap().1["enabled"],false);
    }
}
