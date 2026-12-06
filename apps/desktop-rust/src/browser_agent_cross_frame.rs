//! Exact-document authorization for explicit cross-origin iframe form targets.
use super::super::{Browser, Page, Url, inflight};
use super::{cdp_with_session, frame_forms, main_frame_world, queue_input_cleanup};
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

const GROUP: &str = "Hydra Agent cross-origin form";
const STALE: &str = "The approved iframe form target changed. Observe the page again.";
const DENIED: &str = "Choose one visible, loaded HTTP(S) iframe with an eligible origin.";

#[derive(Clone, Copy)]
pub(in crate::browser_platform) struct Authorization<'a> {
    pub browser: &'a Browser,
    pub connection: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Frame {
    id: String,
    parent: Option<String>,
    loader: String,
    url: Url,
    origin: String,
}

impl Frame {
    fn read(value: &Value) -> Result<Self, String> {
        let text = |key: &str| value[key].as_str().filter(|text| !text.is_empty() && text.len() <= 8192).ok_or(STALE);
        let fragment = value["urlFragment"].as_str().unwrap_or_default();
        let url = Url::parse(&format!("{}{fragment}", text("url")?)).map_err(|_| DENIED)?;
        let origin = text("securityOrigin")?;
        if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some()
            || origin != url.origin().ascii_serialization() {
            return Err(DENIED.into());
        }
        Ok(Self { id: text("id")?.into(), parent: value["parentId"].as_str().map(str::to_owned),
            loader: text("loaderId")?.into(), url, origin: origin.to_owned() })
    }
}

#[derive(PartialEq, Eq)]
struct Target {
    root: Frame,
    child: Frame,
    owner: i64,
    document: u32,
    control: u32,
}

pub(crate) struct Permit {
    token: String,
    connection: String,
    action: Value,
    target: Target,
}

struct Scope<'a> {
    page: &'a Page,
    browser: &'a ICoreWebView2,
    authorization: Authorization<'a>,
    document: u32,
    control: u32,
    session: Option<String>,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let queue = |method, args| {
            if let Err(error) = queue_input_cleanup(self.browser, &self.page.signals, method, args) {
                eprintln!("hydra desktop: iframe cleanup could not queue: {error}");
            }
        };
        queue("Runtime.releaseObjectGroup", json!({"objectGroup":GROUP}));
        if let Some(session) = &self.session { queue("Target.detachFromTarget", json!({"sessionId":session})); }
    }
}

impl Scope<'_> {
    fn check(&self) -> Result<(), String> {
        inflight::check(&self.page.signals)?;
        let signals = &self.page.signals;
        if self.document == 0 || self.control == u32::MAX || signals.document.get() != self.document
            || signals.control_revision.get() != self.control || signals.loading.get() || signals.dialog.is_pending() {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn read(&self, session: Option<&str>, method: &str, args: Value) -> Result<Value, String> {
        self.check()?;
        let value = cdp_with_session(self.browser, session, method, args, Some(&self.page.signals), Some(128 * 1024))?;
        self.check()?;
        Ok(value)
    }

    fn eligible(&self, url: &Url) -> bool {
        super::super::allowed(url, &self.authorization.browser.host, None) && self.authorization.browser.site_allowed(url)
    }

    fn child(&self, tree: &Value, id: &str) -> Result<Frame, String> {
        if let Some(session) = self.session.as_deref() {
            let result = self.read(Some(session), "Page.getFrameTree", json!({}))?;
            return Frame::read(&result["frameTree"]["frame"]);
        }
        let child = local_child(tree, id).ok_or(STALE)?;
        Frame::read(child)
    }
}

fn local_child<'a>(tree: &'a Value, id: &str) -> Option<&'a Value> {
    tree["frameTree"]["childFrames"].as_array()?.iter()
        .find(|child| child["frame"]["id"] == id).and_then(|child| child.get("frame"))
}

fn object_id(value: &Value, kind: &str) -> Result<String, String> {
    let result = &value["result"];
    if result["subtype"] != kind && result["type"] != kind { return Err(DENIED.into()); }
    result["objectId"].as_str().map(str::to_owned).ok_or(DENIED.into())
}

