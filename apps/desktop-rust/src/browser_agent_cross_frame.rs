//! Exact-document authorization for scoped iframe searches and form inputs.
use super::super::{Browser, Page, Url, inflight};
use super::{cdp_with_session, frame_forms, main_frame_world, queue_input_cleanup};
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows;

#[path = "browser_agent_scoped_pointer.rs"]
mod pointer;

const GROUP: &str = "Hydra Agent iframe action";
const STALE: &str = "The approved iframe target changed. Observe the page again.";
const STALE_REF: &str = "The iframe field changed. Find it again before acting.";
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

#[derive(Clone, PartialEq, Eq)]
struct Target {
    root: Frame,
    chain: Vec<(Frame, i64)>,
    document: u32,
    control: u32,
}

#[derive(Clone)]
pub(crate) struct Observation {
    prefix: String,
    frames: Vec<String>,
    connection: String,
    target: Target,
}

struct World {
    frame: Frame,
    context: i64,
    session: Option<usize>,
}

struct Hop {
    child: World,
    owner: String,
    node: i64,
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
    sessions: Vec<String>,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let queue = |method, args| {
            if let Err(error) = queue_input_cleanup(self.browser, &self.page.signals, method, args) {
                eprintln!("hydra desktop: iframe cleanup could not queue: {error}");
            }
        };
        queue("Runtime.releaseObjectGroup", json!({"objectGroup":GROUP}));
        for session in self.sessions.iter().rev() { queue("Target.detachFromTarget", json!({"sessionId":session})); }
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

    fn read(&self, session: Option<usize>, method: &str, args: Value) -> Result<Value, String> {
        self.check()?;
        let session = session.map(|index| self.sessions[index].as_str());
        let value = cdp_with_session(self.browser, session, method, args, Some(&self.page.signals), Some(128 * 1024))
            .map_err(|error| format!("{method} failed: {error}"))?;
        self.check()?;
        Ok(value)
    }

    fn eligible(&self, url: &Url) -> bool {
        super::super::allowed(url, &self.authorization.browser.host, None) && self.authorization.browser.site_allowed(url)
    }

    fn tree(&self, session: Option<usize>) -> Result<Value, String> {
        self.read(session, "Page.getFrameTree", json!({}))
    }

    fn attach(&mut self, id: &str) -> Result<usize, String> {
        let targets = self.read(None, "Target.getTargets", json!({"filter":[{"type":"iframe"},{"exclude":true}]}))?;
        if !targets["targetInfos"].as_array().is_some_and(|targets| targets.iter()
            .any(|target| target["type"] == "iframe" && target["targetId"] == id)) { return Err(DENIED.into()); }
        self.check()?;
        // Retain the session for cleanup even when control is revoked during attachment.
        let result = cdp_with_session(self.browser, None, "Target.attachToTarget",
            json!({"targetId":id,"flatten":true}), None, Some(4096))?;
        let session = result["sessionId"].as_str().filter(|value| !value.is_empty()).ok_or(DENIED)?;
        let index = self.sessions.len();
        self.sessions.push(session.to_owned());
        self.check()?;
        Ok(index)
    }

    fn follow(&mut self, parent: &World, selector: &str) -> Result<Hop, String> {
        let owner_script = frame_forms::OWNER;
        let resolved = self.read(parent.session, "Runtime.evaluate", json!({
            "contextId":parent.context,"objectGroup":GROUP,
            "expression":format!("{owner_script}.call(null,{},undefined,document,true)",json!(selector)),
        }))?;
        let owner = object_id(&resolved, "node")?;
        let description = self.read(parent.session, "DOM.describeNode", json!({"objectId":owner,"depth":0}))?;
        let id = description["node"]["frameId"].as_str().ok_or(DENIED)?;
        let node = description["node"]["backendNodeId"].as_i64().filter(|id| *id > 0).ok_or(DENIED)?;
        let parent_tree = self.tree(parent.session)?;
        let entry = find_frame(&parent_tree, &parent.frame.id).ok_or(STALE)?;
        if Frame::read(&entry["frame"])? != parent.frame { return Err(STALE.into()); }
        let local = entry["childFrames"].as_array().into_iter().flatten().find(|entry| entry["frame"]["id"] == id);
        let (session, frame) = if let Some(local) = local {
            (parent.session, Frame::read(&local["frame"])?)
        } else {
            let session = Some(self.attach(id)?);
            let tree = self.tree(session)?;
            (session, Frame::read(&tree["frameTree"]["frame"])?)
        };
        if frame.id != id || frame.parent.as_deref() != Some(&parent.frame.id) || !self.eligible(&frame.url) {
            return Err(DENIED.into());
        }
        let world = self.read(session, "Page.createIsolatedWorld", json!({"frameId":id,"worldName":"Hydra Agent"}))?;
        let context = world["executionContextId"].as_i64().filter(|id| *id > 0).ok_or(DENIED)?;
        // The URL origin reported by CDP can differ from the effective origin of a sandboxed frame.
        let live = self.read(session, "Runtime.evaluate", json!({
            "contextId":context,"returnByValue":true,
            "expression":"({origin:globalThis.origin,url:location.href,ready:document.readyState==='complete'})",
        }))?;
        let proof = &live["result"]["value"];
        if proof["origin"] != frame.origin || proof["url"] != frame.url.as_str() || proof["ready"] != true {
            return Err(DENIED.into());
        }
        Ok(Hop { child: World { frame, context, session }, owner, node })
    }

