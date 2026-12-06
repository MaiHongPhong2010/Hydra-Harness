//! Same-origin direct-child form actions retain the iframe owner and both document loaders.
use super::super::{Page, inflight};
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

#[path = "browser_frame_form_target.rs"]
mod target;
pub(super) use target::{Plan, plan, frame_path, prepared_fields};
use target::CHANGED;
pub(super) const OWNER: &str = include_str!("browser_agent_frame_owner.js");
const OBJECT_GROUP: &str = "Hydra Agent iframe form";

struct Objects<'a> {
    browser: &'a ICoreWebView2,
    page: &'a Page,
}
impl Drop for Objects<'_> {
    fn drop(&mut self) {
        if let Err(error) = super::queue_input_cleanup(self.browser, &self.page.signals, "Runtime.releaseObjectGroup", json!({"objectGroup":OBJECT_GROUP})) {
            eprintln!("hydra desktop: iframe owner cleanup could not queue: {error}");
        }
    }
}

fn current(page: &Page, authority: &inflight::Guard, document: u32, control: u32, url: &str) -> Result<(), String> {
    authority.check()?;
    if document == 0 || control == u32::MAX || page.signals.document.get() != document || page.signals.control_revision.get() != control
        || page.signals.loading.get() || page.signals.dialog.is_pending() || page.view.url().ok().as_deref() != Some(url) {
        return Err(CHANGED.into());
    }
    Ok(())
}

pub(super) fn perform(page: &Page, plan: target::Plan, authorization: Option<super::cross_frame::Authorization<'_>>, args: &Value) -> Result<Value, String> {
    if args.get("framePermit").is_some() || plan.frames.len() > 1 {
        return super::cross_frame::perform(page, plan, authorization.ok_or("The iframe approval is unavailable")?, args);
    }
    let selector = &plan.frames[0];
    let authority = inflight::guard(&page.signals)?;
    let document = page.signals.document.get();
    let control = page.signals.control_revision.get();
    let url = page.view.url().map_err(|error| error.to_string())?;
    let check = || current(page, &authority, document, control, &url);
    check()?;
    let root_url = super::super::Url::parse(&url).map_err(|_| CHANGED)?;
    if !matches!(root_url.scheme(), "http" | "https") || !root_url.username().is_empty() || root_url.password().is_some() {
        return Err("Iframe forms require an approved HTTP(S) page".into());
    }
    let browser = unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let read = |method: &str, args: Value| {
        check()?;
        let result = super::cdp_wait(&browser, method, args, Some(&page.signals), Some(128 * 1024));
        check()?;
        result
    };
    let (_, root_context) = super::main_frame_world(&browser, &page.signals)?;
    check()?;
    // One active native call owns this controller; group cleanup also covers an interrupted callback.
    let _objects = Objects { browser: &browser, page };
    let resolved = read("Runtime.evaluate", json!({
        "contextId":root_context,"returnByValue":false,"objectGroup":OBJECT_GROUP,
        "expression":format!("{}.call(null,{})", OWNER, json!(selector)),
    }))?;
    let Some(scope) = resolved.pointer("/result/objectId").and_then(Value::as_str) else {
        if let Some(authorization) = authorization.filter(|_| args["frameApprovalSupported"] == true) {
            return super::cross_frame::perform(page, plan, authorization, args);
        }
        return Err("Choose one visible, loaded same-origin HTTP(S) iframe".into());
    };
    let owner_arguments = || json!({
        "objectId":scope,"returnByValue":true,
        "functionDeclaration":format!("function (selector) {{ return {}.call(this, selector, this.url) }}", OWNER),
        "arguments":[{"value":selector}],
    });
    let owner_state = |value: &Value| match value.pointer("/result/value") {
        Some(Value::Bool(true)) => Some(true), Some(Value::Null | Value::Bool(false)) => Some(false), _ => None,
    };
    // Destroyed iframe handles can fail while the retained root world still proves their invalidation.
    let object_read = |method: &str, args: Value, pin: Option<&target::Pin>| {
        let result = read(method, args);
        let Err(error) = result else { return result };
        check()?;
        let tree = read("Page.getFrameTree", json!({})).ok();
        check()?;
        let frames = pin.and_then(|pin| tree.as_ref().and_then(|tree| pin.frames_current(tree)));
        let owner = if frames == Some(false) { None } else {
            read("Runtime.callFunctionOn", owner_arguments()).ok().as_ref().and_then(owner_state)
        };
        Err(target::object_error(error, check(), frames, owner))
    };
    let resolved_owner = object_read("Runtime.callFunctionOn", json!({
        "objectId":scope,"functionDeclaration":"function () { return this.owner }","returnByValue":false,
    }), None)?;
    let object = resolved_owner.pointer("/result/objectId").and_then(Value::as_str)
        .filter(|_| resolved_owner.pointer("/result/subtype").and_then(Value::as_str) == Some("node"))
        .ok_or(CHANGED)?.to_owned();
    let description = object_read("DOM.describeNode", json!({"objectId":object,"depth":0}), None)?;
    let child_id = description.pointer("/node/frameId").and_then(Value::as_str).ok_or(CHANGED)?;
    let owner_node = description.pointer("/node/backendNodeId").and_then(Value::as_i64).filter(|id| *id > 0).ok_or(CHANGED)?;
    let tree = read("Page.getFrameTree", json!({}))?;
    let (root, child) = target::documents(&tree, child_id)?;
    let approved = |value: &str| super::super::Url::parse(value).ok().is_some_and(|value| {
        matches!(value.scheme(), "http" | "https") && value.username().is_empty() && value.password().is_none()
            && value.origin() == root_url.origin()
    });
    if !approved(&root.url) || !approved(&child.url)
        || super::super::Url::parse(&root.url_with_fragment()).ok().as_ref() != Some(&root_url) {
        return Err("Iframe forms require the same HTTP(S) origin as the approved page".into());
    }
    let pin = target::Pin { document, control, root, child, owner_node };
    let validate = || -> Result<(), String> {
        check()?;
        let tree = read("Page.getFrameTree", json!({}))?;
        pin.check_frames(page.signals.document.get(), page.signals.control_revision.get(), &tree)?;
        let valid = object_read("Runtime.callFunctionOn", owner_arguments(), Some(&pin))?;
        if owner_state(&valid) != Some(true) { return Err(CHANGED.into()); }
        let description = object_read("DOM.describeNode", json!({"objectId":object,"depth":0}), Some(&pin))?;
        pin.check(page.signals.document.get(), page.signals.control_revision.get(), &tree, &description)?;
        check()
    };
    validate()?;
    let world = object_read("Page.createIsolatedWorld", json!({"frameId":pin.child.id,"worldName":"Hydra Agent"}), Some(&pin))?;
    let context = world["executionContextId"].as_i64().filter(|id| *id > 0).ok_or(CHANGED)?;
    validate()?;
    // Retain a callable in this world; later writes never retarget a reused numeric context ID.
    let action = object_read("Runtime.evaluate", json!({
        "contextId":context,"returnByValue":false,"objectGroup":OBJECT_GROUP,
        "expression":format!("{}({}, {})", include_str!("browser_agent_frame_action.js"), include_str!("browser_agent_page.js"), json!(pin.child.url_with_fragment())),
    }), Some(&pin))?;
    let action = action.pointer("/result/objectId").and_then(Value::as_str)
        .filter(|_| action.pointer("/result/type").and_then(Value::as_str) == Some("function"))
        .ok_or(CHANGED)?.to_owned();
    let action_args = |command: Value| json!({
        "objectId":action,"returnByValue":true,
        "functionDeclaration":"function (command) { return this(command) }",
        "arguments":[{"value":command}],
    });
    let invoke = |command: Value| -> Result<Value, String> {
        validate()?;
        let result = object_read("Runtime.callFunctionOn", action_args(command), Some(&pin))?;
        validate()?;
        result.pointer("/result/value").cloned().ok_or(CHANGED.into())
    };
    apply_fields(page, &browser, None, &plan, invoke)
}

