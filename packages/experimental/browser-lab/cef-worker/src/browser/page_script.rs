//! Executes opt-in JavaScript inside an owned top-level Browser document.

use super::{Json, Reply, STATE, cdp, document, json, navigation, tab_argument, upload};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

const WORLD: &str = "Hydra browser JavaScript";
const MAX_SCRIPT_BYTES: usize = 16_384;
const CHANGED: &str = "The assigned Browser document changed during JavaScript execution";
const DISABLED: &str = "Experimental browser JavaScript is disabled by the host";
const CONTROLLER: &str = "(() => { const controller = new AbortController(); return {
    signal: controller.signal, abort: () => controller.abort()
} })()";
const RUN: &str = include_str!("page_script.js");

struct Execution {
    call: u64,
    tab: i32,
    page: upload::Page,
    controller: Option<String>,
    done: Reply,
}

struct Armed {
    call: u64,
    tab: Option<i32>,
    document: Option<u64>,
    pins: Pins,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Pins {
    document: Option<u64>,
    origin: Option<String>,
}

fn pins(args: &Json, required: bool) -> Result<Pins, String> {
    let fields = args
        .as_object()
        .ok_or("Browser JavaScript arguments must be an object")?;
    let document = fields.get("document");
    let origin = fields.get("expectedOrigin");
    if document.is_none() && origin.is_none() && !required {
        return Ok(Pins {
            document: None,
            origin: None,
        });
    }
    let document = document
        .and_then(Json::as_u64)
        .filter(|value| *value > 0)
        .ok_or("Browser JavaScript requires the approved positive document ID")?;
    let origin = origin
        .and_then(Json::as_str)
        .filter(|value| value.len() <= 2_048)
        .filter(|value| {
            url::Url::parse(value).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.origin().ascii_serialization() == *value
            })
        })
        .ok_or("Browser JavaScript requires the approved HTTP(S) origin")?;
    Ok(Pins {
        document: Some(document),
        origin: Some(origin.to_owned()),
    })
}

fn matches_document(pins: &Pins, current: Option<u64>) -> bool {
    pins.document.is_none() || pins.document == current
}

fn matches_origin(pins: &Pins, current: &str) -> bool {
    pins.origin
        .as_deref()
        .is_none_or(|origin| origin == current)
}

thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static NEXT: Cell<u64> = const { Cell::new(0) };
    static ARMED: RefCell<BTreeMap<u64, Armed>> = const { RefCell::new(BTreeMap::new()) };
    static EXECUTIONS: RefCell<BTreeMap<u64, Execution>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn handles(method: &str) -> bool {
    matches!(method, "execute_javascript" | "execute_javascript_page")
}

pub(super) fn enabled() -> bool {
    ENABLED.get() && STATE.with_borrow(|state| !state.agent_pinned)
}

pub(super) fn configure(value: bool) {
    ENABLED.set(value);
    if !value {
        cancel(None, DISABLED);
    }
}

pub(super) fn arm(args: &Json, call: &Json) -> Result<u64, String> {
    let call = call
        .as_u64()
        .ok_or("Browser JavaScript requires a numeric request ID")?;
    let pins = pins(args, crate::protected_host::port().is_some())?;
    let requested = if args["tabId"].is_null() {
        None
    } else {
        Some(tab_argument(args).ok_or("Browser JavaScript requires a valid Browser tab")?)
    };
    let tab =
        requested.or_else(|| STATE.with_borrow(|state| state.agent_tab.or(state.visible_tab)));
    let document = tab.and_then(document);
    if !matches_document(&pins, document) {
        return Err(CHANGED.into());
    }
    let id = NEXT.get() + 1;
    NEXT.set(id);
    ARMED.with_borrow_mut(|armed| {
        armed.insert(
            id,
            Armed {
                call,
                tab,
                document,
                pins,
            },
        )
    });
    Ok(id)
}

pub(super) fn disarm(id: u64) {
    ARMED.with_borrow_mut(|armed| armed.remove(&id));
}