    fn validate(&self, root: &World, chain: &[Hop], selectors: &[String], focused: bool) -> Result<(), String> {
        self.check()?;
        let trees = std::iter::once(None).chain((0..self.sessions.len()).map(Some))
            .map(|session| self.tree(session)).collect::<Result<Vec<_>, _>>()?;
        let matches = |world: &World| -> Result<bool, String> {
            let tree = &trees[world.session.map_or(0, |index| index + 1)];
            let entry = find_frame(tree, &world.frame.id).ok_or(STALE)?;
            Ok(Frame::read(&entry["frame"])? == world.frame && self.eligible(&world.frame.url))
        };
        if !matches(root)? || self.page.view.url().ok().as_deref() != Some(root.frame.url.as_str()) { return Err(STALE.into()); }
        let owner_script = frame_forms::OWNER;
        let mut parent = root;
        for (hop, selector) in chain.iter().zip(selectors) {
            if !matches(&hop.child)? { return Err(STALE.into()); }
            let owner = self.read(parent.session, "Runtime.callFunctionOn", json!({
                "objectId":hop.owner,"returnByValue":true,
                "functionDeclaration":format!("function(selector,focus,url,origin) {{ return location.href === url && globalThis.origin === origin && document.readyState === 'complete' && {owner_script}.call(null, selector, undefined, document, true) === this && (!focus || document.activeElement === this); }}"),
                "arguments":[{"value":selector},{"value":focused},{"value":parent.frame.url},{"value":parent.frame.origin}],
            }))?;
            let live = self.read(parent.session, "DOM.describeNode", json!({"objectId":hop.owner,"depth":0}))?;
            if owner.pointer("/result/value") != Some(&Value::Bool(true))
                || live["node"]["frameId"] != hop.child.frame.id || live["node"]["backendNodeId"] != hop.node {
                return Err(STALE.into());
            }
            parent = &hop.child;
        }
        self.check()
    }
}

fn find_frame<'a>(tree: &'a Value, id: &str) -> Option<&'a Value> {
    let mut entries = vec![tree.get("frameTree")?];
    while let Some(entry) = entries.pop() {
        if entry["frame"]["id"] == id { return Some(entry); }
        entries.extend(entry["childFrames"].as_array().into_iter().flatten());
    }
    None
}

fn object_id(value: &Value, kind: &str) -> Result<String, String> {
    let result = &value["result"];
    if result["subtype"] != kind && result["type"] != kind { return Err(DENIED.into()); }
    result["objectId"].as_str().map(str::to_owned).ok_or(DENIED.into())
}

enum Operation {
    Form { plan: frame_forms::Plan, observation: Option<Observation> },
    Find { frames: Vec<String>, query: Value },
    Pointer { kind: pointer::Kind, target: String, observation: Observation },
}

impl Operation {
    fn frames(&self) -> &[String] {
        match self {
            Self::Form { plan, .. } => &plan.frames,
            Self::Find { frames, .. } => frames,
            Self::Pointer { observation, .. } => &observation.frames,
        }
    }

    fn permit_action(&self) -> Value {
        match self {
            Self::Form { plan, .. } => json!({"frames":plan.frames,"method":plan.method,"batch":plan.batch,
                "fields":plan.fields.iter().map(|field| json!({"target":field["target"],"text":field["text"]})).collect::<Vec<_>>() }),
            Self::Find { frames, query } => json!({"frames":frames,"method":"find_frame_element","query":query}),
            Self::Pointer { kind, target, .. } => json!({"method":kind.method(),"target":target}),
        }
    }

}

