//! Adapts the standard Browser wire methods to owned documents and controls.

use super::coordinates::Click;
use super::{
    Document, EXPIRED, Json, RemoteObject, Reply, SELECT_CONTROL, Target, document, input, json,
    main_document, upload, view, view_for_ref, with_open_selector,
};
use crate::browser::{get_tree, named_control};
use std::rc::Rc;

const NAMED_CONTROL: &str = "function(name) {
    const matches = new Set();
    if (this instanceof Element && this.isConnected) matches.add(this);
    for (const element of document.querySelectorAll('[id],[aria-label],[placeholder],label')) {
        if (element.id === name || element.getAttribute('aria-label')?.trim() === name || element.getAttribute('placeholder')?.trim() === name) matches.add(element);
        if (element.control && element.innerText.trim().replace(/\\s+/g, ' ') === name) matches.add(element.control);
    }
    if (matches.size > 1) return 'Browser control name was ambiguous';
    return matches.values().next().value || 'Browser control was unavailable';
}";

const LINK_TARGET: &str = "function(url) {
    if (document.URL !== url || !this.matches('a[href]') || !this.isConnected || this.ownerDocument !== document ||
        this.hasAttribute('download') || this.closest('[inert],[aria-disabled=true]') || !this.getClientRects().length ||
        getComputedStyle(this).visibility !== 'visible') return null;
    return this.href;
}";

pub(in crate::browser) fn link_target(
    tab: i32,
    target: &Json,
    done: Box<dyn FnOnce(Result<String, String>)>,
) {
    resolve_control(
        tab,
        target,
        Box::new(move |result| {
            let Control {
                page,
                object,
                revision,
            } = match result {
                Ok(control) => control,
                Err(error) => return done(Err(error)),
            };
            let context = page.clone();
            page.call(json!({"functionDeclaration":LINK_TARGET,"objectId":object.id(),
            "arguments":[{"value":page.url.as_deref().unwrap_or_else(|| page.owner.url())}],"returnByValue":true}), Box::new(move |result| {
            drop(object);
            if !context.current() || document(tab) != Some(revision) {
                return done(Err(EXPIRED.into()));
            }
            done(result.and_then(|result| result["result"]["value"].as_str().map(str::to_owned)
                .ok_or_else(|| "Choose an observed link with a navigation address.".into())));
        }));
        }),
    );
}

const SCROLL_CONTROL: &str = "function(horizontal, direction, pixels, pages, url) {
    if (url !== null && document.URL !== url) return null;
    const root = document.scrollingElement;
    const viewport = this === globalThis || this === document || this === root;
    const target = viewport ? root : this;
    if (!target?.isConnected || target.ownerDocument !== document) return null;
    const offset = horizontal ? 'scrollLeft' : 'scrollTop';
    for (let element = target; element; element = element.assignedSlot ?? element.parentElement ?? element.getRootNode().host) {
        if (!viewport) {
            if (element === root) break;
            const style = getComputedStyle(element);
            const overflow = horizontal ? style.overflowX : style.overflowY;
            if (overflow !== 'auto' && overflow !== 'scroll') continue;
        }
        const height = viewport ? innerHeight : element.clientHeight;
        const distance = direction * (pixels ?? (pages === null ? Math.max(80, height * 0.85) : pages * height));
        const before = element[offset];
        element.scrollBy({left:horizontal ? distance : 0, top:horizontal ? 0 : distance, behavior:'instant'});
        const delta = element[offset] - before;
        if (delta !== 0 || viewport) return delta;
    }
    return 0;
}";

pub(in crate::browser) fn pointer(tab: i32, args: &Json, hover: bool, done: Reply) {
    let click = match Click::for_pointer(hover, args) {
        Ok(click) => click,
        Err(error) => return done(Err(error)),
    };
    let done = pointer_result(hover, done);
    resolve_control(
        tab,
        args,
        Box::new(move |result| match result {
            Ok(control) => {
                let Control {
                    page,
                    object,
                    revision,
                } = control;
                let channel = page.channel.clone();
                channel.send(
                    "DOM.describeNode",
                    json!({"objectId":object.id()}),
                    Box::new(move |reply| {
                        match reply
                            .ok()
                            .and_then(|reply| reply["node"]["backendNodeId"].as_i64())
                        {
                            Some(id) => {
                                input::pointer_object(page, object, id, click, Some(revision), done)
                            }
                            None => done(Err(EXPIRED.into())),
                        }
                    }),
                );
            }
            Err(error) => done(Err(error)),
        }),
    );
}

