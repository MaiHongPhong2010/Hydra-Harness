//! Tab management for standard Browser tools on the current agent connection.

use super::{
    Json, Reply, STATE, browser_for, cancel_stale_user_interactions, clear_agent_tab_state,
    close_tab, devtools, diagnostics, document_tools, file_picker, fit, http_url, json, navigate,
    navigation, new_tab, publish_tabs, restore_viewport, tab_argument, tab_url,
};

pub(super) fn run(method: &str, args: &Json, done: Reply) {
    if STATE.with_borrow(|state| state.agent_pinned) {
        done(Err("A Browser task stays on its assigned tab".into()));
        return;
    }
    match method {
        "open_new_tab" => open(args, done),
        "switch_to_tab" | "close_tab" => {
            let Some(id) = tab_argument(args)
                .filter(|id| STATE.with_borrow(|state| state.tabs.contains_key(id)))
            else {
                done(Ok(action(
                    false,
                    "The requested Browser tab is unavailable",
                )));
                return;
            };
            if method == "close_tab" {
                close(id, done);
            } else {
                assign(
                    id,
                    assigned(),
                    Box::new(move |result| {
                        done(result.map(|_| action(true, format!("Switched to tab [{id}]."))));
                    }),
                );
            }
        }
        _ => unreachable!("agent tab commands are dispatched by name"),
    }
}

fn assigned() -> Option<i32> {
    STATE.with_borrow(|state| state.agent_tab)
}

fn action(success: bool, message: impl Into<String>) -> Json {
    json!({"success":success,"message":message.into()})
}

fn assign(tab: i32, expected: Option<i32>, done: Reply) {
    if !STATE.with_borrow(|state| {
        !state.closing
            && !state.agent_pinned
            && state.agent_tab == expected
            && state.tabs.contains_key(&tab)
            && !state.agent_tab_closes.contains_key(&tab)
    }) {
        done(Err("The Browser tab assignment changed".into()));
        return;
    }
    if document_tools::is_source(tab) || file_picker::is_open(tab) {
        done(Err(
            "The Browser tab is unavailable for agent control".into()
        ));
        return;
    }
    let blocked = STATE
        .with_borrow(|state| state.tabs.get(&tab).and_then(|tab| http_url(&tab_url(tab))))
        .is_some_and(|url| navigation::browse_blocked(&url.origin().ascii_serialization()));
    if blocked {
        done(Err("The user blocked agent access to this site".into()));
        return;
    }
    if expected == Some(tab) {
        done(Ok(Json::Null));
        return;
    }
    if devtools::tracked(tab) {
        devtools::close_for_agent(
            tab,
            Box::new(move |result| match result {
                Ok(()) => assign(tab, expected, done),
                Err(error) => done(Err(error)),
            }),
        );
        return;
    }
    let parent = STATE.with_borrow_mut(|state| {
        let visible = state.visible_tab;
        if expected.is_none() || state.visible_tab == expected {
            state.select(Some(tab));
        }
        state.agent_tab = Some(tab);
        if visible == Some(tab) {
            state.view_revision += 1;
        }
        state.parent
    });
    cancel_stale_user_interactions();
    fit(parent);
    publish_tabs();
    let ready: Reply = Box::new(move |result| match result {
        Ok(_) => diagnostics::start(tab, done),
        Err(error) => done(Err(error)),
    });
    if let Some(previous) = expected {
        clear_agent_tab_state(previous, true);
        restore_viewport(previous, ready);
    } else {
        ready(Ok(Json::Null));
    }
}

fn open(args: &Json, done: Reply) {
    let url = if args["url"].is_null() {
        None
    } else if let Some(url) = args["url"].as_str().and_then(http_url) {
        if navigation::browse_blocked(&url.origin().ascii_serialization()) {
            done(Err("Navigation was blocked by Browser permissions".into()));
            return;
        }
        Some(url)
    } else {
        done(Err("Expected an HTTP(S) page".into()));
        return;
    };
    let previous = assigned();
    let tab = match new_tab(false) {
        Ok(tab) => tab,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let approved = args["navigationApproved"] == true;
    assign(
        tab,
        previous,
        Box::new(move |result| {
            if let Err(error) = result {
                open_failed(tab, previous, error, done);
            } else if let Some(url) = url {
                let Some(browser) = browser_for(tab) else {
                    done(Err("The new Browser tab is unavailable".into()));
                    return;
                };
                navigate(
                    &browser,
                    Some(url.as_str()),
                    navigation::Actor::Agent(approved),
                    Box::new(move |navigation| match navigation {
                        Ok(value) if value["success"] == true => {
                            done(Ok(action(true, format!("Opened tab [{tab}]."))));
                        }
                        Ok(_) => {
                            open_failed(tab, previous, "Page navigation was cancelled".into(), done)
                        }
                        Err(error) => open_failed(tab, previous, error, done),
                    }),
                );
            } else {
                done(Ok(action(true, format!("Opened tab [{tab}]."))));
            }
        }),
    );
}

fn open_failed(tab: i32, previous: Option<i32>, error: String, done: Reply) {
    if assigned() != Some(tab) {
        // Takeover leaves the released tab available to the user.
        done(Err(error));
        return;
    }
    if let Some(previous) = previous.filter(|id| browser_for(*id).is_some()) {
        assign(
            previous,
            Some(tab),
            Box::new(move |_| match assigned() {
                Some(current) if current == previous || current == tab => {
                    close(tab, Box::new(move |_| done(Err(error))));
                }
                _ => done(Err(error)),
            }),
        );
    } else {
        close(tab, Box::new(move |_| done(Err(error))));
    }
}

fn close(tab: i32, done: Reply) {
    if STATE.with_borrow(|state| state.tabs.len() <= state.agent_tab_closes.len() + 1) {
        done(Ok(action(
            false,
            "The last Browser tab cannot be closed by the agent.",
        )));
        return;
    }
    if STATE.with_borrow(|state| state.agent_tab_closes.contains_key(&tab)) {
        done(Ok(action(false, "The Browser tab is already closing.")));
        return;
    }
    let owned = STATE.with_borrow_mut(|state| {
        let owned = state.agent_tab == Some(tab);
        if owned {
            state.agent_tab = None;
        }
        state.agent_tab_closes.insert(tab, done);
        owned
    });
    if let Err(error) = close_tab(Some(tab)) {
        let reply = STATE.with_borrow_mut(|state| {
            if owned {
                state.agent_tab = Some(tab);
            }
            state.agent_tab_closes.remove(&tab)
        });
        if let Some(reply) = reply {
            reply(Err(error));
        }
    }
}