pub(super) fn perform(
    page: &Page, plan: frame_forms::Plan, authorization: Authorization<'_>, args: &Value,
) -> Result<Value, String> {
    execute(page, Operation::Form { plan, observation: None }, authorization, args)
}

fn ref_prefix(args: &Value) -> Option<&str> {
    let (prefix, ordinal) = args["target"].as_str()?.split_once('r')?;
    let (document, serial) = prefix.strip_prefix('e')?.split_once('s')?;
    [document, serial, ordinal].into_iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())).then_some(prefix)
}

pub(super) fn has_refs(args: &Value) -> bool {
    ref_prefix(args).is_some() || args["fields"].as_array().is_some_and(|fields| fields.iter().any(|field| ref_prefix(field).is_some()))
}

pub(super) fn perform_refs(page: &Page, method: &str, authorization: Authorization<'_>, args: &Value) -> Result<Value, String> {
    let observation = page.signals.scoped_find.borrow().clone()
        .filter(|value| value.connection == authorization.connection).ok_or(STALE_REF)?;
    if let Some(kind) = pointer::Kind::for_method(method) {
        if ref_prefix(args) != Some(observation.prefix.as_str()) || args.get("index").is_some() || args.get("name").is_some() {
            return Err(STALE_REF.into());
        }
        let target = args["target"].as_str().ok_or(STALE_REF)?.to_owned();
        return execute(page, Operation::Pointer { kind, target, observation }, authorization, args);
    }
    let mut plan = frame_forms::prepared_fields(method, args)
        .ok_or("Scoped iframe refs support click, hover, type, select-option and form fill.")?;
    if plan.fields.iter().any(|field| ref_prefix(field) != Some(observation.prefix.as_str())
        || field.get("index").is_some() || field.get("name").is_some()) {
        return Err("Use refs from the latest scoped iframe Find for every field. Find them again before acting.".into());
    }
    plan.frames.clone_from(&observation.frames);
    execute(page, Operation::Form { plan, observation: Some(observation) }, authorization, args)
}

pub(super) fn find(page: &Page, authorization: Authorization<'_>, args: &Value) -> Result<Value, String> {
    let frames = frame_forms::frame_path(&args["frame"])?;
    let mut query = serde_json::Map::new();
    for key in ["text", "query", "regex"] {
        if let Some(value) = args.get(key) {
            let valid = value.as_str().is_some_and(|text| !text.trim().is_empty() && text.encode_utf16().count() <= 256);
            if !valid || !query.is_empty() { return Err("Provide one text, query or regex containing 1 to 256 characters.".into()); }
            query.insert(key.into(), value.clone());
        }
    }
    if query.is_empty() { return Err("Provide one text, query or regex containing 1 to 256 characters.".into()); }
    execute(page, Operation::Find { frames, query: Value::Object(query) }, authorization, args)
}

