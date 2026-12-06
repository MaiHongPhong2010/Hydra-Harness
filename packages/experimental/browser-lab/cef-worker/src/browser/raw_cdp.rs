//! Approved CDP calls use a separate Chromium session on the currently assigned page.

use super::{Json, Reply, STATE, cdp, cdp_session, dialog, json, navigation};
use cef::{CefString, ImplBrowser, ImplFrame, Time, time_now};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
};

const MAX_PARAMS: usize = 64 * 1024;
const MAX_RESULT: usize = 1024 * 1024;
const MAX_EVENT_BYTES: usize = 4 * MAX_RESULT;
const MAX_EVENTS: usize = 1000;
const MAX_PAGE: u64 = 100;
const LOST_SCOPE: &str = "The approved CDP tab or document changed";

struct Scope {
    tab: i32,
    document: u64,
    origin: String,
    revision: u64,
    session: Option<String>,
    active_call: Option<u64>,
    events: VecDeque<(usize, Json)>,
    event_bytes: usize,
}

struct Access {
    allowed: bool,
    enabled: bool,
    desktop_revoked: bool,
    next_revision: u64,
    sequence: u64,
    scope: Option<Scope>,
    detaching: BTreeMap<String, i32>,
}

thread_local! {
    static ACCESS: RefCell<Access> = const { RefCell::new(Access {
        allowed: true, enabled: false, desktop_revoked: false, next_revision: 0, sequence: 0, scope: None,
        detaching: BTreeMap::new(),
    }) };
}

pub(super) fn configure(args: &Json, from_host: bool) -> bool {
    let allowed = ACCESS.with_borrow_mut(|state| {
        if from_host {
            if let Some(allowed) = args["fullCdpAccessAllowed"].as_bool() {
                state.allowed &= allowed;
            }
            state.enabled = args["fullCdpAccess"] == true;
        } else if let Some(enabled) = args["fullCdpAccess"].as_bool() {
            state.desktop_revoked = !enabled;
        }
        state.allowed
    });
    if enabled() {
        revoke_blocked();
    } else {
        release(None);
    }
    allowed
}

pub(super) fn enabled() -> bool {
    ACCESS.with_borrow(|state| state.allowed && state.enabled && !state.desktop_revoked)
}

pub(super) fn revoke_blocked() {
    let blocked = ACCESS.with_borrow(|state| {
        state
            .scope
            .as_ref()
            .is_some_and(|scope| navigation::browse_blocked(&scope.origin))
    });
    if blocked {
        release(None);
    }
}

fn page(tab_id: i32) -> Result<(u64, String), String> {
    if !enabled() {
        return Err("Full CDP access is disabled by settings or organization policy".into());
    }
    let (document, origin) = STATE
        .with_borrow(|state| {
            if state.closing || state.agent_tab != Some(tab_id) {
                return None;
            }
            let tab = state.tabs.get(&tab_id)?;
            if tab.renderer_lost || tab.source.is_some() || tab.navigation.is_some() {
                return None;
            }
            let frame = tab.browser.main_frame()?;
            let current = super::http_url(&CefString::from(&frame.url()).to_string())?
                .origin()
                .ascii_serialization();
            (tab.origin.as_deref() == Some(&current)).then_some((tab.document_instance, current))
        })
        .ok_or(LOST_SCOPE)?;
    if navigation::browse_blocked(&origin) {
        return Err("Browser permissions block CDP for this site".into());
    }
    Ok((document, origin))
}

fn target(tab: i32) -> Result<Json, String> {
    let (document, origin) = page(tab)?;
    let matches = ACCESS.with_borrow(|state| {
        state.scope.as_ref().is_some_and(|scope| {
            scope.tab == tab && scope.document == document && scope.origin == origin
        })
    });
    if !matches {
        release(None);
    }
    let revision = ACCESS.with_borrow_mut(|state| {
        if let Some(scope) = &state.scope {
            return scope.revision;
        }
        state.next_revision += 1;
        let revision = state.next_revision;
        state.scope = Some(Scope {
            tab,
            document,
            origin: origin.clone(),
            revision,
            session: None,
            active_call: None,
            events: VecDeque::new(),
            event_bytes: 0,
        });
        revision
    });
    Ok(json!({"tabId":tab,"origin":origin,"cdpScope":revision}))
}

fn checked(tab: i32, revision: u64, expected_origin: &str) -> Result<Option<String>, String> {
    let (document, origin) = page(tab)?;
    ACCESS
        .with_borrow(|state| {
            state
                .scope
                .as_ref()
                .filter(|scope| {
                    scope.tab == tab
                        && scope.document == document
                        && scope.revision == revision
                        && origin == expected_origin
                        && scope.origin == origin
                })
                .map(|scope| scope.session.clone())
        })
        .ok_or_else(|| LOST_SCOPE.into())
}

