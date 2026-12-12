//! Host decisions for top-level CEF requests and tab-scoped popups.

use super::{Navigation, STATE, browser_for, close_tab, http_url, navigate, new_tab, send};
use cef::*;
use serde_json::{Value as Json, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    num::NonZeroU64,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use url::Url;

const PERMISSION_OFFSET: u64 = 1 << 40;
static RESOURCE_DISPATCH: Mutex<bool> = Mutex::new(true);

pub(super) fn stop_resource_dispatch() {
    *RESOURCE_DISPATCH.lock().expect("resource dispatch lock") = false;
}

fn post_resource_task(task: &mut Task) -> bool {
    let accepting = RESOURCE_DISPATCH.lock().expect("resource dispatch lock");
    *accepting && post_task(ThreadId::UI, Some(task)) == 1
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd)]
enum Policy {
    Allow,
    #[default]
    Ask,
    Block,
}

impl Policy {
    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "allow" => Ok(Self::Allow),
            "ask" => Ok(Self::Ask),
            "block" => Ok(Self::Block),
            _ => Err("Invalid navigation policy".into()),
        }
    }
}

#[derive(Clone)]
pub(super) struct Source {
    tab_id: i32,
    revision: u64,
    url: String,
    origin: Option<String>,
    agent: bool,
}

impl Source {
    fn capture(browser: &Browser) -> Option<Self> {
        let tab_id = browser.identifier();
        let url = CefString::from(&browser.main_frame()?.url()).to_string();
        STATE.with_borrow(|state| {
            let tab = state.tabs.get(&tab_id)?;
            (!state.closing).then_some(Self {
                tab_id,
                revision: tab.document,
                url,
                origin: tab.origin.clone(),
                agent: state.agent_tab == Some(tab_id),
            })
        })
    }

    fn current(&self) -> bool {
        browser_for(self.tab_id)
            .and_then(|browser| Self::capture(&browser))
            .is_some_and(|current| {
                current.revision == self.revision
                    && current.url == self.url
                    && current.origin == self.origin
                    && current.agent == self.agent
            })
    }
}

#[derive(Clone)]
pub(super) enum Actor {
    User,
    Agent(bool),
    Popup(Source),
    PageAgent(u64),
}

pub(super) struct ClickRequest {
    method: &'static str,
    form: bool,
    identifier: Option<NonZeroU64>,
}

impl ClickRequest {
    pub(super) fn new(method: &'static str, form: bool) -> Self {
        Self { method, form, identifier: None }
    }

    pub(super) fn is_form(&self) -> bool { self.form }

    fn accepts(&mut self, identifier: u64, initial: bool, method: &str, form: bool) -> bool {
        let Some(identifier) = NonZeroU64::new(identifier) else { return false; };
        if let Some(bound) = self.identifier { return bound == identifier; }
        if !initial || self.method != method || self.form != form { return false; }
        self.identifier = Some(identifier);
        true
    }
}

pub(super) fn is_form_submission(transition: TransitionType) -> bool {
    transition.get_raw() & TransitionType::SOURCE_MASK.get_raw() == TransitionType::FORM_SUBMIT.get_raw()
}

struct Pending {
    source: Source,
    target_tab: i32,
    request_id: Option<u64>,
    origin: String,
    finish: Box<dyn FnOnce(bool)>,
}

#[derive(Default)]
struct Settings {
    desktop: Option<Policy>,
    agent: Policy,
    sites: BTreeMap<String, Policy>,
    gestures: BTreeMap<i32, (u64, String)>,
    pending: BTreeMap<u64, Pending>,
    next: u32,
}

thread_local! { static SETTINGS: RefCell<Settings> = RefCell::default(); }

pub(super) fn configure(args: &Json, from_host: bool) -> Result<(), String> {
    let Some(value) = args["navigationPolicy"].as_str() else {
        return Ok(());
    };
    let policy = Policy::parse(value)?;
    SETTINGS.with_borrow_mut(|state| {
        if from_host {
            state.agent = policy;
        } else {
            state.desktop = Some(policy);
        }
    });
    if policy == Policy::Block {
        super::page_agent::cancel_blocked();
        super::page_script::cancel(None, "Browser permissions blocked JavaScript execution");
        cancel_matching(|_| true);
    }
    Ok(())
}

pub(super) fn configure_sites(args: &Json) -> Result<(), String> {
    let sites = args
        .as_object()
        .ok_or("Expected CEF navigation site rules")?
        .iter()
        .map(|(origin, value)| {
            let policy = Policy::parse(value.as_str().ok_or("Expected a navigation site policy")?)?;
            Ok((origin.clone(), policy))
        })
        .collect::<Result<_, String>>()?;
    SETTINGS.with_borrow_mut(|state| state.sites = sites);
    super::page_agent::cancel_blocked();
    super::page_script::cancel_blocked();
    cancel_matching(|pending| policy(&pending.origin, false) == Policy::Block);
    Ok(())
}