pub(in crate::browser) fn scoped_pointer(
    tab: i32,
    node: i64,
    hover: bool,
    args: &Json,
    done: Reply,
) {
    let click = match Click::for_pointer(hover, args) {
        Ok(click) => click,
        Err(error) => return done(Err(error)),
    };
    let done = pointer_result(hover, done);
    match upload::page(tab) {
        Ok(page) => with_document(tab, page, done, move |frame, _, done| {
            input::pointer(frame, node, click, done);
        }),
        Err(error) => done(Err(error)),
    }
}

fn pointer_result(hover: bool, done: Reply) -> Reply {
    let message = if hover {
        "Hovered browser control."
    } else {
        "Clicked browser control."
    };
    action_result(message, done)
}

pub(super) struct Control {
    pub(super) page: Rc<Document>,
    pub(super) object: RemoteObject,
    pub(super) revision: u64,
}

pub(super) type ControlReply = Box<dyn FnOnce(Result<Control, String>)>;

pub(super) fn resolve_control(tab: i32, args: &Json, done: ControlReply) {
    let (target, page) = match Target::parse(tab, args).and_then(|target| {
        let index = if let Target::Observed(id) = target {
            Some(id)
        } else {
            None
        };
        Ok((target, target_page(tab, index)?))
    }) {
        Ok(prepared) => prepared,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let Some(revision) = document(tab) else {
        done(Err(EXPIRED.into()));
        return;
    };
    if let Target::Framed { view, node } = target {
        match view_for_ref(tab, view, node) {
            Ok(view) => {
                let selected = view.clone();
                view.confirm(Box::new(move |result| match result {
                    Ok(_) => resolve_observed(selected, node, revision, done),
                    Err(error) => done(Err(error)),
                }));
            }
            Err(error) => done(Err(error)),
        }
        return;
    }
    main_document(
        tab,
        page,
        Box::new(move |result| {
            let main = match result {
                Ok(main) if document(tab) == Some(revision) => main,
                Ok(_) => {
                    done(Err(EXPIRED.into()));
                    return;
                }
                Err(error) => {
                    done(Err(error));
                    return;
                }
            };
            match target {
                Target::Observed(node) => resolve_observed(main, node, revision, done),
                Target::Name(name) => resolve_name(main, name, revision, done),
                Target::Css { frames, selector } => {
                    main.walk(frames.into_iter(), revision, Box::new(move |result| match result {
                Ok(frame) => {
                    let call = json!({"functionDeclaration":with_open_selector(SELECT_CONTROL),"arguments":[{"value":selector},{"value":frame.url}]});
                    resolve_match(frame, call, revision, done);
                }
                Err(error) => done(Err(error)),
            }));
                }
                Target::Framed { .. } => unreachable!("issued iframe refs use their own document"),
            }
        }),
    );
}

pub(super) fn resolve_observed(page: Rc<Document>, node: i64, revision: u64, done: ControlReply) {
    let selected = page.clone();
    page.resolve_node(
        node,
        Box::new(move |result| match result {
            Ok(object) if document(selected.channel.tab) == Some(revision) => done(Ok(Control {
                page: selected,
                object,
                revision,
            })),
            Ok(_) => done(Err(EXPIRED.into())),
            Err(error) => done(Err(error)),
        }),
    );
}

fn resolve_name(frame: Rc<Document>, name: String, revision: u64, done: ControlReply) {
    get_tree(
        frame.channel.tab,
        Box::new(move |tree| {
            let node = match tree.and_then(|tree| named_control(&tree, &name)) {
                Ok(node) => node,
                Err(error) => {
                    done(Err(error));
                    return;
                }
            };
            let selected = frame.clone();
            let ready = move |result: Result<Option<RemoteObject>, String>| {
                let hint = match result {
                    Ok(hint) => hint,
                    Err(error) => {
                        done(Err(error));
                        return;
                    }
                };
                let mut call =
                    json!({"functionDeclaration":NAMED_CONTROL,"arguments":[{"value":name}]});
                if let Some(hint) = &hint {
                    call["objectId"] = json!(hint.id());
                }
                resolve_match(
                    selected,
                    call,
                    revision,
                    Box::new(move |result| {
                        drop(hint);
                        done(result);
                    }),
                );
            };
            if let Some(node) = node {
                frame.resolve_node(node, Box::new(move |result| ready(result.map(Some))));
            } else {
                ready(Ok(None));
            }
        }),
    );
}

fn resolve_match(frame: Rc<Document>, call: Json, revision: u64, done: ControlReply) {
    if document(frame.channel.tab) != Some(revision) {
        done(Err(EXPIRED.into()));
        return;
    }
    let selected = frame.clone();
    frame.call(
        call,
        Box::new(move |reply| {
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) => {
                    done(Err(error));
                    return;
                }
            };
            let Some(object) = RemoteObject::from_reply(selected.channel.clone(), &reply) else {
                done(Err(reply["result"]["value"]
                    .as_str()
                    .unwrap_or("Expected one live control matching the CSS selector")
                    .into()));
                return;
            };
            if document(selected.channel.tab) == Some(revision) {
                done(Ok(Control {
                    page: selected,
                    object,
                    revision,
                }));
            } else {
                done(Err(EXPIRED.into()));
            }
        }),
    );
}