fn detach(tab: i32, session: &str) {
    let session = session.to_owned();
    ACCESS.with_borrow_mut(|state| state.detaching.insert(session.clone(), tab));
    cdp(
        tab,
        "Target.detachFromTarget",
        json!({"sessionId": session}),
        Box::new(move |_| {
            ACCESS.with_borrow_mut(|state| state.detaching.remove(&session));
        }),
    );
}

pub(super) fn release(tab: Option<i32>) {
    let detached = ACCESS.with_borrow_mut(|state| {
        if state
            .scope
            .as_ref()
            .is_some_and(|scope| tab.is_none_or(|tab| tab == scope.tab))
        {
            return state
                .scope
                .take()
                .and_then(|scope| Some((scope.tab, scope.session?)));
        }
        None
    });
    if let Some((tab, session)) = detached {
        detach(tab, &session);
    }
}

pub(super) fn attached(tab: i32) -> bool {
    ACCESS.with_borrow(|state| {
        state
            .scope
            .as_ref()
            .is_some_and(|scope| scope.tab == tab && scope.session.is_some())
            || state.detaching.values().any(|id| *id == tab)
    })
}

pub(super) fn cancel_call(id: u64) {
    let active = ACCESS.with_borrow(|state| {
        state
            .scope
            .as_ref()
            .is_some_and(|scope| scope.active_call == Some(id))
    });
    if active {
        release(None);
    }
}

fn method_domain(method: &str) -> Option<&str> {
    let (domain, operation) = method.split_once('.')?;
    (method.len() <= 128
        && [domain, operation].into_iter().all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic())
                && part.bytes().all(|c| c.is_ascii_alphanumeric())
        }))
    .then_some(domain)
}

fn check_command(method: &str, params: &Json) -> Result<(), String> {
    let domain = method_domain(method).ok_or("CDP method must use Domain.command syntax")?;
    if matches!(
        domain,
        "Browser"
            | "SystemInfo"
            | "Target"
            | "Tethering"
            | "Storage"
            | "Security"
            | "ServiceWorker"
            | "Cast"
            | "Tracing"
    ) || matches!(
        method,
        "DOM.setFileInputFiles"
            | "Input.dispatchDragEvent"
            | "Page.setDownloadBehavior"
            | "Page.createIsolatedWorld"
            | "Page.setBypassCSP"
            | "Page.crash"
            | "Page.close"
            | "Network.getAllCookies"
            | "Network.getCookies"
            | "Network.setCookie"
            | "Network.setCookies"
            | "Network.deleteCookies"
            | "Network.clearBrowserCookies"
            | "Network.clearBrowserCache"
            | "Network.loadNetworkResource"
    ) {
        return Err("This CDP command is outside the assigned page's debugging permissions".into());
    }
    if !params.is_object() || params.to_string().len() > MAX_PARAMS {
        return Err("Expected a CDP parameter object of at most 64 KiB".into());
    }
    Ok(())
}