fn policy(origin: &str, authorized: bool) -> Policy {
    SETTINGS.with_borrow(|state| {
        let global = state
            .desktop
            .map_or(state.agent, |desktop| desktop.max(state.agent));
        let site = state.sites.get(origin).copied();
        if global == Policy::Block || site == Some(Policy::Block) {
            Policy::Block
        } else if authorized {
            Policy::Allow
        } else {
            site.unwrap_or(global)
        }
    })
}

pub(super) fn browse_blocked(origin: &str) -> bool {
    policy(origin, false) == Policy::Block
}

pub(super) fn allow_embedded(tab_id: i32, origin: &str) -> bool {
    let page = STATE.with_borrow(|state| {
        let tab = state.tabs.get(&tab_id)?;
        let agent_popup = tab.navigation.as_ref().is_some_and(|nav| matches!(nav.actor, Actor::Popup(_)));
        Some((tab.origin.as_deref() == Some(origin), state.agent_tab == Some(tab_id) || agent_popup))
    });
    let Some((same_origin, agent)) = page else { return false; };
    let blocked = SETTINGS.with_borrow(|state| state.sites.get(origin) == Some(&Policy::Block));
    !blocked && (!agent || same_origin || policy(origin, false) == Policy::Allow)
}

pub(super) fn blocked_browse(tab_id: i32, origin: &str) -> bool {
    let revision = STATE.with_borrow(|state| {
        let tab = state.tabs.get(&tab_id)?;
        let agent_popup = tab
            .navigation
            .as_ref()
            .is_some_and(|nav| matches!(nav.actor, Actor::Popup(_)));
        (state.agent_tab == Some(tab_id) || agent_popup).then_some(tab.document)
    });
    if let Some(revision) = revision.filter(|_| policy(origin, false) == Policy::Block) {
        let _ = post_task(ThreadId::UI, Some(&mut DeniedBrowse::new(tab_id, revision)));
        return true;
    }
    false
}

wrap_task! {
    struct DeniedBrowse { tab_id: i32, revision: u64, }
    impl Task {
        fn execute(&self) {
            if super::document(self.tab_id) == Some(self.revision) {
                super::reject_navigation(self.tab_id, "Navigation was blocked by Browser permissions");
            }
        }
    }
}

fn decide(
    source: Source,
    target_tab: i32,
    request_id: Option<u64>,
    url: &Url,
    authorized: bool,
    finish: Box<dyn FnOnce(bool)>,
) {
    let origin = url.origin().ascii_serialization();
    if !source.current() {
        finish(false);
        return;
    }
    let same_origin = source.origin.as_deref() == Some(origin.as_str());
    match policy(&origin, authorized || same_origin) {
        Policy::Allow => finish(true),
        Policy::Block => finish(false),
        Policy::Ask => {
            let id = SETTINGS.with_borrow_mut(|state| {
                state.next += 1;
                let id = PERMISSION_OFFSET + u64::from(state.next);
                state.pending.insert(
                    id,
                    Pending {
                        source: source.clone(),
                        target_tab,
                        request_id,
                        origin: origin.clone(),
                        finish,
                    },
                );
                id
            });
            let page_agent = STATE.with_borrow(|state| state.tabs.get(&target_tab).and_then(|tab| tab.navigation.as_ref())
                .is_some_and(|nav| matches!(nav.actor, Actor::PageAgent(_))));
            let mut request = json!({"kind":"navigation","origin":origin});
            if page_agent { request["scope"] = json!("page-agent"); }
            send(json!({"type":"agent","message":{"event":"browser:permission","id":id,"tabId":source.tab_id,"request":request}}));
        }
    }
}

pub(super) fn authorize_browse(tab_id: i32, target: &Url, finish: Box<dyn FnOnce(bool)>) {
    if let Some(source) = browser_for(tab_id)
        .and_then(|browser| Source::capture(&browser))
        .filter(|source| source.agent)
    {
        decide(source, tab_id, None, target, false, finish);
    } else {
        finish(false);
    }
}

pub(super) fn permission(args: &Json) {
    let Some(id) = args["id"].as_u64() else {
        return;
    };
    let pending = SETTINGS.with_borrow_mut(|state| state.pending.remove(&id));
    if let Some(pending) = pending {
        let allowed = matches!(args["choice"].as_str(), Some("once" | "always"))
            && pending.source.current()
            && policy(&pending.origin, false) != Policy::Block;
        (pending.finish)(allowed);
    }
}