pub(super) fn perform(
    page: &Page, plan: frame_forms::Plan, authorization: Authorization<'_>, args: &Value,
) -> Result<Value, String> {
    let asked = args.get("framePermit");
    let approved = page.signals.frame_permit.borrow_mut().take();
    let approved = if let Some(asked) = asked {
        Some(approved.filter(|permit| Some(permit.token.as_str()) == asked.as_str()
            && permit.connection == authorization.connection).ok_or(STALE)?)
    } else { None };
    let browser = page.view.webview();
    let mut scope = Scope { page, browser: &browser, authorization, document: page.signals.document.get(),
        control: page.signals.control_revision.get(), session: None };
    scope.check()?;
    let (root_id, root_context) = main_frame_world(&browser, &page.signals)?;
    let owner_script = frame_forms::OWNER;
    let selector = plan.frame.clone();
    let resolved = scope.read(None, "Runtime.evaluate", json!({
        "contextId":root_context,"objectGroup":GROUP,
        "expression":format!("{owner_script}.call(null,{},undefined,document,true)",json!(selector)),
    }))?;
    let owner = object_id(&resolved, "node")?;
    let description = scope.read(None, "DOM.describeNode", json!({"objectId":owner,"depth":0}))?;
    let id = description["node"]["frameId"].as_str().ok_or(DENIED)?;
    let node = description["node"]["backendNodeId"].as_i64().filter(|id| *id > 0).ok_or(DENIED)?;
    let tree = scope.read(None, "Page.getFrameTree", json!({}))?;
    let root = Frame::read(&tree["frameTree"]["frame"])?;
    if root.id != root_id || root.parent.is_some() || page.view.url().ok().as_deref() != Some(root.url.as_str()) {
        return Err(STALE.into());
    }
    if local_child(&tree, id).is_none() {
        let targets = scope.read(None, "Target.getTargets", json!({"filter":[{"type":"iframe"},{"exclude":true}]}))?;
        if !targets["targetInfos"].as_array().is_some_and(|targets| targets.iter()
            .any(|target| target["type"] == "iframe" && target["targetId"] == id)) { return Err(DENIED.into()); }
        scope.check()?;
        // Keep the returned session id for cleanup even when the action is revoked during attach.
        let attached = cdp_with_session(&browser, None, "Target.attachToTarget",
            json!({"targetId":id,"flatten":true}), None, Some(4096))?;
        scope.session = Some(attached["sessionId"].as_str().filter(|value| !value.is_empty()).ok_or(DENIED)?.to_owned());
        scope.check()?;
    }
    let child = scope.child(&tree, id)?;
    if child.id != id || child.parent.as_deref() != Some(&root.id) || child.origin == root.origin || !scope.eligible(&child.url) {
        return Err(DENIED.into());
    }
    let target = Target { root, child, owner: node, document: scope.document, control: scope.control };
    let action = json!({"frame":plan.frame,"method":plan.method,"batch":plan.batch,
        "fields":plan.fields.iter().map(|field| json!({"target":field["target"],"text":field["text"]})).collect::<Vec<_>>()});
    let validate = |focused| -> Result<(), String> {
        scope.check()?;
        let tree = scope.read(None, "Page.getFrameTree", json!({}))?;
        if Frame::read(&tree["frameTree"]["frame"])? != target.root || scope.child(&tree, id)? != target.child
            || !scope.eligible(&target.child.url) || !scope.eligible(&target.root.url) {
            return Err(STALE.into());
        }
        let owner_matches = scope.read(None, "Runtime.callFunctionOn", json!({
            "objectId":owner,"returnByValue":true,
            "functionDeclaration":format!("function(selector,focus) {{ return {owner_script}.call(null, selector, undefined, document, true) === this && (!focus || document.activeElement === this); }}"),
            "arguments":[{"value":selector},{"value":focused}],
        }))?;
        let live = scope.read(None, "DOM.describeNode", json!({"objectId":owner,"depth":0}))?;
        if owner_matches.pointer("/result/value") != Some(&Value::Bool(true))
            || live["node"]["frameId"] != id || live["node"]["backendNodeId"] != target.owner {
            return Err(STALE.into());
        }
        Ok(())
    };
    validate(false)?;
    let session = scope.session.as_deref();
    let world = scope.read(session, "Page.createIsolatedWorld", json!({"frameId":id,"worldName":"Hydra Agent"}))?;
    let context = world["executionContextId"].as_i64().filter(|id| *id > 0).ok_or(DENIED)?;
    // CDP can report the URL's origin for a sandboxed document whose effective origin is opaque.
    let live = scope.read(session, "Runtime.evaluate", json!({
        "contextId":context,"returnByValue":true,
        "expression":"({origin:globalThis.origin,url:location.href,ready:document.readyState==='complete'})",
    }))?;
    let proof = &live["result"]["value"];
    if proof["origin"] != target.child.origin || proof["url"] != target.child.url.as_str() || proof["ready"] != true {
        return Err(DENIED.into());
    }
    validate(false)?;
    if let Some(approved) = approved {
        if approved.target != target || approved.action != action { return Err(STALE.into()); }
    } else {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let prompt = json!({"tabId":page.id,"origin":target.child.origin,"document":target.document,
            "controlRevision":target.control,"permit":token});
        *page.signals.frame_permit.borrow_mut() = Some(Permit { token,
            connection:authorization.connection.to_owned(), action, target });
        return Ok(json!({"success":false,"message":"This iframe requires separate approval.","frameApproval":prompt}));
    }
    let retained = scope.read(session, "Runtime.evaluate", json!({
        "contextId":context,"objectGroup":GROUP,
        "expression":format!("{}({}, {}, {})", include_str!("browser_agent_frame_action.js"),
            include_str!("browser_agent_page.js"), json!(target.child.url.as_str()), json!(target.child.origin)),
    }))?;
    let retained = object_id(&retained, "function")?;
    let invoke = |command: Value| -> Result<Value, String> {
        let focused = matches!(command["method"].as_str(), Some("validate_editable" | "verify_editable"));
        validate(focused)?;
        let response = scope.read(session, "Runtime.callFunctionOn", json!({
            "objectId":retained,"returnByValue":true,
            "functionDeclaration":"function(command){ return this(command) }",
            "arguments":[{"value":command}],
        }))?;
        validate(focused)?;
        response.pointer("/result/value").cloned().ok_or(STALE.into())
    };
    frame_forms::apply_fields(page, &browser, session, &plan, invoke)
}
