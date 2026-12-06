//! Resolves viewport points through the authorized iframe chain before dispatch.

use super::{
    Document, EXPIRED, Json, RemoteObject, Reply, cdp, document, input, json, main_document, upload,
};
use input::{Point, Viewport, continue_action, hit_node, placement};
use std::rc::Rc;

const MAX_DEPTH: usize = 8;
const HIT: &str = "function(url, x, y) {
    if (url !== null && (this !== document || document.URL !== url)) return null;
    let hit = document.elementFromPoint(x, y);
    while (hit?.shadowRoot) {
        const inside = hit.shadowRoot.elementFromPoint(x, y);
        if (!inside || inside === hit) break;
        hit = inside;
    }
    return hit;
}";
const VALID_HIT: &str = "function(hit) {
    return this.isConnected && hit?.isConnected && hit.ownerDocument === document &&
        !hit.matches?.('iframe,frame') && this.contains(hit);
}";

pub(super) struct Hit {
    pub(super) page: Rc<Document>,
    pub(super) object: RemoteObject,
    node: i64,
}

type HitReply = Box<dyn FnOnce(Result<Hit, String>)>;
pub(in crate::browser) type PointerCheck = Box<dyn FnOnce(Reply)>;

pub(super) fn before_pointer(
    check: Option<PointerCheck>,
    done: Reply,
    next: impl FnOnce(Reply) + 'static,
) {
    if let Some(check) = check {
        check(Box::new(move |reply| continue_action(reply, done, next)));
    } else {
        next(done);
    }
}

pub(super) struct Gesture {
    root: Rc<Document>,
    revision: u64,
}

pub(super) fn prepare(tab: i32, action: Box<dyn FnOnce(Result<Rc<Gesture>, String>)>) {
    let prepared = upload::page(tab).and_then(|page| Ok((page, document(tab).ok_or(EXPIRED)?)));
    let (page, revision) = match prepared {
        Ok(page) => page,
        Err(error) => {
            action(Err(error));
            return;
        }
    };
    main_document(
        tab,
        page,
        Box::new(move |result| {
            action(result.and_then(|root| {
                let gesture = Rc::new(Gesture { root, revision });
                if gesture.current() {
                    Ok(gesture)
                } else {
                    Err(EXPIRED.into())
                }
            }))
        }),
    );
}

impl Gesture {
    pub(super) fn current(&self) -> bool {
        document(self.root.channel.tab) == Some(self.revision) && self.root.current()
    }

    pub(super) fn hit(self: &Rc<Self>, point: Point, route: Option<Rc<Document>>, done: HitReply) {
        let probe = Probe {
            gesture: self.clone(),
            frame: self.root.clone(),
            point,
            route,
            depth: 0,
        };
        probe.in_viewport(done);
    }

    pub(super) fn verify(self: &Rc<Self>, point: Point, expected: &Hit, done: HitReply) {
        let page = expected.page.clone();
        let node = expected.node;
        self.hit(
            point,
            Some(page.clone()),
            Box::new(move |result| {
                done(result.and_then(|actual| {
                    if Rc::ptr_eq(&actual.page, &page) && actual.node == node {
                        Ok(actual)
                    } else {
                        Err("The Browser coordinate target changed during the action".into())
                    }
                }))
            }),
        );
    }

    pub(super) fn mouse(
        &self,
        kind: &str,
        point: Point,
        button: MouseButton,
        count: u64,
        held: bool,
        done: Reply,
    ) {
        if !self.current() {
            done(Err(EXPIRED.into()));
            return;
        }
        cdp(
            self.root.channel.tab,
            "Input.dispatchMouseEvent",
            button.event(kind, point, count, held),
            done,
        );
    }

    pub(super) fn cancel(&self, button: MouseButton, error: String, done: Reply) {
        if self.current() {
            self.mouse(
                "mouseReleased",
                Point { x: -1.0, y: -1.0 },
                button,
                0,
                false,
                Box::new(move |_| done(Err(error))),
            );
        } else {
            done(Err(error));
        }
    }
}

struct Probe {
    gesture: Rc<Gesture>,
    frame: Rc<Document>,
    point: Point,
    route: Option<Rc<Document>>,
    depth: usize,
}

impl Probe {
    fn in_viewport(self, done: HitReply) {
        self.frame.channel.clone().send(
            "Page.getLayoutMetrics",
            json!({}),
            Box::new(move |result| {
                let Some(view) = result
                    .ok()
                    .and_then(|reply| Viewport::from_reply(&reply))
                    .filter(|view| view.includes(self.point))
                else {
                    done(Err("The Browser coordinate is outside the viewport".into()));
                    return;
                };
                let client = view.client(self.point);
                self.at(client, Rc::new(view), done);
            }),
        );
    }