fn cancel_matching(matches: impl Fn(&Pending) -> bool) {
    let pending = SETTINGS.with_borrow(|state| {
        state
            .pending
            .iter()
            .filter_map(|(id, pending)| matches(pending).then_some(*id))
            .collect::<Vec<_>>()
    });
    for id in pending {
        let pending = SETTINGS.with_borrow_mut(|state| state.pending.remove(&id));
        if let Some(pending) = pending {
            send(
                json!({"type":"agent","message":{"event":"browser:permission-cancelled","id":id}}),
            );
            (pending.finish)(false);
        }
    }
}

pub(super) fn cancel_pending(tab_id: Option<i32>) {
    SETTINGS.with_borrow_mut(|state| {
        state
            .gestures
            .retain(|id, _| tab_id.is_some_and(|tab| tab != *id))
    });
    cancel_matching(|pending| {
        tab_id.is_none_or(|tab| tab == pending.source.tab_id || tab == pending.target_tab)
    });
}

pub(super) fn changed_url(tab: i32, url: &str) {
    SETTINGS.with_borrow_mut(|state| {
        state.gestures.remove(&tab);
    });
    cancel_matching(|pending| pending.source.tab_id == tab && pending.source.url != url);
}

pub(super) fn user_gesture(tab: i32, url: String) {
    let revision = STATE.with_borrow(|state| {
        (state.agent_tab != Some(tab) && state.visible_tab == Some(tab))
            .then(|| state.tabs.get(&tab).map(|tab| tab.document))
            .flatten()
    });
    if let Some(revision) = revision {
        user_transition(tab, revision, url);
    }
}

pub(super) fn user_transition(tab: i32, revision: u64, url: String) {
    SETTINGS.with_borrow_mut(|state| {
        state.gestures.insert(tab, (revision, url));
    });
}

pub(super) fn same_network_url(a: &str, b: &str) -> bool {
    a.split('#').next() == b.split('#').next()
}

fn navigation_started(tab_id: i32, url: &Url) {
    STATE.with_borrow_mut(|state| {
        if let Some(nav) = state
            .tabs
            .get_mut(&tab_id)
            .and_then(|tab| tab.navigation.as_mut())
        {
            nav.target_url = url.to_string();
            nav.accepted_origin = Some(url.origin().ascii_serialization());
        }
    });
}

fn request(request_id: u64, cef_request: u64, tab_id: i32, url: &str, method: &str, form_submission: bool, callback: Callback) {
    if let Some(allowed) = super::document_tools::source_request(tab_id, url) {
        if allowed { callback.cont(); } else { callback.cancel(); }
        return;
    }
    let Some(url) = http_url(url) else {
        callback.cancel();
        return;
    };
    let origin = url.origin().ascii_serialization();
    if std::env::var("HYDRA_CEF_LAB_FIXTURE_ORIGIN").is_ok_and(|owned| owned != origin)
        && !std::env::var("HYDRA_CEF_LAB_FIXTURE_REDIRECT_ORIGIN")
            .is_ok_and(|owned| owned == origin)
    {
        callback.cancel();
        return;
    }
    let Some(source) = browser_for(tab_id).and_then(|browser| Source::capture(&browser)) else {
        callback.cancel();
        return;
    };
    let navigation = STATE.with_borrow_mut(|state| {
        let Some(nav) = state.tabs.get_mut(&tab_id).and_then(|tab| tab.navigation.as_mut()) else { return Ok(None); };
        let initial = nav.accepted_origin.is_none() && same_network_url(&nav.initial_url, url.as_str());
        if let Some(click) = nav.click_request.as_mut() && !click.accepts(cef_request, initial, method, form_submission) {
            return Err(());
        }
        Ok(Some((nav.actor.clone(), nav.accepted_origin.as_ref() == Some(&origin), initial,
            nav.accepted_origin.is_some(), nav.click_request.is_some())))
    });
    let Ok(navigation) = navigation else { callback.cancel(); return; };
    let user_gesture = SETTINGS
        .with_borrow_mut(|state| state.gestures.remove(&tab_id))
        .is_some_and(|(revision, target)| {
            !source.agent && revision == source.revision && same_network_url(&target, url.as_str())
        });
    if user_gesture && navigation.is_none() {
        STATE.with_borrow_mut(|state| {
            if let Some(tab) = state.tabs.get_mut(&tab_id) {
                tab.navigation = Some(Navigation {
                    initial_url: url.to_string(),
                    target_url: url.to_string(),
                    accepted_origin: None,
                    actor: Actor::User,
                    complete_on_address_change: false,
                    previous_origin: tab.origin.clone(),
                    click_request: None,
                    done: None,
                });
            }
        });
    }
    if user_gesture || matches!(navigation, Some((Actor::User, _, _, _, _))) {
        navigation_started(tab_id, &url);
        callback.cont();
        return;
    }
    let (source, approved, page_agent) = match navigation {
        Some((Actor::Popup(opener), same_origin, initial, _, _)) => (opener, same_origin || initial, None),
        Some((Actor::Agent(approved), same_origin, initial, _, _)) if source.agent => {
            (source, same_origin || (approved && initial), None)
        }
        Some((Actor::PageAgent(operation), same_origin, initial, accepted, native_click)) => {
            if !source.agent || !(initial || accepted) || !super::page_agent::owns_navigation(tab_id, operation) {
                callback.cancel();
                return;
            }
            (source, same_origin, Some((operation, initial && !native_click)))
        }
        _ if source.agent => (source, false, None),
        _ => {
            if http_url(&source.url).is_some_and(|current| current.origin() == url.origin()) {
                callback.cont();
            } else {
                callback.cancel();
            }
            return;
        }
    };
    let target = url.clone();
    decide(
        source,
        tab_id,
        Some(request_id),
        &url,
        approved,
        Box::new(move |allowed| {
            if page_agent.is_some_and(|(operation, _)| !super::page_agent::owns_navigation(tab_id, operation)) {
                callback.cancel();
                return;
            }
            if allowed {
                navigation_started(tab_id, &target);
                if let Some((operation, true)) = page_agent {
                    super::page_agent::navigation_accepted(tab_id, operation);
                }
                if page_agent.is_none_or(|(operation, _)| super::page_agent::owns_navigation(tab_id, operation)) {
                    callback.cont();
                } else {
                    callback.cancel();
                }
            } else {
                super::reject_navigation(tab_id, "Navigation was blocked by Browser permissions");
                callback.cancel();
            }
        }),
    );
}

