//! Resolves an iframe selected in an owned page and opens its isolated DevTools world.

use super::{
    Json, MAX_AX_NODES, Reply, STATE, cdp, cdp_session, dialog, document, http_url, json,
    navigation, search, upload,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

mod coordinates;
mod input;
mod inspection;
mod selection;
mod standard;
mod target;
pub(super) use coordinates::{click as click_at, click_checked as click_at_checked};
pub(super) use input::{Point, PointReply, act, control_point, press_main};
pub(super) use inspection::{find, snapshot, view_for_ref};
pub(super) use selection::{select_range, select_scoped, select_text};
pub(super) use standard::{link_target, pointer, scoped_pointer, scoped_scroll, scroll};
pub(super) use target::Target;

pub(super) fn is_iframe_role(role: &str) -> bool {
    matches!(role, "Iframe" | "IframePresentational" | "iframe")
}

const WORLD: &str = "Hydra browser controls";
const MAX_VIEWS: usize = 16;
const EXPIRED: &str = "Browser iframe reference expired. Observe its parent again.";
const OPEN_SELECTOR: &str = include_str!(concat!(env!("OUT_DIR"), "/browser/selectors.iife.js"));
const SELECT_FRAME: &str = "function(selector) {
    const frame = uniqueOpenSelector(selector).element;
    if (!frame?.matches('iframe,frame') || !frame.isConnected ||
        !frame.getClientRects().length || getComputedStyle(frame).visibility !== 'visible') return null;
    return frame;
}";
const CHECK_DOCUMENT: &str = "function(url, busy) {
    const current = url === null ? this === window && document.defaultView === window
        : this === document && this.defaultView === window && document.URL === url;
    if (!current) return null;
    return busy === null || (document.readyState !== 'loading' && !document.querySelector(busy));
}";
pub(super) const SELECT_CONTROL: &str = "function(selector, url) {
    if (url !== null && document.URL !== url) return null;
    const control = uniqueOpenSelector(selector).element;
    return control?.isConnected ? control : null;
}";

pub(super) fn with_open_selector(body: &str) -> String {
    format!(
        "function() {{\n{OPEN_SELECTOR}\nconst {{ uniqueOpenSelector }} = hydraCss;\nreturn ({body}).apply(this, arguments);\n}}"
    )
}

pub(super) fn main_document(tab: i32, page: upload::Page, done: FrameReply) {
    upload::in_main_world(
        tab,
        Box::new(move |context| {
            done(context.map(|context| Document::main(tab, page, context)));
        }),
    );
}

#[derive(Default)]
struct FrameSessions {
    related: BTreeMap<(Option<String>, String), String>,
}