    fn at(self, client: Point, viewport: Rc<Viewport>, done: HitReply) {
        let frame = self.frame.clone();
        if !self.gesture.current() {
            done(Err(EXPIRED.into()));
            return;
        }
        frame.clone().call(json!({"functionDeclaration":HIT,"arguments":[{"value":frame.url},{"value":client.x},{"value":client.y}]}), Box::new(move |reply| {
            let Some(object) = reply.ok().and_then(|reply| RemoteObject::from_reply(frame.channel.clone(), &reply)) else {
                done(Err("There is no Browser control at the requested point".into())); return;
            };
            frame.channel.clone().send("DOM.describeNode", json!({"objectId":object.id()}), Box::new(move |reply| {
                let reply = reply.unwrap_or(Json::Null);
                let node = &reply["node"];
                let Some(id) = node["backendNodeId"].as_i64() else { done(Err(EXPIRED.into())); return; };
                if matches!(node["nodeName"].as_str(), Some("IFRAME" | "FRAME")) {
                    self.enter(id, viewport, done);
                } else {
                    self.confirm_leaf(object, id, &viewport, done);
                }
            }));
        }));
    }

    fn enter(self, node: i64, viewport: Rc<Viewport>, done: HitReply) {
        if self.depth == MAX_DEPTH {
            done(Err(
                "This Browser point exceeds the iframe depth limit".into()
            ));
            return;
        }
        let parent = self.frame.clone();
        if let Some(route) = &self.route {
            let Some(child) = previous_child(route.clone(), &parent, node) else {
                done(Err("The Browser point moved into another iframe".into()));
                return;
            };
            self.child(child, viewport, done);
        } else {
            parent.child_node(
                node,
                true,
                Box::new(move |result| match result {
                    Ok(child) => self.child(child, viewport, done),
                    Err(error) => done(Err(error)),
                }),
            );
        }
    }

    fn child(mut self, child: Rc<Document>, viewport: Rc<Viewport>, done: HitReply) {
        let Some(owner) = child.embedder.clone() else {
            done(Err(EXPIRED.into()));
            return;
        };
        let changes_session = self.frame.channel.session != child.channel.session;
        let checked = child.clone();
        checked.confirm(Box::new(move |result| {
            if let Err(error) = result {
                done(Err(error));
                return;
            }
            placement(
                owner,
                Box::new(move |placement| {
                    let Some(client) =
                        placement.and_then(|placement| placement.child_point(self.point))
                    else {
                        done(Err("The Browser point is outside the iframe content".into()));
                        return;
                    };
                    self.depth += 1;
                    self.frame = child;
                    if changes_session {
                        self.point = client;
                        self.in_viewport(done);
                    } else {
                        self.at(client, viewport, done);
                    }
                }),
            );
        }));
    }

    fn confirm_leaf(self, object: RemoteObject, node: i64, viewport: &Viewport, done: HitReply) {
        let selected = self.frame.clone();
        hit_node(
            &self.frame.channel,
            viewport,
            self.point,
            Box::new(move |reply| {
                let Some(actual) = reply.ok().and_then(|reply| reply["backendNodeId"].as_i64())
                else {
                    done(Err("The Browser point did not hit a live element".into()));
                    return;
                };
                let frame = selected.clone();
                let expected = object.id().to_owned();
                let ready = move |valid| {
                    if valid && self.gesture.current() && frame.current() {
                        done(Ok(Hit {
                            page: frame,
                            object,
                            node,
                        }));
                    } else {
                        done(Err(
                            "The Browser point moved or hit an unapproved frame".into()
                        ));
                    }
                };
                if actual == node {
                    ready(true);
                } else {
                    let page = selected.clone();
                    selected.resolve_node(
                        actual,
                        Box::new(move |result| {
                            let Ok(actual) = result else {
                                ready(false);
                                return;
                            };
                            page.call(
                                json!({"objectId":expected, "functionDeclaration":VALID_HIT,
                        "arguments":[{"objectId":actual.id()}], "returnByValue":true}),
                                Box::new(move |result| {
                                    drop(actual);
                                    ready(
                                        result.is_ok_and(|reply| reply["result"]["value"] == true),
                                    );
                                }),
                            );
                        }),
                    );
                }
            }),
        );
    }
}

fn previous_child(
    mut leaf: Rc<Document>,
    parent: &Rc<Document>,
    node: i64,
) -> Option<Rc<Document>> {
    loop {
        let owner = leaf.embedder.as_ref()?;
        if Rc::ptr_eq(&owner.parent, parent) {
            return (owner.backend_id == node).then_some(leaf);
        }
        leaf = owner.parent.clone();
    }
}