pub(super) fn apply_fields(page: &Page, browser: &ICoreWebView2, session: Option<&str>,
    plan: &target::Plan, invoke: impl Fn(Value) -> Result<Value, String>) -> Result<Value, String> {
    let document = page.signals.document.get();
    let total = plan.fields.len();
    for (completed, field) in plan.fields.iter().enumerate() {
        let apply = || -> Result<Value, String> {
            let mut command = field.as_object().cloned().ok_or("Provide a CSS field target")?;
            command.insert("method".into(), json!(plan.method));
            command.insert("document".into(), json!(document));
            command.insert("frameForm".into(), json!(true));
            let result = invoke(Value::Object(command))?;
            if let Some(text) = result["editableText"].as_str() {
                return super::input::replace_editable(page, browser, session, text, |method| {
                    invoke(json!({"method":method,"document":document}))
                });
            }
            if result.get("fillChecked").is_some() { return Err("This iframe control is unavailable for structured form input".into()); }
            Ok(result)
        };
        let result = apply().map_err(|error| if plan.batch {
            format!("Batch stopped after confirming {completed} of {total} fields. Earlier fields may already be applied. {error}")
        } else { error })?;
        if result["success"] != true {
            return if plan.batch { Ok(json!({"success":false,"message":format!("Batch stopped after confirming {completed} of {total} fields. Earlier fields may already be applied. {}",result["message"].as_str().unwrap_or("The iframe field could not be confirmed"))})) } else { Ok(result) };
        }
        if !plan.batch { return Ok(result); }
    }
    Ok(json!({"success":true,"message":format!("Filled {total} browser fields.")}))
}
