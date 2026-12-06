//! Routes scoped input through the DevTools sessions of an owned document.

use super::coordinates::{Click, LEFT};
use super::{
    Channel, Document, EXPIRED, FrameOwner, Json, RemoteObject, Reply, cdp, document, json,
    main_document, upload, view,
};
use crate::browser::{keyboard, main_frame_has_focus, page_agent};
use std::rc::Rc;

const CHECK_CONTROL: &str = "function(url, hover) {
    const blocked = hover ? '[inert]' : '[inert],:disabled,[aria-disabled=true]';
    for (let element = this; element instanceof Element; element = element.getRootNode().host) {
        if (element.closest(blocked)) return false;
    }
    return (url === null || document.URL === url) && this.isConnected && this.ownerDocument === document &&
        !this.matches('iframe,frame') && this.getClientRects().length > 0 && getComputedStyle(this).visibility === 'visible';
}";
const FOCUS_CONTROL: &str = "function(url, text) {
    if ((url !== null && document.URL !== url) || !this.isConnected || this.ownerDocument !== document || this.matches('iframe,frame') ||
        this.closest(':disabled,[aria-disabled=true],[inert]') || !this.getClientRects().length) return false;
    if (text !== null && !this.matches('textarea,input:is([type=text],[type=email],[type=number],[type=search],[type=tel],[type=url],:not([type])),[contenteditable=true]')) return false;
    if (text !== null && this.matches('[readonly]')) return false;
    this.focus({preventScroll:true});
    if (!this.isConnected || (url !== null && document.URL !== url) || this.getRootNode().activeElement !== this) return false;
    return text === null || text === '' || document.execCommand('insertText', false, text);
}";
const FOCUSED_CONTROL: &str = "function(url) {
    return (url === null || document.URL === url) && this.isConnected && this.ownerDocument === document &&
        !this.closest(':disabled,[aria-disabled=true],[inert]') && this.getRootNode().activeElement === this;
}";
const POINTER_BLOCKED: &str =
    "Browser control is stale, disabled, outside the viewport, or covered";
const FORM_DESTINATION: &str = "function(url) {
    if ((url !== null && document.URL !== url) || !this.isConnected || this.ownerDocument !== document) return null;
    const control = this.closest('button,input');
    if (!control?.form || !['submit','image'].includes(control.type) || control.matches(':disabled')) return null;
    const form = control.form;
    const target = (control.getAttribute('formtarget') ?? form.getAttribute('target') ??
        document.querySelector('base[target]')?.getAttribute('target') ?? '_self').toLowerCase();
    if (!(target === '_top' || ((target === '_self' || target === '') && window === top) ||
        (target === '_parent' && parent === top))) return null;
    const method = control.hasAttribute('formmethod') ? control.formMethod : form.method;
    return { action: control.hasAttribute('formaction') ? control.formAction : form.action, method };
}";
pub(in crate::browser) type PointReply = Box<dyn FnOnce(Result<Point, String>)>;

#[derive(Clone, Copy)]
pub(in crate::browser) struct Point {
    pub(in crate::browser) x: f64,
    pub(in crate::browser) y: f64,
}

pub(super) struct Viewport {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    offset: Point,
}

impl Viewport {
    pub(super) fn from_reply(reply: &Json) -> Option<Self> {
        let viewport = &reply["cssVisualViewport"];
        let view = Self {
            x: viewport["pageX"].as_f64()?,
            y: viewport["pageY"].as_f64()?,
            width: viewport["clientWidth"].as_f64()?,
            height: viewport["clientHeight"].as_f64()?,
            scale: viewport["scale"].as_f64()?,
            offset: Point {
                x: viewport["offsetX"].as_f64().unwrap_or(0.0),
                y: viewport["offsetY"].as_f64().unwrap_or(0.0),
            },
        };
        (view.width > 0.0 && view.height > 0.0 && view.scale > 0.0).then_some(view)
    }

    pub(super) fn includes(&self, point: Point) -> bool {
        point.x >= 0.0
            && point.y >= 0.0
            && point.x < self.width * self.scale
            && point.y < self.height * self.scale
    }

    pub(super) fn client(&self, point: Point) -> Point {
        Point {
            x: point.x / self.scale + self.offset.x,
            y: point.y / self.scale + self.offset.y,
        }
    }
}