#[derive(Clone, Copy)]
pub(super) struct MouseButton {
    name: &'static str,
    mask: u8,
}
pub(super) const LEFT: MouseButton = MouseButton {
    name: "left",
    mask: 1,
};

impl MouseButton {
    pub(super) fn event(self, kind: &str, point: Point, count: u64, held: bool) -> Json {
        json!({"type":kind,"x":point.x,"y":point.y,
            "button":if kind == "mouseMoved" && !held { "none" } else { self.name },
            "buttons":if held { self.mask } else { 0 }, "clickCount":count, "force":if held { 0.5 } else { 0.0 } })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Click {
    pub(super) button: MouseButton,
    pub(super) count: u64,
}

impl Click {
    pub(super) const SINGLE: Self = Self {
        button: LEFT,
        count: 1,
    };

    pub(super) fn for_pointer(hover: bool, args: &Json) -> Result<Option<Self>, String> {
        (!hover).then(|| Self::parse(args)).transpose()
    }

    fn parse(args: &Json) -> Result<Self, String> {
        let button = match args["button"].as_str() {
            Some("left") => LEFT,
            Some("middle") => MouseButton {
                name: "middle",
                mask: 4,
            },
            Some("right") => MouseButton {
                name: "right",
                mask: 2,
            },
            None if args["button"].is_null() => LEFT,
            _ => return Err("Invalid Browser click button".into()),
        };
        let count = if args["clickCount"].is_null() {
            1
        } else {
            args["clickCount"]
                .as_u64()
                .filter(|count| (1..=3).contains(count))
                .ok_or("Browser click count must be 1 through 3")?
        };
        Ok(Self { button, count })
    }
}

pub(super) fn point(args: &Json, x: &str, y: &str) -> Option<Point> {
    let x = args[x]
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)?;
    let y = args[y]
        .as_f64()
        .filter(|value| value.is_finite() && *value >= 0.0)?;
    Some(Point { x, y })
}

pub(in crate::browser) fn click(tab: i32, args: &Json, done: Reply) {
    click_checked(tab, args, None, done);
}

pub(in crate::browser) fn click_checked(
    tab: i32,
    args: &Json,
    check: Option<PointerCheck>,
    done: Reply,
) {
    let Some(point) = point(args, "x", "y") else {
        done(Err("Expected non-negative Browser click coordinates".into()));
        return;
    };
    let Click { button, count } = match Click::parse(args) {
        Ok(click) => click,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    prepare(
        tab,
        Box::new(move |result| match result {
            Ok(gesture) => click_target(gesture, point, button, count, check, done),
            Err(error) => done(Err(error)),
        }),
    );
}

fn click_target(
    gesture: Rc<Gesture>,
    point: Point,
    button: MouseButton,
    count: u64,
    check: Option<PointerCheck>,
    done: Reply,
) {
    gesture.clone().hit(
        point,
        None,
        Box::new(move |result| match result {
            Ok(hit) => before_pointer(check, done, move |done| {
                move_for_click(gesture, point, button, count, hit, done);
            }),
            Err(error) => done(Err(error)),
        }),
    );
}

fn move_for_click(
    gesture: Rc<Gesture>,
    point: Point,
    button: MouseButton,
    count: u64,
    hit: Hit,
    done: Reply,
) {
    let next = gesture.clone();
    gesture.mouse(
        "mouseMoved",
        point,
        button,
        0,
        false,
        Box::new(move |reply| {
            continue_action(reply, done, |done| {
                let next_step = next.clone();
                next.verify(
                    point,
                    &hit,
                    Box::new(move |result| match result {
                        Ok(hit) => finish_click(next_step, point, button, count, hit, done),
                        Err(error) => done(Err(error)),
                    }),
                );
            });
        }),
    );
}

fn finish_click(
    gesture: Rc<Gesture>,
    point: Point,
    button: MouseButton,
    count: u64,
    hit: Hit,
    done: Reply,
) {
    let next = gesture.clone();
    gesture.mouse("mousePressed", point, button, count, true, Box::new(move |reply| continue_action(reply, done, |done| {
        let release = next.clone();
        next.verify(point, &hit, Box::new(move |matched| match matched {
            Ok(_) => release.mouse("mouseReleased", point, button, count, false, Box::new(move |result| {
                done(result.map(|reply| {
                    if reply["dialogOpen"] == true { reply }
                    else { json!({"success":true,"message":format!("Clicked browser viewport at ({}, {}).", point.x, point.y)}) }
                }));
            })),
            Err(error) => release.cancel(button, error, done),
        }));
    })));
}