thread_local! {
    static SESSIONS: RefCell<BTreeMap<i32, FrameSessions>> = const { RefCell::new(BTreeMap::new()) };
    static VIEWS: RefCell<BTreeMap<i32, BTreeMap<u64, Rc<Document>>>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT_VIEW: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn tracking(tab: i32) -> bool {
    SESSIONS.with_borrow(|sessions| sessions.contains_key(&tab))
}

pub(super) fn clear(tab: i32) {
    inspection::clear(tab);
    let views = VIEWS.with_borrow_mut(|views| views.remove(&tab));
    drop(views);
    if SESSIONS
        .with_borrow_mut(|sessions| sessions.remove(&tab))
        .is_some()
        && STATE.with_borrow(|state| !state.closing)
    {
        cdp(
            tab,
            "Target.setAutoAttach",
            json!({"autoAttach":false,"waitForDebuggerOnStart":false,"flatten":true}),
            Box::new(|_| {}),
        );
    }
}

fn stored_view(tab: i32, id: u64) -> Option<Rc<Document>> {
    VIEWS.with_borrow(|views| views.get(&tab)?.get(&id).cloned())
}

fn next_view_id() -> u64 {
    NEXT_VIEW.with(|next| {
        let id = next.get() + 1;
        next.set(id);
        id
    })
}

pub(super) fn view(tab: i32, id: u64) -> Result<Rc<Document>, String> {
    stored_view(tab, id)
        .filter(|document| document.current())
        .ok_or_else(|| EXPIRED.into())
}

pub(super) fn open_view(tab: i32, args: &Json, done: Reply) {
    let Some(node) = args["node"].as_i64().filter(|node| *node > 0) else {
        done(Err("Observe an iframe before opening its view".into()));
        return;
    };
    let parent = &args["frame"];
    let finish: FrameReply = Box::new(move |result| match result {
        Ok(document) => {
            let frame = VIEWS.with_borrow_mut(|views| {
                let entries = views.entry(tab).or_default();
                if entries.len() == MAX_VIEWS {
                    return None;
                }
                let id = next_view_id();
                entries.insert(id, document);
                Some(id)
            });
            match frame {
                Some(id) => done(Ok(json!(id))),
                None => done(Err("This Browser task reached its iframe view limit".into())),
            }
        }
        Err(error) => done(Err(error)),
    });
    if parent.is_null() {
        let page = match upload::page(tab) {
            Ok(page) => page,
            Err(error) => {
                finish(Err(error));
                return;
            }
        };
        upload::in_main_world(
            tab,
            Box::new(move |context| match context {
                Ok(context) => Document::main(tab, page, context).child_node(node, true, finish),
                Err(error) => finish(Err(error)),
            }),
        );
    } else {
        match parent
            .as_u64()
            .ok_or_else(|| EXPIRED.into())
            .and_then(|id| view(tab, id))
        {
            Ok(parent) => parent.child_node(node, true, finish),
            Err(error) => finish(Err(error)),
        }
    }
}

pub(super) fn observe(tab: i32, id: u64, done: Reply) {
    observe_view(tab, id, None, done);
}

pub(super) fn observe_search(tab: i32, id: u64, query: search::Search, done: Reply) {
    observe_view(tab, id, Some(query), done);
}

fn observe_view(tab: i32, id: u64, query: Option<search::Search>, done: Reply) {
    let Some(frame) = stored_view(tab, id) else {
        done(Err(EXPIRED.into()));
        return;
    };
    if STATE.with_borrow(|state| !state.closing && state.agent_tab == Some(tab)) {
        if let Some(dialog) = frame.open_dialog(id) {
            done(Ok(dialog));
            return;
        }
        if frame.current() {
            frame.observe(id, query, done);
            return;
        }
    }
    done(Err(EXPIRED.into()));
}

pub(super) fn event(tab: i32, message: &Json) -> bool {
    let Some(method) = message["method"].as_str() else {
        return false;
    };
    if method != "Target.attachedToTarget" && method != "Target.detachedFromTarget" {
        return false;
    }
    let params = &message["params"];
    let Some(id) = params["sessionId"].as_str() else {
        return true;
    };
    SESSIONS.with_borrow_mut(|sessions| {
        let Some(frames) = sessions.get_mut(&tab) else {
            return;
        };
        if method == "Target.attachedToTarget" && params["targetInfo"]["type"] == "iframe" {
            let parent = message["sessionId"].as_str().map(str::to_owned);
            if let Some(target) = params["targetInfo"]["targetId"].as_str() {
                frames
                    .related
                    .insert((parent, target.to_owned()), id.to_owned());
            }
        } else if method == "Target.detachedFromTarget" {
            frames
                .related
                .retain(|(parent, _), session| session != id && parent.as_deref() != Some(id));
        }
    });
    true
}

#[derive(Clone)]
struct Channel {
    tab: i32,
    session: Option<String>,
}

impl Channel {
    fn send(&self, method: &str, args: Json, done: Reply) {
        cdp_session(self.tab, self.session.as_deref(), method, args, done);
    }

    fn related(&self, frame: &str) -> Option<Self> {
        let key = (self.session.clone(), frame.to_owned());
        SESSIONS.with_borrow(|sessions| {
            sessions.get(&self.tab)?.related.get(&key).map(|id| Self {
                tab: self.tab,
                session: Some(id.clone()),
            })
        })
    }
}

pub(super) struct RemoteObject {
    channel: Channel,
    id: String,
}

impl RemoteObject {
    fn from_reply(channel: Channel, reply: &Json) -> Option<Self> {
        Self::from_value(channel, &reply["result"])
    }

    fn from_value(channel: Channel, value: &Json) -> Option<Self> {
        value["objectId"].as_str().map(|id| Self {
            channel,
            id: id.to_owned(),
        })
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }
}

impl Drop for RemoteObject {
    fn drop(&mut self) {
        if STATE.with_borrow(|state| state.closing) {
            return;
        }
        self.channel.send(
            "Runtime.releaseObject",
            json!({"objectId":self.id}),
            Box::new(|_| {}),
        );
    }
}

type FrameReply = Box<dyn FnOnce(Result<Rc<Document>, String>)>;
type NodeReply = Box<dyn FnOnce(Result<RemoteObject, String>)>;

struct FrameOwner {
    parent: Rc<Document>,
    element: RemoteObject,
    frame_id: String,
    backend_id: i64,
}

pub(super) struct Document {
    channel: Channel,
    owner: upload::Page,
    context: i64,
    anchor: Option<RemoteObject>,
    origins: Vec<String>,
    embedder: Option<Rc<FrameOwner>>,
    url: Option<String>,
}

impl Document {
    pub(super) fn main(tab: i32, owner: upload::Page, context: i64) -> Rc<Self> {
        Rc::new(Self {
            channel: Channel { tab, session: None },
            owner,
            context,
            anchor: None,
            origins: Vec::new(),
            embedder: None,
            url: None,
        })
    }

    pub(super) fn current(&self) -> bool {
        upload::page(self.channel.tab).is_ok_and(|page| page.same_document(&self.owner))
            && !navigation::browse_blocked(self.owner.origin())
            && self
                .origins
                .iter()
                .all(|origin| !navigation::browse_blocked(origin))
            && self.channel.session.as_ref().is_none_or(|id| {
                SESSIONS.with_borrow(|sessions| {
                    sessions
                        .get(&self.channel.tab)
                        .is_some_and(|frames| frames.related.values().any(|session| session == id))
                })
            })
    }

    pub(super) fn call(&self, mut args: Json, done: Reply) {
        if !self.current() {
            done(Err(
                "The assigned form page or frame permission changed".into()
            ));
            return;
        }
        if args["objectId"].is_null() {
            if let Some(anchor) = &self.anchor {
                args["objectId"] = json!(anchor.id);
            } else {
                args["executionContextId"] = json!(self.context);
            }
        }
        self.channel.send("Runtime.callFunctionOn", args, done);
    }

    pub(super) fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    pub(super) fn origin(&self) -> &str {
        self.origins.last().map(String::as_str).unwrap_or(self.owner.origin())
    }

    pub(super) fn select_file(&self, object: RemoteObject, path: String, done: Reply) {
        if !self.current() {
            done(Err(EXPIRED.into()));
            return;
        }
        self.channel.send("DOM.setFileInputFiles", json!({"files":[path],"objectId":object.id()}), Box::new(move |result| {
            drop(object);
            done(result);
        }));
    }

    pub(super) fn resolve_node(&self, node: i64, done: NodeReply) {
        if !self.current() {
            done(Err(EXPIRED.into()));
            return;
        }
        let channel = self.channel.clone();
        self.channel.send(
            "DOM.resolveNode",
            json!({"backendNodeId":node,"executionContextId":self.context}),
            Box::new(move |result| {
                let object = result
                    .ok()
                    .and_then(|reply| RemoteObject::from_value(channel, &reply["object"]));
                done(object.ok_or_else(|| {
                    "Browser field or iframe reference expired. Observe the page again.".into()
                }));
            }),
        );
    }

    fn child_node(self: Rc<Self>, node: i64, prompt: bool, done: FrameReply) {
        let parent = self.clone();
        self.resolve_node(node, Box::new(move |object| {
            let object = match object {
                Ok(object) => object,
                Err(error) => { done(Err(error)); return; }
            };
            let owner = parent.clone();
            parent.call(json!({"objectId":object.id,
                "functionDeclaration":"function(expected) { return (expected === null || expected === document.URL) && this.isConnected && this.ownerDocument === document && this.matches('iframe,frame') && this.getClientRects().length > 0 && getComputedStyle(this).visibility === 'visible'; }",
                "arguments":[{"value":parent.url}],"returnByValue":true}), Box::new(move |result| {
                if result.is_ok_and(|reply| reply["result"]["value"] == true) { owner.describe_owner(object, prompt, done); }
                else { done(Err(EXPIRED.into())); }
            }));
        }));
    }

    pub(super) fn confirm(&self, done: Reply) {
        self.readiness(None, Box::new(move |result| done(result.map(|_| Json::Null))));
    }

    fn readiness(&self, busy: Option<&'static str>, done: Box<dyn FnOnce(Result<bool, String>)>) {
        self.call(json!({"functionDeclaration":CHECK_DOCUMENT,"arguments":[{"value":self.url},{"value":busy}],"returnByValue":true}),
            Box::new(move |result| done(result.ok().and_then(|reply| reply["result"]["value"].as_bool()).ok_or_else(|| EXPIRED.into()))));
    }

    fn open_dialog(&self, id: u64) -> Option<Json> {
        dialog::observation(self.channel.tab, self.url()?, true).map(|mut reply| {
            reply["frame"] = json!(id);
            reply
        })
    }

    fn pending_observation(&self, id: u64, revision: u64) -> Json {
        json!({"tabId":self.channel.tab,"document":revision,"url":self.url,"frame":id,"title":"","settled":false,"truncated":false,"nodes":[]})
    }

    fn observe(self: Rc<Self>, id: u64, query: Option<search::Search>, done: Reply) {
        if let Some(dialog) = self.open_dialog(id) {
            done(Ok(dialog));
            return;
        }
        let observed = self.clone();
        self.readiness(Some(super::readiness::BUSY_REGION), Box::new(move |result| {
            if let Some(dialog) = observed.open_dialog(id) { done(Ok(dialog)); return; }
            let Some(observed_doc) = document(observed.channel.tab) else { return done(Err(EXPIRED.into())); };
            match result {
                Ok(true) => {}
                Ok(false) => return done(Ok(observed.pending_observation(id, observed_doc))),
                Err(error) => return done(Err(error)),
            }
            let frame = observed.clone();
            let frame_id = observed.embedder.as_ref().map(|owner| owner.frame_id.as_str());
            observed.channel.send("Accessibility.getFullAXTree", json!({"frameId":frame_id}), Box::new(move |result| {
                if let Some(dialog) = frame.open_dialog(id) { done(Ok(dialog)); return; }
                let tab = frame.channel.tab;
                let prepared = result.and_then(|mut tree| {
                    if document(tab) != Some(observed_doc) { return Err(EXPIRED.into()); }
                    let Json::Array(nodes) = tree["nodes"].take() else {
                        return Err("CEF returned no iframe accessibility tree".into());
                    };
                    let title = nodes.iter().find(|node| node["role"]["value"] == "RootWebArea")
                        .and_then(|node| node["name"]["value"].as_str()).unwrap_or("");
                    let output = json!({"tabId":tab,"document":observed_doc,"url":frame.url,"frame":id,"title":title,"settled":true});
                    Ok((nodes, output))
                });
                if prepared.as_ref().is_ok_and(|(nodes, _)| !super::readiness::has_accessible_content(nodes)) {
                    return done(Ok(frame.pending_observation(id, observed_doc)));
                }
                let finish: Reply = Box::new(move |snapshot| {
                    let checked = frame.clone();
                    frame.readiness(Some(super::readiness::BUSY_REGION), Box::new(move |active| {
                        if let Some(dialog) = checked.open_dialog(id) { done(Ok(dialog)); return; }
                        if document(tab) != Some(observed_doc) { done(Err(EXPIRED.into())); return; }
                        done(match active {
                            Ok(true) => snapshot,
                            Ok(false) => Ok(checked.pending_observation(id, observed_doc)),
                            Err(error) => Err(error),
                        });
                    }));
                });
                match (query, prepared) {
                    (Some(query), Ok((nodes, output))) => search::project(tab, query, nodes, output, finish),
                    (_, Ok((mut nodes, mut output))) => {
                        output["truncated"] = json!(nodes.len() > MAX_AX_NODES);
                        nodes.truncate(MAX_AX_NODES);
                        output["nodes"] = Json::Array(nodes);
                        finish(Ok(output));
                    }
                    (_, Err(error)) => finish(Err(error)),
                }
            }));
        }));
    }

    pub(super) fn child(self: Rc<Self>, selector: &str, done: FrameReply) {
        let parent = self.clone();
        self.call(
            json!({"functionDeclaration":with_open_selector(SELECT_FRAME), "arguments":[{"value":selector}]}),
            Box::new(move |result| {
                let object = result
                    .ok()
                    .and_then(|reply| RemoteObject::from_reply(parent.channel.clone(), &reply));
                let Some(object) = object else {
                    done(Err(
                        "Expected one visible iframe for each frame selector".into()
                    ));
                    return;
                };
                parent.describe_owner(object, true, done);
            }),
        );
    }

    fn walk(
        self: Rc<Self>,
        mut parents: std::vec::IntoIter<String>,
        revision: u64,
        done: FrameReply,
    ) {
        if document(self.channel.tab) != Some(revision) || !self.current() {
            done(Err(EXPIRED.into()));
            return;
        }
        if let Some(selector) = parents.next() {
            self.child(
                &selector,
                Box::new(move |result| match result {
                    Ok(next) => next.walk(parents, revision, done),
                    Err(error) => done(Err(error)),
                }),
            );
        } else {
            done(Ok(self));
        }
    }

    fn iframe_origin(self: Rc<Self>, node: i64, done: Box<dyn FnOnce(Option<String>)>) {
        let parent = self.clone();
        self.resolve_node(node, Box::new(move |object| {
            let Ok(object) = object else { done(None); return; };
            parent.call(json!({"objectId":object.id(),"functionDeclaration":"function() { return this.isConnected && this.matches('iframe,frame') ? this.src : null; }", "returnByValue":true}),
                Box::new(move |result| {
                    drop(object);
                    done(result.ok().and_then(|reply| reply["result"]["value"].as_str().and_then(http_url)).map(|url| url.origin().ascii_serialization()));
                }));
        }));
    }

    fn describe_owner(self: Rc<Self>, object: RemoteObject, prompt: bool, done: FrameReply) {
        if !self.current() {
            done(Err("The assigned form page changed".into()));
            return;
        }
        let parent = self.clone();
        self.channel.send(
            "DOM.describeNode",
            json!({"objectId":object.id}),
            Box::new(move |result| {
                let owner = result.ok().and_then(|reply| {
                    let node = &reply["node"];
                    Some(Rc::new(FrameOwner {
                        parent: parent.clone(),
                        element: object,
                        frame_id: node["frameId"].as_str()?.to_owned(),
                        backend_id: node["backendNodeId"].as_i64()?,
                    }))
                });
                let Some(owner) = owner else {
                    done(Err("The selected iframe has no live document".into()));
                    return;
                };
                let local = parent.channel.clone();
                owner.create_world(local, true, prompt, done);
            }),
        );
    }
}

impl FrameOwner {
    fn create_world(
        self: Rc<Self>,
        channel: Channel,
        try_remote: bool,
        prompt: bool,
        done: FrameReply,
    ) {
        if !self.parent.current() {
            done(Err("The assigned form page changed".into()));
            return;
        }
        let world = channel.clone();
        channel.send(
            "Page.createIsolatedWorld",
            json!({"worldName":WORLD,"frameId":self.frame_id}),
            Box::new(move |result| {
                if let Some(context) = result
                    .ok()
                    .and_then(|reply| reply["executionContextId"].as_i64())
                {
                    self.pin(world, context, prompt, done);
                } else if try_remote && self.parent.current() {
                    self.attach(prompt, done);
                } else {
                    done(Err(
                        "The selected iframe navigated or its isolated world is unavailable".into(),
                    ));
                }
            }),
        );
    }

    fn attach(self: Rc<Self>, prompt: bool, done: FrameReply) {
        let tab = self.parent.channel.tab;
        if let Some(channel) = self.parent.channel.related(&self.frame_id) {
            self.create_world(channel, false, prompt, done);
            return;
        }
        SESSIONS.with_borrow_mut(|sessions| {
            sessions.entry(tab).or_default();
        });
        let channel = self.parent.channel.clone();
        channel.send(
            "Target.setAutoAttach",
            json!({"autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true,
            "filter":[{"type":"iframe","exclude":false},{"exclude":true}]}),
            Box::new(move |result| {
                if result.is_err() || !self.parent.current() {
                    done(Err(
                        "The selected iframe no longer has a related DevTools target".into(),
                    ));
                    return;
                }
                let Some(channel) = self.parent.channel.related(&self.frame_id) else {
                    done(Err(
                        "The selected iframe no longer has a related DevTools target".into(),
                    ));
                    return;
                };
                self.create_world(channel, false, prompt, done);
            }),
        );
    }

    fn pin(self: Rc<Self>, channel: Channel, context: i64, prompt: bool, done: FrameReply) {
        if !self.parent.current() {
            done(Err("The assigned form page changed".into()));
            return;
        }
        let frame_channel = channel.clone();
        channel.send(
            "Runtime.evaluate",
            json!({"contextId":context,"expression":"document"}),
            Box::new(move |result| {
                let anchor = result
                    .ok()
                    .and_then(|reply| RemoteObject::from_reply(frame_channel.clone(), &reply));
                let Some(anchor) = anchor else {
                    done(Err("The selected iframe has no current document".into()));
                    return;
                };
                let candidate = Document {
                    channel: frame_channel,
                    owner: self.parent.owner.clone(),
                    context,
                    anchor: Some(anchor),
                    origins: self.parent.origins.clone(),
                    embedder: Some(self),
                    url: None,
                };
                candidate.authorize(prompt, done);
            }),
        );
    }
}

impl Document {
    fn authorize(self, prompt: bool, done: FrameReply) {
        let Some(anchor) = &self.anchor else {
            done(Err("The selected iframe document is unavailable".into()));
            return;
        };
        if !self.current() {
            done(Err("The assigned form page changed".into()));
            return;
        }
        self.channel.clone().send("Runtime.callFunctionOn", json!({"objectId":anchor.id,
            "functionDeclaration":"function() { return this === document ? [document.URL, globalThis.origin] : null; }", "returnByValue":true}), Box::new(move |result| {
            if !self.current() {
                done(Err("The assigned form page changed".into()));
                return;
            }
            let reply = result.unwrap_or(Json::Null);
            let address = &reply["result"]["value"];
            let document_url = address[0].as_str().unwrap_or("");
            let origin = address[1].as_str().unwrap_or("");
            let parent_origin = self.origins.last().map(String::as_str).unwrap_or(self.owner.origin());
            let inherited = matches!(document_url, "about:srcdoc" | "about:blank") && origin == parent_origin;
            let url = http_url(document_url).filter(|url| url.origin().ascii_serialization() == origin);
            if !inherited && url.is_none() {
                done(Err("The iframe must use a non-opaque HTTP(S) or inherited origin".into()));
                return;
            }
            let available = !navigation::browse_blocked(origin) && navigation::allow_embedded(self.channel.tab, origin);
            let origin = origin.to_owned();
            let document_url = document_url.to_owned();
            let tab = self.channel.tab;
            let finish: Box<dyn FnOnce(bool)> = Box::new(move |allowed| {
                if !allowed || !self.current() {
                    done(Err("The iframe was blocked by Browser permissions or its page changed".into()));
                    return;
                }
                let mut document = self;
                document.origins.push(origin);
                document.url = Some(document_url);
                done(Ok(Rc::new(document)));
            });
            if let Some(url) = url.as_ref().filter(|_| prompt) {
                navigation::authorize_browse(tab, url, finish);
            } else {
                finish(if inherited { true } else { available });
            }
        }));
    }
}
