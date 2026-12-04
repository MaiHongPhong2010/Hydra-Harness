//! Selects text inside the assigned document or by a native viewport drag.

use super::{
    EXPIRED, FrameReply, Json, Reply,
    coordinates::{self, Gesture, Hit, LEFT, PointerCheck, before_pointer},
    document,
    input::{Point, continue_action},
    json, main_document, upload, view,
    standard::{self, Control},
};
use std::rc::Rc;

const SELECT_CONTROL: &str = "function(url) {
    if (!this.isConnected || this.ownerDocument !== document || (url !== null && document.URL !== url)) return null;
    const element = this instanceof Text ? this.parentElement : this;
    if (!(element instanceof HTMLElement)) return null;
    if (this instanceof HTMLInputElement || this instanceof HTMLTextAreaElement) {
        if (this.type === 'password' || this.selectionStart === null || this.disabled) return null;
        this.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'});
        this.focus({preventScroll:true});
        if (!this.isConnected || this.getRootNode().activeElement !== this || this.type === 'password') return null;
        this.setSelectionRange(0, this.value.length);
        return this.value.slice(0, 8000);
    }
    element.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'});
    const selection = window.getSelection();
    if (!this.isConnected || !selection) return null;
    const range = document.createRange();
    range.selectNodeContents(this);
    selection.removeAllRanges();
    selection.addRange(range);
    return selection.toString().slice(0, 8000);
}";

const CAN_START: &str = "function() {
    return this.isConnected && this.ownerDocument === document &&
        (!(this instanceof HTMLInputElement || this instanceof HTMLTextAreaElement) ||
        (this.type !== 'password' && this.selectionStart !== null && !this.disabled));
}";

const CLEAR_SELECTION: &str = "function() {
    if (!this.isConnected || this.ownerDocument !== document) return false;
    if ((this instanceof HTMLInputElement || this instanceof HTMLTextAreaElement) && this.getRootNode().activeElement === this) {
        if (this.type === 'password' || this.selectionEnd === null) return false;
        this.setSelectionRange(this.selectionEnd, this.selectionEnd);
    }
    window.getSelection()?.removeAllRanges();
    return true;
}";

const READ_SELECTION: &str = "function() {
    if (!this.isConnected || this.ownerDocument !== document) return null;
    if (this instanceof HTMLInputElement || this instanceof HTMLTextAreaElement) {
        if (this.type === 'password' || this.selectionStart === null || this.getRootNode().activeElement !== this) return null;
        const start = this.selectionStart, end = this.selectionEnd;
        const text = this.value.slice(start, end);
        const trailing = /^(\\S+)\\s+$/u.exec(text);
        if (trailing) {
            this.setSelectionRange(start, start + trailing[1].length, this.selectionDirection);
            return trailing[1].slice(0, 8000);
        }
        return text.slice(0, 8000);
    }
    return window.getSelection()?.toString().slice(0, 8000) || '';
}";

