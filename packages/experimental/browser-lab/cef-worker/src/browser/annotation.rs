//! Collects a user selection and captures it only after the host applies its screenshot policy.

use super::{Json, Reply, cdp, http_url, json, screenshot, send, upload, user_page::UserPage};
use std::cell::{Cell, RefCell};

pub(super) const QUICK: i32 = 27_300;
pub(super) const PICK: i32 = 27_301;

struct Pending {
    ticket: u64,
    page: UserPage,
    context: Option<i64>,
    selection: Option<Json>,
}

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(0) };
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

fn publish(phase: &str, ticket: u64, page: &UserPage) {
    send(
        json!({"type":"event","event":"hydra-desktop:cef-annotation",
        "value":{"phase":phase,"ticket":ticket,"tabId":page.tab,"windowKey":page.window,"origin":page.origin}}),
    );
}

pub(super) fn cancel(tab: Option<i32>, ticket: Option<u64>) {
    let pending = PENDING.with_borrow_mut(|pending| {
        if pending.as_ref().is_some_and(|entry| {
            tab.is_none_or(|id| id == entry.page.tab) && ticket.is_none_or(|id| id == entry.ticket)
        }) {
            pending.take()
        } else {
            None
        }
    });
    let Some(pending) = pending else {
        return;
    };
    publish("ended", pending.ticket, &pending.page);
    if pending.selection.is_none()
        && let Some(context) = pending.context
    {
        cdp(
            pending.page.tab,
            "Runtime.callFunctionOn",
            json!({
                "functionDeclaration":"function(ticket){ globalThis.hydraCancelAnnotation?.(ticket) }",
                "executionContextId":context, "arguments":[{"value":pending.ticket}],
            }),
            Box::new(|_| {}),
        );
    }
}

pub(super) fn cancel_if_stale() {
    let stale = PENDING.with_borrow(|pending| {
        pending
            .as_ref()
            .filter(|entry| !entry.page.current())
            .map(|entry| entry.ticket)
    });
    if let Some(ticket) = stale {
        cancel(None, Some(ticket));
    }
}

pub(super) fn start(page: UserPage, point: Option<(f64, f64)>) {
    cancel(None, None);
    let ticket = NEXT.get() + 1;
    NEXT.set(ticket);
    publish("started", ticket, &page);
    let tab = page.tab;
    PENDING.replace(Some(Pending {
        ticket,
        page,
        context: None,
        selection: None,
    }));
    upload::in_main_world(
        tab,
        Box::new(move |result| {
            let context = result.ok().filter(|context| {
                PENDING.with_borrow_mut(|pending| {
                    let Some(entry) = pending
                        .as_mut()
                        .filter(|entry| entry.ticket == ticket && entry.page.current())
                    else {
                        return false;
                    };
                    entry.context = Some(*context);
                    true
                })
            });
            let Some(context) = context else {
                cancel(None, Some(ticket));
                return;
            };
            cdp(
                tab,
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration":include_str!("annotation.js"), "executionContextId":context,
                    "arguments":[{"value":ticket},{"value":point}], "returnByValue":true,"awaitPromise":true,
                }),
                Box::new(move |result| {
                    let selection = result
                        .ok()
                        .and_then(|reply| reply["result"]["value"].as_object().cloned())
                        .map(Json::Object);
                    let page = PENDING.with_borrow_mut(|pending| {
                        let entry = pending
                            .as_mut()
                            .filter(|entry| entry.ticket == ticket && entry.page.current())?;
                        entry.selection = Some(selection?);
                        Some(entry.page.clone())
                    });
                    if let Some(page) = page {
                        publish("selected", ticket, &page);
                    } else {
                        cancel(None, Some(ticket));
                    }
                }),
            );
        }),
    );
}

pub(super) fn finish(args: &Json, done: Reply) {
    let ticket = args["ticket"].as_u64();
    let entry = PENDING.with_borrow_mut(|pending| {
        pending
            .as_ref()
            .filter(|entry| Some(entry.ticket) == ticket && entry.selection.is_some())?;
        pending.take()
    });
    let Some(Pending {
        page,
        selection: Some(mut value),
        ..
    }) = entry
    else {
        done(Ok(Json::Null));
        return;
    };
    if !page.current() {
        done(Ok(Json::Null));
        return;
    }
    let mut url = http_url(&page.url).expect("UserPage requires HTTP(S)");
    url.set_query(None);
    url.set_fragment(None);
    value["url"] = json!(url.as_str());
    if args["includeScreenshot"] != true {
        done(Ok(value));
        return;
    }
    screenshot::capture(
        page.tab,
        &json!({"clip":value["rect"]}),
        Box::new(move |result| {
            if page.current() {
                if let Ok(image) = result
                    && image["data"].is_string()
                {
                    value["screenshot"] = json!({"mediaType":"image/png","data":image["data"]});
                }
                done(Ok(value));
            } else {
                done(Ok(Json::Null));
            }
        }),
    );
}