pub(super) fn run(tab: i32, operation: &str, args: &Json, done: Reply) {
    if operation == "get_cdp_target" {
        done(target(tab));
        return;
    }
    let Some((revision, origin)) = args["cdpScope"]
        .as_u64()
        .zip(args["expectedOrigin"].as_str())
    else {
        done(Err(LOST_SCOPE.into()));
        return;
    };
    let session = match checked(tab, revision, origin) {
        Ok(session) => session,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    if operation == "cdp_read_events" {
        done(read_events(args));
        return;
    }
    if dialog::is_open(tab) {
        done(Err(
            "Respond to the open Browser dialog before sending CDP commands".into(),
        ));
        return;
    }
    let method = args["method"].as_str().unwrap_or_default();
    let params = &args["params"];
    if let Err(error) = check_command(method, params) {
        done(Err(error));
        return;
    }
    let Some(call_id) = args["cdpCallId"].as_u64() else {
        done(Err("CDP requires a browser call id".into()));
        return;
    };
    let started = ACCESS.with_borrow_mut(|state| {
        let Some(scope) = state
            .scope
            .as_mut()
            .filter(|scope| scope.active_call.is_none())
        else {
            return false;
        };
        scope.active_call = Some(call_id);
        true
    });
    if !started {
        done(Err(
            "The assigned page already has a CDP command in progress".into(),
        ));
        return;
    }
    let done: Reply =
        Box::new(move |result| {
            ACCESS.with_borrow_mut(|state| {
                if let Some(scope) = state.scope.as_mut().filter(|scope| {
                    scope.revision == revision && scope.active_call == Some(call_id)
                }) {
                    scope.active_call = None;
                }
            });
            done(result);
        });
    let attach_origin = origin.to_owned();
    let origin = attach_origin.clone();
    let method = method.to_owned();
    let params = params.clone();
    let send = move |result: Result<String, String>| {
        let session = match result {
            Ok(session) => session,
            Err(error) => {
                done(Err(error));
                return;
            }
        };
        let issued_session = session.clone();
        cdp_session(
            tab,
            Some(&session),
            &method,
            params,
            Box::new(move |result| {
                done(checked(tab, revision, &origin).and_then(|current| {
                    if current.as_deref() != Some(&issued_session) {
                        return Err(LOST_SCOPE.into());
                    }
                    let result = result?;
                    if result.to_string().len() > MAX_RESULT {
                        return Err("The CDP result exceeds 1 MiB".into());
                    }
                    Ok(result)
                }));
            }),
        );
    };
    if let Some(session) = session {
        send(Ok(session));
        return;
    }
    attach(tab, revision, attach_origin, Box::new(send));
}

fn attach(tab: i32, revision: u64, origin: String, done: Box<dyn FnOnce(Result<String, String>)>) {
    cdp(
        tab,
        "Target.getTargetInfo",
        json!({}),
        Box::new(move |result| {
            let info = match result {
                Ok(info) => info,
                Err(error) => {
                    done(Err(error));
                    return;
                }
            };
            let Some(id) = info["targetInfo"]["targetId"]
                .as_str()
                .filter(|_| info["targetInfo"]["type"] == "page")
            else {
                done(Err("CDP could not identify the assigned page".into()));
                return;
            };
            if let Err(error) = checked(tab, revision, &origin) {
                done(Err(error));
                return;
            }
            cdp(
                tab,
                "Target.attachToTarget",
                json!({"targetId":id,"flatten":true}),
                Box::new(move |result| {
                    done(result.and_then(|result| {
                        let session = result["sessionId"]
                            .as_str()
                            .ok_or("CEF did not attach the CDP session")?;
                        match checked(tab, revision, &origin) {
                            Ok(None) => ACCESS.with_borrow_mut(|state| {
                                if let Some(scope) = &mut state.scope {
                                    scope.session = Some(session.to_owned());
                                }
                                Ok(session.to_owned())
                            }),
                            other => {
                                detach(tab, session);
                                other.and_then(|session| session.ok_or_else(|| LOST_SCOPE.into()))
                            }
                        }
                    }));
                }),
            );
        }),
    );
}

pub(super) fn event(tab: i32, value: &Json, bytes: usize) -> bool {
    let Some(method) = value["method"].as_str() else {
        return false;
    };
    ACCESS.with_borrow_mut(|state| {
        let Some(scope) = state.scope.as_mut().filter(|scope| scope.tab == tab) else {
            return false;
        };
        let Some(session) = scope.session.as_deref() else {
            return false;
        };
        if method == "Target.detachedFromTarget"
            && value["sessionId"].is_null()
            && value["params"]["sessionId"] == session
        {
            state.scope = None;
            return true;
        }
        if value["sessionId"] != session {
            return false;
        }
        if bytes > MAX_PARAMS || method_domain(method).is_none() {
            return true;
        }
        let mut time = Time::default();
        if time_now(Some(&mut time)) == 0 {
            return true;
        }
        let received_at = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            time.year,
            time.month,
            time.day_of_month,
            time.hour,
            time.minute,
            time.second,
            time.millisecond
        );
        state.sequence += 1;
        let params = value["params"].as_object();
        let event = json!({"sequence":state.sequence,"method":method,"receivedAt":received_at,
            "params":params.map_or_else(|| json!({}), |params| json!(params))});
        let bytes = event.to_string().len();
        scope.events.push_back((bytes, event));
        scope.event_bytes += bytes;
        while scope.events.len() > MAX_EVENTS || scope.event_bytes > MAX_EVENT_BYTES {
            if let Some((size, _)) = scope.events.pop_front() {
                scope.event_bytes -= size;
            }
        }
        true
    })
}

fn read_events(args: &Json) -> Result<Json, String> {
    let after = args["afterSequence"]
        .as_u64()
        .ok_or("Expected a CDP event cursor")?;
    let limit = args["limit"]
        .as_u64()
        .filter(|limit| (1..=MAX_PAGE).contains(limit))
        .ok_or("Expected a CDP event limit from 1 to 100")?;
    let filter = args["method"].as_str();
    if filter.is_some_and(|method| method_domain(method).is_none()) {
        return Err("Expected a CDP event method".into());
    }
    ACCESS.with_borrow(|state| {
        let scope = state.scope.as_ref().ok_or(LOST_SCOPE)?;
        let mut events = Vec::new();
        let mut next = after;
        let mut bytes = 64;
        for (size, event) in &scope.events {
            let sequence = event["sequence"].as_u64().unwrap_or_default();
            if sequence <= next {
                continue;
            }
            if filter.is_none_or(|method| event["method"] == method) {
                if events.len() as u64 == limit || bytes + size + 1 > MAX_RESULT {
                    break;
                }
                bytes += size + 1;
                events.push(event);
            }
            next = sequence;
        }
        Ok(json!({"events":events,"nextSequence":next}))
    })
}