pub(in crate::browser) fn select_text(tab: i32, args: &Json, done: Reply) {
    if !args["duration"].is_null()
        && !args["duration"]
            .as_f64()
            .is_some_and(|time| time.is_finite() && time >= 0.0)
    {
        done(Err(
            "Selection duration must be a finite, non-negative number".into(),
        ));
        return;
    }
    let keys = [
        ("startX", "start_x"),
        ("startY", "start_y"),
        ("endX", "end_x"),
        ("endY", "end_y"),
    ];
    let coordinates = keys.map(|(camel, snake)| args.get(camel).or_else(|| args.get(snake)));
    if coordinates.iter().all(Option::is_none) {
        standard::resolve_control(
            tab,
            args,
            Box::new(move |target| match target {
                Ok(target) => select_control(target, done),
                Err(error) => done(Err(error)),
            }),
        );
        return;
    }
    if ["index", "name", "target"]
        .iter()
        .any(|key| !args[*key].is_null())
    {
        done(Err(
            "Provide a text selection target or viewport coordinates".into(),
        ));
        return;
    }
    let coordinates = coordinates.map(|value| {
        value
            .and_then(Json::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
    });
    let [Some(start_x), Some(start_y), Some(end_x), Some(end_y)] = coordinates else {
        done(Err(
            "Text selection requires four finite, non-negative viewport coordinates".into(),
        ));
        return;
    };
    select_range(tab, Point { x: start_x, y: start_y }, Point { x: end_x, y: end_y }, None, done);
}

pub(in crate::browser) fn select_range(tab: i32, start: Point, end: Point, check: Option<PointerCheck>, done: Reply) {
    if start.x == end.x && start.y == end.y {
        done(Err("Text selection requires two distinct points".into()));
        return;
    }
    coordinates::prepare(
        tab,
        Box::new(move |result| match result {
            Ok(gesture) => drag_selection(gesture, start, end, check, done),
            Err(error) => done(Err(error)),
        }),
    );
}

pub(in crate::browser) fn select_scoped(tab: i32, args: &Json, done: Reply) {
    let Some(revision) = document(tab) else {
        done(Err(EXPIRED.into()));
        return;
    };
    let Some(node) = args["node"].as_i64().filter(|node| *node > 0) else {
        done(Err("Observe a text or control reference before selecting".into()));
        return;
    };
    let resolve: FrameReply = Box::new(move |page| match page {
        Ok(page) => standard::resolve_observed(page, node, revision, Box::new(move |control| match control {
            Ok(control) => select_control(control, done),
            Err(error) => done(Err(error)),
        })),
        Err(error) => done(Err(error)),
    });
    if args["frame"].is_null() {
        match upload::page(tab) {
            Ok(page) => main_document(tab, page, resolve),
            Err(error) => resolve(Err(error)),
        }
    } else {
        match args["frame"].as_u64().ok_or_else(|| EXPIRED.to_owned()).and_then(|id| view(tab, id)) {
            Ok(page) => {
                let selected = page.clone();
                page.confirm(Box::new(move |checked| resolve(checked.map(|_| selected))));
            }
            Err(error) => resolve(Err(error)),
        }
    }
}

fn select_control(
    Control {
        page,
        object,
        revision,
    }: Control,
    done: Reply,
) {
    let tab = page.channel.tab;
    if document(tab) != Some(revision) {
        done(Err(EXPIRED.into()));
        return;
    }
    page.call(
        json!({"objectId":object.id(),"functionDeclaration":SELECT_CONTROL,"arguments":[{"value":page.url}],"returnByValue":true}),
        Box::new(move |result| {
            drop(object);
            if document(tab) != Some(revision)
                && !result
                    .as_ref()
                    .is_ok_and(|reply| reply["dialogOpen"] == true)
            {
                done(Err(EXPIRED.into()));
            } else {
                done(result.map(selection_result));
            }
        }),
    );
}

fn drag_selection(gesture: Rc<Gesture>, start: Point, end: Point, check: Option<PointerCheck>, done: Reply) {
    gesture.clone().hit(start, None, Box::new(move |result| {
        let anchor = match result { Ok(anchor) => anchor, Err(error) => { done(Err(error)); return; } };
        anchor.page.clone().call(json!({"objectId":anchor.object.id(),"functionDeclaration":CAN_START,"returnByValue":true}), Box::new(move |reply| {
            continue_action(reply.and_then(|reply| {
                if reply["dialogOpen"] == true || reply["result"]["value"] == true { Ok(reply) }
                else { Err("This control does not support readable text selection".into()) }
            }), done, |done| {
                let move_before = gesture.clone();
                gesture.hit(end, Some(anchor.page.clone()), Box::new(move |target| match target {
                    Ok(target) if Rc::ptr_eq(&target.page, &anchor.page) => {
                        before_pointer(check, done, move |done| {
                            clear_selection(move_before, start, end, anchor, target, done);
                        });
                    }
                    Ok(_) => done(Err("Text selection endpoints must be in the same Browser document".into())),
                    Err(error) => done(Err(error)),
                }));
            });
        }));
    }));
}

fn clear_selection(
    gesture: Rc<Gesture>,
    start: Point,
    end: Point,
    anchor: Hit,
    target: Hit,
    done: Reply,
) {
    anchor.page.clone().call(json!({"objectId":anchor.object.id(),"functionDeclaration":CLEAR_SELECTION,"returnByValue":true}),
        Box::new(move |reply| continue_action(reply.and_then(|reply| {
            if reply["dialogOpen"] == true || reply["result"]["value"] == true { Ok(reply) }
            else { Err("The Browser selection start changed".into()) }
        }), done, |done| move_to_start(gesture,start,end,anchor,target,done))));
}

fn move_to_start(
    gesture: Rc<Gesture>,
    start: Point,
    end: Point,
    anchor: Hit,
    target: Hit,
    done: Reply,
) {
    let next = gesture.clone();
    gesture.mouse(
        "mouseMoved",
        start,
        LEFT,
        0,
        false,
        Box::new(move |reply| {
            continue_action(reply, done, |done| {
                let press = next.clone();
                next.verify(
                    start,
                    &anchor,
                    Box::new(move |result| match result {
                        Ok(anchor) => drag_from(press, start, end, anchor, target, done),
                        Err(error) => done(Err(error)),
                    }),
                );
            })
        }),
    );
}

fn drag_from(
    gesture: Rc<Gesture>,
    start: Point,
    end: Point,
    anchor: Hit,
    target: Hit,
    done: Reply,
) {
    let next = gesture.clone();
    gesture.mouse(
        "mousePressed",
        start,
        LEFT,
        1,
        true,
        Box::new(move |reply| {
            continue_action(reply, done, |done| {
                let drag = next.clone();
                next.verify(
                    end,
                    &target,
                    Box::new(move |result| match result {
                        Ok(target) => drag_to(drag, end, anchor, target, done),
                        Err(error) => drag.cancel(LEFT, error, done),
                    }),
                );
            })
        }),
    );
}

fn drag_to(gesture: Rc<Gesture>, end: Point, anchor: Hit, target: Hit, done: Reply) {
    let next = gesture.clone();
    gesture.mouse("mouseMoved", end, LEFT, 0, true, Box::new(move |reply| continue_action(reply, done, |done| {
        let lift = next.clone();
        next.verify(end, &target, Box::new(move |matched| match matched {
            Ok(_) => lift.clone().mouse("mouseReleased", end, LEFT, 1, false, Box::new(move |reply| continue_action(reply, done, |done| {
                if !lift.current() { done(Err(EXPIRED.into())); return; }
                anchor.page.call(json!({"objectId":anchor.object.id(),"functionDeclaration":READ_SELECTION,"returnByValue":true}), Box::new(move |reply| {
                    drop(anchor.object);
                    if lift.current() { done(reply.map(selection_result)); }
                    else { done(Err(EXPIRED.into())); }
                }));
            }))),
            Err(error) => lift.cancel(LEFT, error, done),
        }));
    })));
}

fn selection_result(reply: Json) -> Json {
    if reply["dialogOpen"] == true {
        return reply;
    }
    let selected = reply["result"]["value"].as_str().unwrap_or("");
    if selected.is_empty() {
        json!({"success":false,"message":"No readable text was selected.","selectedText":""})
    } else {
        json!({"success":true,"message":format!("Selected text: {selected}"),"selectedText":selected})
    }
}