fn execute(page: &Page, operation: Operation, authorization: Authorization<'_>, args: &Value) -> Result<Value, String> {
    let asked = args.get("framePermit");
    let approved = page.signals.frame_permit.borrow_mut().take();
    let approved = if let Some(asked) = asked {
        Some(approved.filter(|permit| Some(permit.token.as_str()) == asked.as_str()
            && permit.connection == authorization.connection).ok_or(STALE)?)
    } else { None };
    let browser = page.view.webview();
    let mut scope = Scope { page, browser: &browser, authorization, document: page.signals.document.get(),
        control: page.signals.control_revision.get(), sessions: Vec::new() };
    scope.check()?;
    let (root_id, root_context) = main_frame_world(&browser, &page.signals)?;
    let root_frame = Frame::read(&scope.tree(None)?["frameTree"]["frame"])?;
    if root_frame.id != root_id || root_frame.parent.is_some() || !scope.eligible(&root_frame.url)
        || page.view.url().ok().as_deref() != Some(root_frame.url.as_str()) {
        return Err(STALE.into());
    }
    let root = World { frame: root_frame, context: root_context, session: None };
    let frames = operation.frames();
    let mut chain: Vec<Hop> = Vec::with_capacity(frames.len());
    for selector in frames {
        let parent = chain.last().map_or(&root, |hop| &hop.child);
        chain.push(scope.follow(parent, selector)?);
    }
    let leaf = &chain.last().ok_or(DENIED)?.child;
    let validate = |focused| scope.validate(&root, &chain, frames, focused);
    validate(false)?;
    let target = Target { root: root.frame.clone(), chain: chain.iter().map(|hop| (hop.child.frame.clone(), hop.node)).collect(),
        document: scope.document, control: scope.control };
    if let Operation::Form { plan, observation: Some(observation) } = &operation {
        if observation.target != target { return Err(STALE_REF.into()); }
        let refs = plan.fields.iter().map(|field| &field["target"]).collect::<Vec<_>>();
        let source = include_str!("browser_agent_find.js");
        let checked = scope.read(leaf.session, "Runtime.evaluate", json!({
            "contextId":leaf.context,"returnByValue":true,"timeout":1000,
            "expression":format!("{}.every(target => Boolean({source}({{method:'resolve_scoped_find',target}})))",json!(refs)),
        }))?;
        if checked.pointer("/result/value") != Some(&Value::Bool(true)) { return Err(STALE_REF.into()); }
        validate(false)?;
    }
    let pointer_target = if let Operation::Pointer { target: reference, observation, .. } = &operation {
        if observation.target != target { return Err(STALE_REF.into()); }
        let resolved = pointer::observed(&scope, leaf, reference)?;
        validate(false)?;
        Some(resolved)
    } else { None };
    if chain.iter().any(|hop| hop.child.frame.origin != root.frame.origin) {
        if args["frameApprovalSupported"] != true { return Err("This iframe requires separate approval.".into()); }
        let action = operation.permit_action();
        if let Some(approved) = approved {
            if approved.target != target || approved.action != action { return Err(STALE.into()); }
        } else {
            let token = uuid::Uuid::new_v4().simple().to_string();
            let prompt = json!({"tabId":page.id,"origin":leaf.frame.origin,"document":target.document,
                "controlRevision":target.control,"permit":token});
            *page.signals.frame_permit.borrow_mut() = Some(Permit { token,
                connection:authorization.connection.to_owned(), action, target });
            return Ok(json!({"success":false,"message":"This iframe requires separate approval.","frameApproval":prompt}));
        }
    } else if approved.is_some() {
        return Err(STALE.into());
    }
    if let Operation::Pointer { kind, .. } = &operation {
        return pointer::perform(&scope, &root, &chain, frames, *kind, pointer_target.as_deref().ok_or(STALE_REF)?);
    }
    if let Operation::Find { query, .. } = &operation {
        page.signals.scoped_find.borrow_mut().take();
        let serial = page.signals.scoped_find_serial.get().checked_add(1).ok_or("Too many scoped searches in this Browser tab")?;
        page.signals.scoped_find_serial.set(serial);
        let prefix = format!("e{}s{serial}", scope.document);
        let expression = format!("location.href === {} && globalThis.origin === {} && document.readyState === 'complete' ? {}(Object.assign({}, {{ method: 'find_frame_text', document: {}, refPrefix: {} }})) : null",
            json!(leaf.frame.url.as_str()), json!(leaf.frame.origin), include_str!("browser_agent_find.js"), query, scope.document, json!(prefix));
        let result = scope.read(leaf.session, "Runtime.evaluate", json!({
            "contextId":leaf.context,"returnByValue":true,"expression":expression,"timeout":1000,
        }))?;
        validate(false)?;
        let result = result.pointer("/result/value").filter(|value| value.is_object()).cloned().ok_or(STALE)?;
        if result["success"] == true {
            *page.signals.scoped_find.borrow_mut() = Some(Observation { prefix, frames: frames.to_vec(),
                connection: authorization.connection.to_owned(), target });
        }
        return Ok(result);
    }
    let Operation::Form { plan, observation } = &operation else { unreachable!("scoped searches returned above") };
    let find = if observation.is_some() { include_str!("browser_agent_find.js") } else { "undefined" };
    let retained = scope.read(leaf.session, "Runtime.evaluate", json!({
        "contextId":leaf.context,"objectGroup":GROUP,
        "expression":format!("{}({}, {}, {}, {find})", include_str!("browser_agent_frame_action.js"),
            include_str!("browser_agent_page.js"), json!(leaf.frame.url.as_str()), json!(leaf.frame.origin)),
    }))?;
    let retained = object_id(&retained, "function")?;
    let invoke = |command: Value| -> Result<Value, String> {
        let focused = matches!(command["method"].as_str(), Some("validate_editable" | "verify_editable"));
        validate(focused)?;
        let response = scope.read(leaf.session, "Runtime.callFunctionOn", json!({
            "objectId":retained,"returnByValue":true,
            "functionDeclaration":"function(command){ return this(command) }",
            "arguments":[{"value":command}],
        }))?;
        validate(focused)?;
        response.pointer("/result/value").cloned().ok_or(STALE.into())
    };
    frame_forms::apply_fields(page, &browser, leaf.session.map(|session| scope.sessions[session].as_str()), plan, invoke)
}