pub(super) fn resource_handler() -> ResourceRequestHandler {
    static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
    MainResource::new(NEXT_REQUEST.fetch_add(1, Ordering::Relaxed))
}

wrap_resource_request_handler! {
    struct MainResource { request_id: u64, }
    impl ResourceRequestHandler {
        fn on_before_resource_load(&self, browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, callback: Option<&mut Callback>) -> ReturnValue {
            let Some(((browser, request), callback)) = browser.zip(request).zip(callback) else { return ReturnValue::CANCEL };
            if crate::protected_host::blocked(&CefString::from(&request.url()).to_string()) { return ReturnValue::CANCEL; }
            if post_resource_task(&mut Load::new(self.request_id, request.identifier(), browser.identifier(), CefString::from(&request.url()).to_string(), CefString::from(&request.method()).to_string(), is_form_submission(request.transition_type()), callback.clone())) {
                ReturnValue::CONTINUE_ASYNC
            } else { ReturnValue::CANCEL }
        }

        fn on_resource_redirect(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _request: Option<&mut Request>, _response: Option<&mut Response>, destination: Option<&mut CefString>) {
            crate::protected_host::redirect(destination);
        }

        fn on_resource_load_complete(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _request: Option<&mut Request>, _response: Option<&mut Response>, status: UrlrequestStatus, _bytes: i64) {
            if status == UrlrequestStatus::CANCELED || status == UrlrequestStatus::FAILED {
                post_resource_task(&mut CancelLoad::new(self.request_id));
            }
        }
    }
}

wrap_task! {
    struct Load { request_id: u64, cef_request: u64, tab_id: i32, url: String, method: String, form_submission: bool, callback: Callback, }
    impl Task {
        fn execute(&self) { request(self.request_id, self.cef_request, self.tab_id, &self.url, &self.method, self.form_submission, self.callback.clone()); }
    }
}

wrap_task! {
    struct CancelLoad { request_id: u64, }
    impl Task {
        fn execute(&self) { cancel_matching(|pending| pending.request_id == Some(self.request_id)); }
    }
}

pub(super) fn schedule_popup(browser: &Browser, revision: u64, url: String, agent: bool) {
    if let Some(source) = Source::capture(browser)
        .filter(|source| source.revision == revision && source.agent == agent)
    {
        let _ = post_task(ThreadId::UI, Some(&mut OpenPopup::new(source, url)));
    }
}

wrap_task! {
    struct OpenPopup { source: Source, url: String, }
    impl Task {
        fn execute(&self) {
            let Some(url) = http_url(&self.url) else { return };
            let source = self.source.clone();
            let target = url.clone();
            let open: Box<dyn FnOnce(bool)> = Box::new(move |allowed| {
                if !allowed || !source.current() { return; }
                let select = !source.agent && STATE.with_borrow(|state| state.visible_tab == Some(source.tab_id));
                let Ok(id) = new_tab(select) else { return; };
                let Some(browser) = browser_for(id) else { return; };
                let actor = if source.agent { Actor::Popup(source) } else { Actor::User };
                navigate(&browser, Some(target.as_str()), actor, Box::new(move |result| {
                    if result.is_err() { let _ = close_tab(Some(id)); }
                }));
            });
            if self.source.agent { decide(self.source.clone(), self.source.tab_id, None, &url, false, open); }
            else { open(true); }
        }
    }
}