fn quad(value: &Json) -> Option<[Point; 4]> {
    let coords = value.as_array()?;
    let [ax, ay, bx, by, cx, cy, dx, dy] = coords.as_slice() else {
        return None;
    };
    Some([
        Point {
            x: ax.as_f64()?,
            y: ay.as_f64()?,
        },
        Point {
            x: bx.as_f64()?,
            y: by.as_f64()?,
        },
        Point {
            x: cx.as_f64()?,
            y: cy.as_f64()?,
        },
        Point {
            x: dx.as_f64()?,
            y: dy.as_f64()?,
        },
    ])
}

fn project([a, b, c, d]: [Point; 4], u: f64, v: f64) -> Option<Point> {
    let transform = Transform::from_quad([a, b, c, d])?;
    let w = 1.0 + transform.g * u + transform.h * v;
    let point = Point {
        x: (transform.origin.x + transform.horizontal.x * u + transform.vertical.x * v) / w,
        y: (transform.origin.y + transform.horizontal.y * u + transform.vertical.y * v) / w,
    };
    (point.x.is_finite() && point.y.is_finite()).then_some(point)
}

struct Transform {
    origin: Point,
    horizontal: Point,
    vertical: Point,
    g: f64,
    h: f64,
}

impl Transform {
    fn from_quad([a, b, c, d]: [Point; 4]) -> Option<Self> {
        let (bx, by) = (b.x - c.x, b.y - c.y);
        let (dx, dy) = (d.x - c.x, d.y - c.y);
        let (sx, sy) = (a.x - b.x + c.x - d.x, a.y - b.y + c.y - d.y);
        let det = bx * dy - dx * by;
        if det.abs() < f64::EPSILON {
            return None;
        }
        let g = (sx * dy - dx * sy) / det;
        let h = (bx * sy - sx * by) / det;
        Some(Self {
            origin: a,
            horizontal: Point {
                x: b.x - a.x + g * b.x,
                y: b.y - a.y + g * b.y,
            },
            vertical: Point {
                x: d.x - a.x + h * d.x,
                y: d.y - a.y + h * d.y,
            },
            g,
            h,
        })
    }

    fn unmap(&self, point: Point) -> Option<(f64, f64)> {
        let ux = self.horizontal.x - point.x * self.g;
        let uy = self.horizontal.y - point.y * self.g;
        let vx = self.vertical.x - point.x * self.h;
        let vy = self.vertical.y - point.y * self.h;
        let x = point.x - self.origin.x;
        let y = point.y - self.origin.y;
        let det = ux * vy - vx * uy;
        if det.abs() < f64::EPSILON {
            return None;
        }
        let u = (x * vy - vx * y) / det;
        let v = (ux * y - x * uy) / det;
        ((0.0..1.0).contains(&u) && (0.0..1.0).contains(&v)).then_some((u, v))
    }
}