pub(super) fn run(tab: i32, method: &str, args: &Json, done: Reply) {
    let Some(source) = args["script"]
        .as_str()
        .filter(|source| !source.trim().is_empty() && source.len() <= MAX_SCRIPT_BYTES)
    else {
        done(Err(format!(
            "Browser JavaScript requires a non-empty script of at most {MAX_SCRIPT_BYTES} bytes"
        )));
        return;
    };
    let pins = match pins(args, crate::protected_host::port().is_some()) {
        Ok(pins) => pins,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let Some((id, armed)) = args["scriptId"].as_u64().and_then(|id| {
        ARMED
            .with_borrow_mut(|armed| armed.remove(&id))
            .map(|armed| (id, armed))
    }) else {
        done(Err("Browser JavaScript execution was cancelled".into()));
        return;
    };
    if armed.pins != pins || !matches_document(&pins, document(tab)) {
        done(Err(CHANGED.into()));
        return;
    }
    if armed
        .tab
        .is_some_and(|target| target != tab || armed.document != document(tab))
    {
        done(Err(CHANGED.into()));
        return;
    }
    let Ok(page) = upload::page(tab) else {
        done(Err(
            "Browser JavaScript requires an assigned, loaded HTTP(S) page".into(),
        ));
        return;
    };
    if !matches_origin(&pins, page.origin()) {
        done(Err(CHANGED.into()));
        return;
    }
    if !enabled() || navigation::browse_blocked(page.origin()) {
        done(Err(
            "Browser JavaScript is unavailable under the current Browser permissions".into(),
        ));
        return;
    }
    EXECUTIONS.with_borrow_mut(|executions| {
        executions.insert(
            id,
            Execution {
                call: armed.call,
                tab,
                page,
                controller: None,
                done,
            },
        );
    });
    let body = RUN.replacen("/* HYDRA_SCRIPT */", source, 1);
    if method == "execute_javascript_page" {
        make_controller(id, None, body);
    } else {
        upload::in_main_isolated_world(
            tab,
            WORLD,
            Box::new(move |result| match result {
                Ok(context) => make_controller(id, Some(context), body),
                Err(error) => finish(id, Err(error)),
            }),
        );
    }
}

fn make_controller(id: u64, context: Option<i64>, body: String) {
    let Some(tab) = live_tab(id) else {
        finish(id, Err(CHANGED.into()));
        return;
    };
    let mut args = json!({"expression":CONTROLLER});
    if let Some(context) = context {
        args["contextId"] = json!(context);
    }
    cdp(
        tab,
        "Runtime.evaluate",
        args,
        Box::new(move |result| {
            let Some(controller) = result
                .ok()
                .and_then(|reply| reply["result"]["objectId"].as_str().map(str::to_owned))
            else {
                finish(
                    id,
                    Err("The Browser could not prepare JavaScript execution".into()),
                );
                return;
            };
            if live_tab(id) != Some(tab) {
                release(tab, &controller, false);
                finish(id, Err(CHANGED.into()));
                return;
            }
            let url = EXECUTIONS.with_borrow_mut(|executions| {
                let execution = executions.get_mut(&id).expect("live Browser script");
                execution.controller = Some(controller.clone());
                execution.page.url().to_owned()
            });
            cdp(
                tab,
                "Runtime.callFunctionOn",
                json!({"objectId":controller,"functionDeclaration":body,
            "arguments":[{"value":url}],"returnByValue":true,"awaitPromise":true}),
                Box::new(move |value| finish(id, value)),
            );
        }),
    );
}

fn live_tab(id: u64) -> Option<i32> {
    EXECUTIONS.with_borrow(|executions| {
        let execution = executions.get(&id)?;
        (enabled()
            && upload::page(execution.tab).is_ok_and(|page| {
                page.same_document(&execution.page) && !navigation::browse_blocked(page.origin())
            }))
        .then_some(execution.tab)
    })
}

fn finish(id: u64, result: Result<Json, String>) {
    let live = live_tab(id).is_some();
    let Some(execution) = EXECUTIONS.with_borrow_mut(|executions| executions.remove(&id)) else {
        return;
    };
    let dialog = result
        .as_ref()
        .is_ok_and(|reply| reply["dialogOpen"] == true);
    if let Some(controller) = execution.controller {
        release(execution.tab, &controller, dialog || !live);
    }
    (execution.done)(result.and_then(|reply| {
        if dialog {
            return Ok(reply);
        }
        if !live {
            return Err(CHANGED.into());
        }
        if let Some(exception) = reply.get("exceptionDetails") {
            let detail = exception["exception"]["description"]
                .as_str()
                .or_else(|| exception["text"].as_str())
                .unwrap_or("Browser JavaScript failed");
            let message: String = detail.chars().take(2_048).collect();
            return Ok(json!({"success":false,"message":message}));
        }
        let value = &reply["result"]["value"];
        let outcome = value["success"].as_bool().zip(value["message"].as_str());
        match outcome {
            Some((success, message)) if message.len() <= 65_536 => {
                Ok(json!({"success":success,"message":message}))
            }
            _ => Err("CEF returned an invalid JavaScript result".into()),
        }
    }));
}

fn release(tab: i32, object: &str, abort: bool) {
    if abort {
        cdp(
            tab,
            "Runtime.callFunctionOn",
            json!({"objectId":object,"functionDeclaration":"function() { this.abort(); }"}),
            Box::new(|_| {}),
        );
    }
    cdp(
        tab,
        "Runtime.releaseObject",
        json!({"objectId":object}),
        Box::new(|_| {}),
    );
}

pub(super) fn cancel(tab: Option<i32>, reason: &str) {
    ARMED.with_borrow_mut(|armed| {
        armed.retain(|_, execution| tab.is_some() && execution.tab != tab)
    });
    cancel_matching(
        |execution| tab.is_none_or(|tab| execution.tab == tab),
        reason,
    );
}

pub(super) fn changed_url(tab: i32, url: &str) {
    cancel_matching(
        |execution| execution.tab == tab && execution.page.url() != url,
        CHANGED,
    );
}

pub(super) fn cancel_blocked() {
    cancel_matching(
        |execution| navigation::browse_blocked(execution.page.origin()),
        "Browser permissions blocked JavaScript execution",
    );
}

pub(super) fn cancel_call(call: u64) {
    ARMED.with_borrow_mut(|armed| armed.retain(|_, execution| execution.call != call));
    cancel_matching(
        |execution| execution.call == call,
        "Browser JavaScript execution was cancelled",
    );
}

fn cancel_matching(matches: impl Fn(&Execution) -> bool, reason: &str) {
    let removed = EXECUTIONS.with_borrow_mut(|executions| {
        let ids = executions
            .iter()
            .filter_map(|(id, execution)| matches(execution).then_some(*id))
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| executions.remove(&id))
            .collect::<Vec<_>>()
    });
    for execution in removed {
        if let Some(controller) = execution.controller {
            release(execution.tab, &controller, true);
        }
        (execution.done)(Err(reason.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn native_scripts_require_the_approved_document_and_canonical_origin() {
        let empty = json!({});
        assert_eq!(
            pins(&empty, false).unwrap(),
            Pins {
                document: None,
                origin: None
            }
        );
        assert!(pins(&empty, true).is_err());
        for args in [
            Json::Null,
            json!([]),
            json!({"document":1}),
            json!({"expectedOrigin":"https://example.test"}),
            json!({"document":null,"expectedOrigin":null}),
            json!({"document":0,"expectedOrigin":"https://example.test"}),
            json!({"document":"1","expectedOrigin":"https://example.test"}),
            json!({"document":1,"expectedOrigin":"https://example.test/"}),
            json!({"document":1,"expectedOrigin":"https://user@example.test"}),
            json!({"document":1,"expectedOrigin":"https://example.test/path"}),
            json!({"document":1,"expectedOrigin":"https://example.test?query"}),
            json!({"document":1,"expectedOrigin":"file:///page"}),
        ] {
            assert!(pins(&args, false).is_err(), "{args}");
            assert!(pins(&args, true).is_err(), "{args}");
        }
        let approved = pins(
            &json!({"document":7,"expectedOrigin":"https://example.test"}),
            true,
        )
        .unwrap();
        assert!(matches_document(&approved, Some(7)));
        assert!(!matches_document(&approved, Some(8)));
        assert!(!matches_document(&approved, None));
        assert!(matches_origin(&approved, "https://example.test"));
        assert!(!matches_origin(&approved, "https://other.test"));
        assert!(!matches_origin(&approved, "http://example.test"));
        assert!(!matches_origin(&approved, "https://example.test:8443"));
    }

    #[test]
    fn a_missing_or_replaced_document_never_arms_the_approved_script() {
        let before = ARMED.with_borrow(|armed| armed.len());
        assert!(
            arm(
                &json!({"document":77,"expectedOrigin":"https://example.test","script":"return 1"}),
                &json!(12)
            )
            .is_err()
        );
        assert!(arm(&json!({"document":null,"expectedOrigin":"https://example.test","script":"return 1"}), &json!(13)).is_err());
        assert_eq!(ARMED.with_borrow(|armed| armed.len()), before);
    }

    #[test]
    fn deferred_execution_rejects_a_changed_pin_before_any_javascript_dispatch() {
        let id = u64::MAX;
        let approved = Pins {
            document: Some(7),
            origin: Some("https://example.test".into()),
        };
        ARMED.with_borrow_mut(|armed| {
            armed.insert(
                id,
                Armed {
                    call: 7,
                    tab: Some(1),
                    document: Some(7),
                    pins: approved,
                },
            )
        });
        let result = Rc::new(RefCell::new(None));
        let capture = result.clone();
        run(
            1,
            "execute_javascript",
            &json!({"scriptId":id,"script":"return 1","document":8,"expectedOrigin":"https://example.test"}),
            Box::new(move |outcome| {
                *capture.borrow_mut() = Some(outcome);
            }),
        );
        assert!(
            result
                .borrow()
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap_err()
                .contains("document changed")
        );
        assert!(!ARMED.with_borrow(|armed| armed.contains_key(&id)));
        assert!(EXECUTIONS.with_borrow(|executions| executions.is_empty()));
    }
}