pub(in crate::browser) fn scroll(tab: i32, args: &Json, horizontal: bool, done: Reply) {
    let prepared = (|| {
        let positive = args[if horizontal { "right" } else { "down" }]
            .as_bool()
            .ok_or("Expected a Browser scroll direction")?;
        let pixels = positive_distance(&args["pixels"])?;
        if horizontal && pixels.is_none() {
            return Err("Expected a horizontal distance in pixels".into());
        }
        let pages = if pixels.is_none() {
            positive_distance(&args["numPages"])?.unwrap_or(1.0)
        } else {
            1.0
        };
        let direction = if positive { 1 } else { -1 };
        Ok(json!([{"value":horizontal},{"value":direction},{"value":pixels},{"value":pages}]))
    })();
    let arguments = match prepared {
        Ok(arguments) => arguments,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    if !args["target"].is_null() {
        return resolve_control(
            tab,
            args,
            Box::new(move |result| match result {
                Ok(control) if document(tab) == Some(control.revision) => scroll_target(
                    control.page,
                    Some(control.object),
                    horizontal,
                    arguments,
                    done,
                ),
                Ok(_) => done(Err(EXPIRED.into())),
                Err(error) => done(Err(error)),
            }),
        );
    }
    let (index, page) = match scroll_index(&args["index"])
        .and_then(|index| Ok((index, target_page(tab, index)?)))
    {
        Ok(prepared) => prepared,
        Err(error) => return done(Err(error)),
    };
    with_document(tab, page, done, move |frame, _, done| {
        scroll_document(frame, index, horizontal, arguments, done);
    });
}

pub(in crate::browser) fn scoped_scroll(tab: i32, args: &Json, done: Reply) {
    let prepared = (|| {
        let (horizontal, direction) = match args["value"].as_str() {
            Some("up") => (false, -1),
            Some("down") => (false, 1),
            Some("left") => (true, -1),
            Some("right") => (true, 1),
            _ => return Err("Scroll direction must be up, down, left or right".into()),
        };
        let pixels = positive_distance(&args["pixels"])?;
        if horizontal && pixels.is_none() {
            return Err("Expected a horizontal distance in pixels".into());
        }
        let index = scroll_index(&args["node"])?;
        let arguments =
            json!([{"value":horizontal},{"value":direction},{"value":pixels},{"value":null}]);
        Ok((index, horizontal, arguments))
    })();
    let (index, horizontal, arguments) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    if args["frame"].is_null() {
        match upload::page(tab) {
            Ok(page) => with_document(tab, page, done, move |frame, _, done| {
                scroll_document(frame, index, horizontal, arguments, done);
            }),
            Err(error) => done(Err(error)),
        }
    } else {
        match args["frame"]
            .as_u64()
            .ok_or_else(|| EXPIRED.to_owned())
            .and_then(|id| view(tab, id))
        {
            Ok(frame) => scroll_document(frame, index, horizontal, arguments, done),
            Err(error) => done(Err(error)),
        }
    }
}

fn scroll_document(
    frame: Rc<Document>,
    index: Option<i64>,
    horizontal: bool,
    arguments: Json,
    done: Reply,
) {
    if let Some(index) = index {
        let tab = frame.channel.tab;
        let revision = document(tab);
        let selected = frame.clone();
        frame.resolve_node(
            index,
            Box::new(move |result| match result {
                Ok(object) if revision.is_some() && document(tab) == revision => {
                    scroll_target(selected, Some(object), horizontal, arguments, done);
                }
                Ok(_) => done(Err(EXPIRED.into())),
                Err(error) => done(Err(error)),
            }),
        );
    } else {
        scroll_target(frame, None, horizontal, arguments, done);
    }
}

fn scroll_target(
    frame: Rc<Document>,
    object: Option<RemoteObject>,
    horizontal: bool,
    mut arguments: Json,
    done: Reply,
) {
    arguments
        .as_array_mut()
        .expect("scroll arguments are an array")
        .push(json!({"value":frame.url()}));
    let mut call =
        json!({"functionDeclaration":SCROLL_CONTROL,"arguments":arguments,"returnByValue":true});
    if let Some(target) = &object {
        call["objectId"] = json!(target.id());
    }
    frame.call(
        call,
        Box::new(move |result| {
            drop(object);
            done(result.and_then(|reply| {
                if reply["dialogOpen"] == true {
                    return Ok(reply);
                }
                let delta = reply["result"]["value"]
                    .as_f64()
                    .ok_or("The Browser could not scroll this target")?;
                let message = if delta == 0.0 {
                    "The Browser did not scroll further in that direction.".to_owned()
                } else {
                    let direction = match (horizontal, delta.is_sign_positive()) {
                        (true, true) => "right",
                        (true, false) => "left",
                        (false, true) => "down",
                        (false, false) => "up",
                    };
                    format!("Scrolled {direction} by {} CSS pixels.", delta.abs())
                };
                Ok(json!({"success":true,"message":message}))
            }));
        }),
    );
}

fn with_document(
    tab: i32,
    page: upload::Page,
    done: Reply,
    action: impl FnOnce(Rc<Document>, Option<u64>, Reply) + 'static,
) {
    let revision = document(tab);
    main_document(
        tab,
        page,
        Box::new(move |result| match result {
            Ok(frame) if revision.is_some() && document(tab) == revision => {
                action(frame, revision, done)
            }
            Ok(_) => done(Err(EXPIRED.into())),
            Err(error) => done(Err(error)),
        }),
    );
}

fn target_page(tab: i32, index: Option<i64>) -> Result<upload::Page, String> {
    if let Some(id) = index {
        upload::observed_controls(tab, &[id])
    } else {
        upload::page(tab)
    }
}

fn action_result(message: &'static str, done: Reply) -> Reply {
    Box::new(move |result| {
        done(result.map(|reply| {
            if reply["dialogOpen"] == true {
                reply
            } else {
                json!({"success":true,"message":message})
            }
        }))
    })
}

fn positive_distance(value: &Json) -> Result<Option<f64>, String> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(Some)
        .ok_or_else(|| "The Browser scroll distance must be positive".into())
}

fn scroll_index(value: &Json) -> Result<Option<i64>, String> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_i64()
        .filter(|index| *index > 0)
        .map(Some)
        .ok_or_else(|| "Expected an observed scroll target".into())
}
