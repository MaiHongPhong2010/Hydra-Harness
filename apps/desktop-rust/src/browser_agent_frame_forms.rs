//! Same-origin direct-child form actions retain the iframe owner and both document loaders.
use super::super::{Page, inflight};
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

#[path = "browser_frame_form_target.rs"]
mod target;
pub(super) use target::plan;

const CHANGED: &str = "The iframe document or control changed. Observe the page again.";
const OWNER: &str = include_str!("browser_agent_frame_owner.js");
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

pub(super) fn perform(page: &Page, plan: target::Plan) -> Result<Value, String> {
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
        "expression":format!("{}.call(null,{})", OWNER, json!(plan.frame)),
    }))?;
    let scope = resolved.pointer("/result/objectId").and_then(Value::as_str)
        .ok_or("Choose one visible, loaded same-origin HTTP(S) iframe")?.to_owned();
    let resolved_owner = read("Runtime.callFunctionOn", json!({
        "objectId":scope,"functionDeclaration":"function () { return this.owner }","returnByValue":false,
    }))?;
    let object = resolved_owner.pointer("/result/objectId").and_then(Value::as_str)
        .filter(|_| resolved_owner.pointer("/result/subtype").and_then(Value::as_str) == Some("node"))
        .ok_or(CHANGED)?.to_owned();
    let description = read("DOM.describeNode", json!({"objectId":object,"depth":0}))?;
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
        let description = read("DOM.describeNode", json!({"objectId":object,"depth":0}))?;
        let tree = read("Page.getFrameTree", json!({}))?;
        pin.check(page.signals.document.get(), page.signals.control_revision.get(), &tree, &description)?;
        let valid = read("Runtime.callFunctionOn", json!({
            "objectId":scope,"functionDeclaration":OWNER,"returnByValue":true,
            "arguments":[{"value":plan.frame},{"value":pin.child.url_with_fragment()}],
        }))?;
        if valid.pointer("/result/value") != Some(&json!(true)) { return Err(CHANGED.into()); }
        check()
    };
    validate()?;
    let world = read("Page.createIsolatedWorld", json!({"frameId":pin.child.id,"worldName":"Hydra Agent"}))?;
    let context = world["executionContextId"].as_i64().filter(|id| *id > 0).ok_or(CHANGED)?;
    validate()?;
    // Retain a callable in this world; later writes never retarget a reused numeric context ID.
    let action = read("Runtime.evaluate", json!({
        "contextId":context,"returnByValue":false,"objectGroup":OBJECT_GROUP,
        "expression":format!("{}({}, {})", include_str!("browser_agent_frame_action.js"), include_str!("browser_agent_page.js"), json!(pin.child.url_with_fragment())),
    }))?;
    let action = action.pointer("/result/objectId").and_then(Value::as_str)
        .filter(|_| action.pointer("/result/type").and_then(Value::as_str) == Some("function"))
        .ok_or(CHANGED)?.to_owned();
    validate()?;
    let total = plan.fields.len();
    for (completed, field) in plan.fields.iter().enumerate() {
        let apply = || -> Result<Value, String> {
            validate()?;
            let mut command = field.as_object().cloned().ok_or("Provide a CSS field target")?;
            command.insert("method".into(), json!(plan.method));
            command.insert("document".into(), json!(document));
            command.insert("frameForm".into(), json!(true));
            let result = read("Runtime.callFunctionOn", json!({
                "objectId":action,"returnByValue":true,
                "functionDeclaration":"function (command) { return this(command) }",
                "arguments":[{"value":Value::Object(command)}],
            }))?;
            validate()?;
            let result = result.pointer("/result/value").cloned().ok_or(CHANGED)?;
            if result.get("editableText").is_some() || result.get("fillChecked").is_some() { return Err("This iframe control is unavailable for structured form input".into()); }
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