pub(in crate::browser) fn act(tab: i32, args: &Json, done: Reply) {
    let frame = args["frame"]
        .as_u64()
        .ok_or_else(|| EXPIRED.to_owned())
        .and_then(|id| view(tab, id));
    let frame = match frame {
        Ok(frame) => frame,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let action = args["action"].as_str().unwrap_or_default();
    let node = args["node"].as_i64().filter(|id| *id > 0);
    match action {
        "press" if args["node"].is_null() || node.is_some() => {
            press(frame, node, args["value"].as_str(), done)
        }
        "press" => done(Err(
            "Observe the keyboard target before pressing a key".into()
        )),
        "type" => match node.zip(args["value"].as_str().filter(|text| text.len() <= 8_192)) {
            Some((node, text)) => focus(frame, node, Some(text.to_owned()), done),
            None => done(Err(
                "Observe an editable field and provide bounded input text".into(),
            )),
        },
        "click" | "hover" => match node {
            Some(node) => match Click::for_pointer(action == "hover", args) {
                Ok(click) => pointer(frame, node, click, done),
                Err(error) => done(Err(error)),
            },
            None => done(Err("Observe this iframe's control before acting".into())),
        },
        _ => done(Err("Unsupported iframe action".into())),
    }
}

pub(in crate::browser) fn press_main(tab: i32, args: &Json, done: Reply) {
    let Some(node) = args["node"].as_i64().filter(|node| *node > 0) else {
        done(Err(
            "Observe the keyboard target before pressing a key".into()
        ));
        return;
    };
    let page = match upload::page(tab) {
        Ok(page) => page,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let revision = document(tab);
    let key = args["value"].as_str().map(str::to_owned);
    main_document(
        tab,
        page,
        Box::new(move |frame| match frame {
            Ok(frame) if revision == document(tab) => {
                press(frame, Some(node), key.as_deref(), done)
            }
            Ok(_) => done(Err(EXPIRED.into())),
            Err(error) => done(Err(error)),
        }),
    );
}

fn bool_reply(message: &'static str, done: Reply) -> Reply {
    Box::new(move |result| {
        done(result.and_then(|reply| {
            if reply["dialogOpen"] == true {
                Ok(reply)
            } else if reply["result"]["value"] == true {
                Ok(json!({"success":true}))
            } else {
                Err(message.into())
            }
        }))
    })
}

fn focus(frame: Rc<Document>, node: i64, text: Option<String>, done: Reply) {
    let resolved = frame.clone();
    frame.resolve_node(
        node,
        Box::new(move |object| match object {
            Ok(object) => {
                let args = focus_args(&resolved, &object, text);
                resolved.call(
                    args,
                    Box::new(move |reply| {
                        drop(object);
                        bool_reply("The observed control could not receive focus or text", done)(
                            reply,
                        );
                    }),
                );
            }
            Err(error) => done(Err(error)),
        }),
    );
}

fn focus_args(frame: &Document, object: &RemoteObject, text: Option<String>) -> Json {
    json!({"objectId":object.id(),"functionDeclaration":FOCUS_CONTROL,
        "arguments":[{"value":frame.url},{"value":text}],"returnByValue":true})
}

pub(super) fn continue_action(result: Result<Json, String>, done: Reply, next: impl FnOnce(Reply)) {
    match result {
        Ok(reply) if reply["dialogOpen"] != true => next(done),
        result => done(result),
    }
}

fn press(frame: Rc<Document>, node: Option<i64>, key: Option<&str>, done: Reply) {
    let events = match keyboard::events(key) {
        Ok(events) => events,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let Some(revision) = document(frame.channel.tab) else {
        done(Err(EXPIRED.into()));
        return;
    };
    let target = frame.clone();
    let focused = move |object: Option<RemoteObject>, result, done| {
        continue_action(result, done, |done| {
            let selected = target.clone();
            focus_chain(
                target,
                Box::new(move |checked| {
                    continue_action(checked, done, |done| {
                        if let Some(object) = object {
                            let sender = selected.clone();
                            selected.call(
                                json!({"objectId":object.id(),"functionDeclaration":FOCUSED_CONTROL,
                                "arguments":[{"value":selected.url}],"returnByValue":true}),
                                Box::new(move |reply| {
                                    let next = Box::new(move |reply| {
                                        drop(object);
                                        continue_action(reply, done, |done| {
                                            send_keys(sender, revision, events, done)
                                        });
                                    });
                                    bool_reply(
                                        "The keyboard target lost focus before the key was sent",
                                        next,
                                    )(reply);
                                }),
                            );
                        } else {
                            send_keys(selected, revision, events, done);
                        }
                    })
                }),
            );
        })
    };
    if let Some(node) = node {
        let target = frame.clone();
        frame.resolve_node(
            node,
            Box::new(move |object| match object {
                Ok(object) if document(target.channel.tab) == Some(revision) => {
                    let args = focus_args(&target, &object, None);
                    let ready = Box::new(move |result| focused(Some(object), result, done));
                    target.call(
                        args,
                        bool_reply(
                            "The observed keyboard target could not receive focus",
                            ready,
                        ),
                    );
                }
                Ok(_) => done(Err(EXPIRED.into())),
                Err(error) => done(Err(error)),
            }),
        );
    } else {
        let ready = Box::new(move |result| focused(None, result, done));
        frame.call(json!({"functionDeclaration":"function(url) {
            return this === document && document.URL === url && !!document.activeElement &&
                !document.activeElement.matches('iframe,frame') && !document.activeElement.closest('[inert]');
        }","arguments":[{"value":frame.url}],"returnByValue":true}), bool_reply("Focus a control in this iframe before pressing a key", ready));
    }
}

fn send_keys(selected: Rc<Document>, revision: u64, [down, up]: [Json; 2], done: Reply) {
    let channel = selected.channel.clone();
    let main = selected.embedder.is_none();
    if document(channel.tab) != Some(revision) || !selected.current() {
        done(Err(EXPIRED.into()));
        return;
    }
    if main && !main_frame_has_focus(channel.tab) {
        done(Err(
            "Focus moved outside the main document before the key was sent".into(),
        ));
        return;
    }
    channel.clone().send(
        "Input.dispatchKeyEvent",
        down,
        Box::new(move |result| {
            continue_action(result, done, |done| {
                if selected.current()
                    && document(channel.tab) == Some(revision)
                    && (!main || main_frame_has_focus(channel.tab))
                {
                    channel.send("Input.dispatchKeyEvent", up, done);
                } else {
                    // Keydown was acknowledged. A replacement document must not receive keyup.
                    done(Ok(json!({"success":true})));
                }
            });
        }),
    );
}

fn focus_chain(frame: Rc<Document>, done: Reply) {
    let Some(owner) = frame.embedder.as_ref() else {
        done(Ok(Json::Null));
        return;
    };
    let parent = owner.parent.clone();
    owner.parent.call(json!({"objectId":owner.element.id(),"functionDeclaration":"function(url) {
        return (url === null || document.URL === url) && this.isConnected && this.getRootNode().activeElement === this;
    }","arguments":[{"value":owner.parent.url}],"returnByValue":true}), Box::new(move |result| {
        match result {
            Ok(reply) if reply["result"]["value"] == true => focus_chain(parent, done),
            Ok(reply) if reply["dialogOpen"] == true => done(Ok(reply)),
            _ => done(Err("Focus moved outside the observed iframe".into())),
        }
    }));
}

struct Pointer {
    frame: Rc<Document>,
    object: RemoteObject,
    backend_id: i64,
    click: Option<Click>,
    revision: Option<u64>,
    page_agent_action: Option<(u64, u64)>,
}

pub(super) fn pointer(frame: Rc<Document>, node: i64, click: Option<Click>, done: Reply) {
    Pointer::resolve(frame, node, click, |target| match target {
        Ok(target) => target.activate(done),
        Err(error) => done(Err(error)),
    });
}

pub(in crate::browser) fn control_point(
    frame: Rc<Document>,
    node: i64,
    scroll: bool,
    done: PointReply,
) {
    Pointer::resolve(frame, node, Some(Click::SINGLE), move |target| {
        let target = match target {
            Ok(target) => target,
            Err(error) => return done(Err(error)),
        };
        target.clone().prepare_target(
            scroll,
            Box::new(move |checked| match checked {
                Ok(reply) if reply["dialogOpen"] != true => target.locate(done),
                Ok(_) => done(Err(
                    "Respond to the open Browser dialog before dragging".into()
                )),
                Err(error) => done(Err(error)),
            }),
        );
    });
}

pub(super) fn pointer_object(
    frame: Rc<Document>,
    object: RemoteObject,
    backend_id: i64,
    click: Option<Click>,
    revision: u64,
    page_agent_action: Option<(u64, u64)>,
    done: Reply,
) {
    Rc::new(Pointer {
        revision: Some(revision),
        page_agent_action,
        frame,
        object,
        backend_id,
        click,
    })
    .activate(done);
}

impl Pointer {
    fn resolve(
        frame: Rc<Document>,
        node: i64,
        click: Option<Click>,
        done: impl FnOnce(Result<Rc<Self>, String>) + 'static,
    ) {
        let revision = document(frame.channel.tab);
        let target = frame.clone();
        frame.resolve_node(
            node,
            Box::new(move |result| {
                done(result.map(|object| {
                    Rc::new(Self {
                        frame: target,
                        object,
                        backend_id: node,
                        click,
                        revision,
                        page_agent_action: None,
                    })
                }));
            }),
        );
    }

    fn activate(self: Rc<Self>, done: Reply) {
        self.clone().prepare_target(
            true,
            Box::new(move |result| {
                continue_action(result, done, |done| self.dispatch(done));
            }),
        );
    }

    fn current(&self) -> bool {
        self.frame.current()
            && self.revision.is_some()
            && document(self.frame.channel.tab) == self.revision
    }

    fn prepare_target(self: Rc<Self>, scroll: bool, done: Reply) {
        let checked = self.clone();
        self.frame.call(
            json!({"objectId":self.object.id(),"functionDeclaration":CHECK_CONTROL,
            "arguments":[{"value":self.frame.url},{"value":self.click.is_none()}],"returnByValue":true}),
            Box::new(move |result| match result {
                Ok(reply) if reply["result"]["value"] == true && checked.current() => {
                    if !scroll {
                        done(Ok(Json::Null));
                        return;
                    }
                    checked.frame.channel.send(
                        "DOM.scrollIntoViewIfNeeded",
                        json!({"objectId":checked.object.id()}),
                        done,
                    )
                }
                Ok(reply) if reply["dialogOpen"] == true => done(Ok(reply)),
                _ => done(Err(POINTER_BLOCKED.into())),
            }),
        );
    }

    fn locate(self: Rc<Self>, done: PointReply) {
        if !self.current() {
            done(Err(EXPIRED.into()));
            return;
        }
        let action = self.clone();
        self.frame.channel.send(
            "DOM.getContentQuads",
            json!({"objectId":self.object.id()}),
            Box::new(move |result| {
                let Some(quads) = result
                    .ok()
                    .and_then(|reply| reply["quads"].as_array().cloned())
                else {
                    done(Err(POINTER_BLOCKED.into()));
                    return;
                };
                let frame = action.frame.clone();
                frame.channel.clone().send(
                    "Page.getLayoutMetrics",
                    json!({}),
                    Box::new(move |result| {
                        let Some(viewport) =
                            result.ok().and_then(|reply| Viewport::from_reply(&reply))
                        else {
                            done(Err(POINTER_BLOCKED.into()));
                            return;
                        };
                        let Some(point) = quads
                            .iter()
                            .filter_map(quad)
                            .filter_map(|points| project(points, 0.5, 0.5))
                            .find(|point| viewport.includes(*point))
                        else {
                            done(Err(POINTER_BLOCKED.into()));
                            return;
                        };
                        let target = action.clone();
                        let channel = frame.channel.clone();
                        hit_node(
                            &channel,
                            &viewport,
                            point,
                            Box::new(move |hit| {
                                let hit =
                                    hit.ok().and_then(|reply| reply["backendNodeId"].as_i64());
                                match hit {
                                    Some(hit) if hit == target.backend_id => {
                                        project_to_tab(frame, point, done)
                                    }
                                    Some(hit) => target.check_descendant(hit, point, done),
                                    None => done(Err(POINTER_BLOCKED.into())),
                                }
                            }),
                        );
                    }),
                );
            }),
        );
    }

    fn check_descendant(self: Rc<Self>, hit: i64, point: Point, done: PointReply) {
        let action = self.clone();
        self.frame.resolve_node(
            hit,
            Box::new(move |object| {
                let Ok(hit) = object else {
                    done(Err(POINTER_BLOCKED.into()));
                    return;
                };
                let frame = action.frame.clone();
                frame.clone().call(
                    json!({"objectId":action.object.id(),"functionDeclaration":"function(hit, url) {
                if (!this.isConnected || this.ownerDocument !== document || (url !== null && document.URL !== url)) return false;
                if (hit.matches?.('iframe,frame')) return false;
                while (hit) { if (this.contains(hit)) return true; hit = hit.getRootNode().host; }
                return false;
            }","arguments":[{"objectId":hit.id()},{"value":frame.url}],"returnByValue":true}),
                    Box::new(move |result| {
                        drop(hit);
                        if result.is_ok_and(|reply| reply["result"]["value"] == true) {
                            project_to_tab(frame, point, done);
                        } else {
                            done(Err(POINTER_BLOCKED.into()));
                        }
                    }),
                );
            }),
        );
    }

    fn dispatch(self: Rc<Self>, done: Reply) {
        let action = self.clone();
        self.locate(Box::new(move |point| {
            let point = match point {
                Ok(point) if action.current() => point,
                Ok(_) => {
                    done(Err(EXPIRED.into()));
                    return;
                }
                Err(error) => {
                    done(Err(error));
                    return;
                }
            };
            let Some(click) = action.click else {
                action.send_mouse(LEFT.event("mouseMoved", point, 0, false), done);
                return;
            };
            let moved = action.clone();
            action.send_mouse(
                click.button.event("mouseMoved", point, 0, false),
                Box::new(move |result| {
                    continue_action(result, done, |done| {
                        let checked = moved.clone();
                        moved.prepare_target(
                            false,
                            Box::new(move |result| {
                                continue_action(result, done, |done| {
                                    let target = checked.clone();
                                    checked.locate(Box::new(move |latest| match latest {
                                        Ok(latest)
                                            if (point.x - latest.x).hypot(point.y - latest.y)
                                                < 1.0 =>
                                        {
                                            target.press(point, click, done);
                                        }
                                        Ok(_) => done(Err(POINTER_BLOCKED.into())),
                                        Err(error) => done(Err(error)),
                                    }));
                                });
                            }),
                        );
                    });
                }),
            );
        }));
    }

    fn press(self: Rc<Self>, point: Point, click: Click, done: Reply) {
        let pressed = self.clone();
        self.send_mouse(
            click.button.event("mousePressed", point, click.count, true),
            Box::new(move |result| {
                continue_action(result, done, |done| {
                    let current = pressed.clone();
                    pressed.locate(Box::new(move |latest| {
                        let matched = latest
                            .is_ok_and(|next| (point.x - next.x).hypot(point.y - next.y) < 1.0);
                        let release = if matched {
                            point
                        } else {
                            Point { x: -1.0, y: -1.0 }
                        };
                        let event = click.button.event("mouseReleased", release, click.count, false);
                        if matched {
                            current.release(event, done);
                        } else {
                            current.send_mouse(event, Box::new(move |_| done(Err(POINTER_BLOCKED.into()))));
                        }
                    }));
                });
            }),
        );
    }

    fn release(self: Rc<Self>, event: Json, done: Reply) {
        let Some((action, revision)) = self.page_agent_action.zip(self.revision) else {
            return self.send_mouse(event, done);
        };
        let target = self.clone();
        self.frame.call(
            json!({"objectId":self.object.id(),"functionDeclaration":FORM_DESTINATION,
                "arguments":[{"value":self.frame.url}],"returnByValue":true}),
            Box::new(move |result| {
                if target.current() {
                    let reply = result.unwrap_or_default();
                    page_agent::arm_click(target.frame.channel.tab, action, revision, &reply["result"]["value"]);
                }
                target.send_mouse(event, done);
            }),
        );
    }

    fn send_mouse(&self, event: Json, done: Reply) {
        if !self.current() {
            done(Err(EXPIRED.into()));
            return;
        }
        cdp(
            self.frame.channel.tab,
            "Input.dispatchMouseEvent",
            event,
            done,
        );
    }
}

pub(super) fn hit_node(channel: &Channel, viewport: &Viewport, point: Point, done: Reply) {
    if !viewport.includes(point) {
        done(Err(POINTER_BLOCKED.into()));
        return;
    }
    channel.send(
        "DOM.getNodeForLocation",
        json!({"x": (point.x / viewport.scale + viewport.x).floor() as i64,
        "y": (point.y / viewport.scale + viewport.y).floor() as i64}),
        done,
    );
}

fn project_to_tab(mut frame: Rc<Document>, point: Point, done: PointReply) {
    loop {
        let Some(owner) = frame.embedder.clone() else {
            done(Ok(point));
            return;
        };
        if frame.channel.session == owner.parent.channel.session {
            frame = owner.parent.clone();
            continue;
        }
        let parent = owner.parent.clone();
        let backend_id = owner.backend_id;
        placement(
            owner,
            Box::new(move |size| {
                let Some(point) = size.and_then(|size| size.map(point)) else {
                    done(Err(POINTER_BLOCKED.into()));
                    return;
                };
                parent.channel.clone().send(
                    "Page.getLayoutMetrics",
                    json!({}),
                    Box::new(move |metrics| {
                        let Some(view) =
                            metrics.ok().and_then(|reply| Viewport::from_reply(&reply))
                        else {
                            done(Err(POINTER_BLOCKED.into()));
                            return;
                        };
                        let next = parent.clone();
                        hit_node(
                            &parent.channel,
                            &view,
                            point,
                            Box::new(move |hit| {
                                if hit.ok().and_then(|reply| reply["backendNodeId"].as_i64())
                                    == Some(backend_id)
                                {
                                    project_to_tab(next, point, done);
                                } else {
                                    done(Err(POINTER_BLOCKED.into()));
                                }
                            }),
                        );
                    }),
                );
            }),
        );
        return;
    }
}

pub(super) struct Placement {
    viewport: (f64, f64),
    quad: [Point; 4],
}

impl Placement {
    fn map(&self, point: Point) -> Option<Point> {
        project(
            self.quad,
            point.x / self.viewport.0,
            point.y / self.viewport.1,
        )
    }

    pub(super) fn child_point(&self, point: Point) -> Option<Point> {
        let (u, v) = Transform::from_quad(self.quad)?.unmap(point)?;
        Some(Point {
            x: u * self.viewport.0,
            y: v * self.viewport.1,
        })
    }
}

pub(super) fn placement(owner: Rc<FrameOwner>, done: Box<dyn FnOnce(Option<Placement>)>) {
    let parent = owner.parent.clone();
    parent.call(
        json!({"objectId":owner.element.id(),"functionDeclaration":"function(url) {
        if (!this.isConnected || (url !== null && document.URL !== url)) return null;
        const css = getComputedStyle(this);
        return [this.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight),
            this.clientHeight - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom)];
    }","arguments":[{"value":parent.url}],"returnByValue":true}),
        Box::new(move |size| {
            let Some(viewport) = size
                .ok()
                .and_then(|reply| {
                    let value = &reply["result"]["value"];
                    Some((value[0].as_f64()?, value[1].as_f64()?))
                })
                .filter(|(w, h)| *w > 0.0 && *h > 0.0)
            else {
                done(None);
                return;
            };
            owner.parent.channel.send(
                "DOM.getBoxModel",
                json!({"objectId":owner.element.id()}),
                Box::new(move |model| {
                    done(
                        model
                            .ok()
                            .and_then(|reply| quad(&reply["model"]["content"]))
                            .map(|quad| Placement { viewport, quad }),
                    );
                }),
            );
        }),
    );
}

type BoxReply = Box<dyn FnOnce(Option<[Point; 4]>)>;

fn project_box(mut document: Rc<Document>, corners: [Point; 4], done: BoxReply) {
    loop {
        let Some(owner) = document.embedder.clone() else {
            done(Some(corners));
            return;
        };
        if document.channel.session == owner.parent.channel.session {
            document = owner.parent.clone();
            continue;
        }
        let parent = owner.parent.clone();
        placement(
            owner,
            Box::new(move |size| {
                let mapped = size.and_then(|size| {
                    let [a, b, c, d] = corners;
                    Some([size.map(a)?, size.map(b)?, size.map(c)?, size.map(d)?])
                });
                match mapped {
                    Some(corners) => project_box(parent, corners, done),
                    None => done(None),
                }
            }),
        );
        return;
    }
}

pub(super) fn bounds(document: Rc<Document>, node: i64, done: Box<dyn FnOnce(Option<String>)>) {
    let frame = document.clone();
    document.channel.send(
        "DOM.getBoxModel",
        json!({"backendNodeId":node}),
        Box::new(move |result| {
            let Some(corners) = result
                .ok()
                .and_then(|reply| quad(&reply["model"]["border"]))
            else {
                done(None);
                return;
            };
            project_box(
                frame,
                corners,
                Box::new(move |corners| {
                    done(corners.map(|corners| {
                        let (mut left, mut top, mut right, mut bottom) = (
                            f64::INFINITY,
                            f64::INFINITY,
                            f64::NEG_INFINITY,
                            f64::NEG_INFINITY,
                        );
                        for point in corners {
                            left = left.min(point.x);
                            top = top.min(point.y);
                            right = right.max(point.x);
                            bottom = bottom.max(point.y);
                        }
                        format!(
                            " [box={left:.0},{top:.0},{:.0},{:.0}]",
                            right - left,
                            bottom - top
                        )
                    }))
                }),
            );
        }),
    );
}
