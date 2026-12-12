use super::{
    Json, Reply, cdp,
    frame::{self, Point, PointReply},
    json,
    upload::{self, Page, Transfer},
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

const MAX_MIME_BYTES: usize = 64 * 1024;
const DROP_STEPS: [&str; 3] = ["dragEnter", "dragOver", "drop"];
type CapturedDrag = Rc<RefCell<Option<Result<Json, String>>>>;

thread_local! {
    static CAPTURED_DRAGS: RefCell<BTreeMap<i32, CapturedDrag>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn record_drag(tab: i32, params: &[u8]) {
    let Some(drag) = CAPTURED_DRAGS.with_borrow(|drags| drags.get(&tab).cloned()) else {
        return;
    };
    if drag.borrow().is_some() {
        return;
    }
    drag.replace(Some(page_drag_data(params)));
}

fn page_drag_data(params: &[u8]) -> Result<Json, String> {
    if params.len() > MAX_MIME_BYTES {
        return Err("The page drag exceeded the MIME data budget".into());
    }
    let value: Json =
        serde_json::from_slice(params).map_err(|_| "CEF returned invalid drag data")?;
    let data = &value["data"];
    if !data["files"].is_null() && !data["files"].as_array().is_some_and(Vec::is_empty) {
        return Err("The page drag contained unapproved files".into());
    }
    let items = data["items"]
        .as_array()
        .ok_or("CEF returned no MIME drag items")?;
    let operations = data["dragOperationsMask"]
        .as_i64()
        .and_then(|mask| i32::try_from(mask).ok())
        .ok_or("CEF returned an invalid drag operation mask")?;
    Ok(json!({"items": items, "dragOperationsMask": operations}))
}

pub(super) fn cancel(tab: Option<i32>) {
    let tabs = CAPTURED_DRAGS.with_borrow_mut(|drags| match tab {
        Some(tab) => drags.remove(&tab).map(|_| vec![tab]).unwrap_or_default(),
        None => std::mem::take(drags).into_keys().collect(),
    });
    for tab in tabs {
        cdp(tab, "Input.cancelDragging", json!({}), Box::new(|_| {}));
        cdp(
            tab,
            "Input.setInterceptDrags",
            json!({"enabled":false}),
            Box::new(|_| {}),
        );
    }
}

pub(super) fn snapshot(nodes: &[Json]) -> (String, Vec<i64>, bool) {
    let by_id = nodes
        .iter()
        .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
        .collect();
    let mut lines = Vec::new();
    let mut controls = Vec::new();
    let mut remaining = 16_000;
    for node in nodes {
        let Some(name) = super::search::visible_label(node, &by_id) else {
            continue;
        };
        let role = node["role"]["value"].as_str().unwrap_or_default();
        let index = node["backendDOMNodeId"].as_i64().filter(|index| {
            *index > 0 && !matches!(role, "StaticText" | "RootWebArea")
        });
        let name: String = name
            .chars()
            .map(|ch| {
                if ch.is_control() || matches!(ch, '[' | ']') {
                    ' '
                } else {
                    ch
                }
            })
            .collect();
        let mut line = index.map_or(name.clone(), |index| format!("[{index}] {name}"));
        if role == "option"
            && node["properties"].as_array().into_iter().flatten().any(|property| {
                property["name"] == "selected" && property["value"]["value"] == true
            })
        {
            line.push_str(" [selected]");
        }
        let length = line.chars().count() + 1;
        if lines.len() == 128 || length > remaining {
            return (lines.join("\n"), controls, true);
        }
        remaining -= length;
        lines.push(line);
        controls.extend(index);
    }
    (lines.join("\n"), controls, false)
}

#[test]
fn repeated_text_descendants_do_not_displace_controls_from_the_snapshot() {
    let mut nodes = Vec::new();
    for index in 1..=50 {
        let id = index.to_string();
        nodes.push(json!({"nodeId":id,"role":{"value":"link"},"backendDOMNodeId":index,"name":{"value":"Read"}}));
        nodes.push(json!({"parentId":id,"role":{"value":"StaticText"},"name":{"value":"Read"}}));
        nodes.push(json!({"role":{"value":"InlineTextBox"},"name":{"value":"Read"}}));
    }
    nodes.push(json!({"parentId":"1","role":{"value":"StaticText"},"name":{"value":"Details"}}));
    nodes.push(json!({"nodeId":"hidden","role":{"value":"generic"},"name":{"value":"Status"},"ignored":true}));
    nodes.push(json!({"parentId":"hidden","role":{"value":"StaticText"},"name":{"value":"Status"}}));
    let (text, controls, truncated) = snapshot(&nodes);
    assert!(!truncated);
    assert_eq!(controls, (1..=50).collect::<Vec<_>>());
    assert_eq!(text.lines().count(), 52);
    assert!(text.ends_with("[50] Read\nDetails\nStatus"));
    for _ in 0..77 {
        nodes.push(json!({"role":{"value":"StaticText"},"name":{"value":"Another row"}}));
    }
    assert!(snapshot(&nodes).2);
}

struct DropRequest {
    view: GestureView,
    index: i64,
    data: Json,
}

fn prepare_drop(tab_id: i32, args: &Json, scoped: bool) -> Result<(Page, i64, Json), String> {
    let index = args["index"]
        .as_i64()
        .filter(|index| *index > 0)
        .ok_or("Expected an observed drop target")?;
    let items = args["data"]
        .as_object()
        .ok_or("Expected MIME-typed drop data")?;
    if args["data"].to_string().len() > MAX_MIME_BYTES
        || items
            .iter()
            .any(|(mime, value)| !mime.contains('/') || !value.is_string())
    {
        return Err("Invalid MIME drop data".into());
    }
    let files = args["filePaths"]
        .as_array()
        .ok_or("Expected a list of drop files")?;
    if items.is_empty() && files.is_empty() {
        return Err("Provide file paths or MIME-typed drop data".into());
    }
    let page = match (scoped, files.is_empty()) {
        (true, true) => upload::page(tab_id)?,
        (false, true) => upload::observed_controls(tab_id, &[index])?,
        (true, false) => return Err("A file drop requires Host upload approval".into()),
        (false, false) => {
            let (page, _) = upload::approved_target(tab_id, args, Transfer::Drop)?;
            for file in files {
                upload::absolute_path(file)?;
            }
            page
        }
    };
    let items: Vec<_> = items
        .iter()
        .map(|(mime, data)| json!({"mimeType":mime,"data":data}))
        .collect();
    Ok((
        page,
        index,
        json!({"items":items,"files":files,"dragOperationsMask":1}),
    ))
}

#[derive(Clone)]
enum GestureDocument {
    Main(i64),
    Frame(Rc<frame::Document>),
}

#[derive(Clone)]
struct GestureView {
    tab_id: i32,
    page: Page,
    document: GestureDocument,
}

impl GestureView {
    fn current(&self) -> bool {
        upload::page(self.tab_id).as_ref() == Ok(&self.page)
            && match &self.document {
                GestureDocument::Main(_) => true,
                GestureDocument::Frame(frame) => frame.current(),
            }
    }

    fn locate(&self, index: i64, scroll: bool, done: PointReply) {
        if !self.current() {
            return done(Err("The page or iframe changed during the gesture".into()));
        }
        match &self.document {
            GestureDocument::Main(context) => point(self.tab_id, *context, index, scroll, done),
            GestureDocument::Frame(frame) => {
                frame::control_point(frame.clone(), index, scroll, done)
            }
        }
    }
}

fn point(tab_id: i32, context: i64, index: i64, scroll: bool, done: PointReply) {
    cdp(
        tab_id,
        "DOM.resolveNode",
        json!({"backendNodeId":index,"executionContextId":context}),
        Box::new(move |resolved| {
            let Some(object) = resolved
                .ok()
                .and_then(|value| value["object"]["objectId"].as_str().map(str::to_owned))
            else {
                done(Err("The observed gesture target was replaced".into()));
                return;
            };
            let probe = r#"function (scroll) {
          if (!(this instanceof Element) || !this.isConnected || this.ownerDocument !== document
              || this.closest(':disabled,[aria-disabled=true],[inert]')) return null;
          if (scroll) this.scrollIntoView({block:'nearest', inline:'nearest', behavior:'instant'});
          const r = this.getBoundingClientRect();
          const left = Math.max(0, r.left), right = Math.min(innerWidth, r.right);
          const top = Math.max(0, r.top), bottom = Math.min(innerHeight, r.bottom);
          if (right <= left || bottom <= top) return null;
          const x = (left + right) / 2, y = (top + bottom) / 2;
          const hit = document.elementFromPoint(x, y);
          return hit && this.contains(hit) ? {x,y} : null;
        }"#;
            cdp(
                tab_id,
                "Runtime.callFunctionOn",
                json!({"objectId":object,"functionDeclaration":probe,
            "arguments":[{"value":scroll}],"returnByValue":true}),
                Box::new(move |target| {
                    cdp(
                        tab_id,
                        "Runtime.releaseObject",
                        json!({"objectId":object}),
                        Box::new(|_| {}),
                    );
                    done(target.and_then(|value| {
                let value = &value["result"]["value"];
                match (value["x"].as_f64(), value["y"].as_f64()) {
                    (Some(x), Some(y)) => Ok(Point { x, y }),
                    _ => Err("The gesture target is stale, disabled, outside the viewport, or covered".into()),
                }
            }));
                }),
            );
        }),
    );
}

pub(super) fn drop_payload(tab_id: i32, args: &Json, scoped: bool, done: Reply) {
    let (page, index, data) = match prepare_drop(tab_id, args, scoped) {
        Ok(prepared) => prepared,
        Err(error) => { done(Err(error)); return; }
    };
    let deliver = move |result| match result {
        Ok(document) => dispatch_drop(DropRequest {
            view: GestureView { tab_id, page, document }, index, data,
        }, 0, None, done),
        Err(error) => done(Err(error)),
    };
    if scoped && !args["frame"].is_null() {
        deliver(args["frame"].as_u64().ok_or_else(|| "Expected an observed iframe ID".to_owned())
            .and_then(|id| frame::view(tab_id, id)).map(GestureDocument::Frame));
    } else {
        upload::in_main_world(tab_id, Box::new(move |context| deliver(context.map(GestureDocument::Main))));
    }
}

fn abort_drop(request: DropRequest, previous: Option<Point>, error: String, done: Reply) {
    if let Some(previous) =
        previous.filter(|_| upload::page(request.view.tab_id).as_ref() == Ok(&request.view.page))
    {
        cdp(
            request.view.tab_id,
            "Input.dispatchDragEvent",
            json!({"type":"dragCancel", "x":previous.x, "y":previous.y,
            "data":{"items":[],"dragOperationsMask":0}}),
            Box::new(move |_| done(Err(error))),
        );
    } else {
        done(Err(error));
    }
}

fn dispatch_drop(request: DropRequest, step: usize, previous: Option<Point>, done: Reply) {
    let tab_id = request.view.tab_id;
    request.view.clone().locate(
        request.index,
        step == 0,
        Box::new(move |target| {
            let target = match target {
                Ok(target) if request.view.current() => target,
                Ok(_) => {
                    abort_drop(
                        request,
                        previous,
                        "The page or iframe changed during the drop".into(),
                        done,
                    );
                    return;
                }
                Err(error) => {
                    abort_drop(request, previous, error, done);
                    return;
                }
            };
            cdp(
                tab_id,
                "Input.dispatchDragEvent",
                json!({"type":DROP_STEPS[step],"x":target.x,"y":target.y,"data":request.data}),
                Box::new(move |result| match result {
                    Ok(result) if result["dialogOpen"] == true => done(Ok(result)),
                    Ok(_) if step + 1 == DROP_STEPS.len() => done(Ok(
                        json!({"success":true,"message":"Dropped files or data onto browser control."}),
                    )),
                    Ok(_) => dispatch_drop(request, step + 1, Some(target), done),
                    Err(error) => abort_drop(request, Some(target), error, done),
                }),
            );
        }),
    );
}

pub(super) fn drag_element(tab_id: i32, args: &Json, scoped: bool, done: Reply) {
    let Some((start, end)) = args["startIndex"]
        .as_i64()
        .zip(args["endIndex"].as_i64())
        .filter(|(start, end)| *start > 0 && *end > 0)
    else {
        done(Err("Expected two observed drag targets".into()));
        return;
    };
    let page = if scoped {
        // The task coordinator resolves both versioned refs before issuing lab_act.
        upload::page(tab_id)
    } else {
        upload::observed_controls(tab_id, &[start, end])
    };
    let page = match page {
        Ok(page) => page,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    if scoped && !args["frame"].is_null() {
        let frame = args["frame"]
            .as_u64()
            .ok_or_else(|| "Expected an observed iframe ID".to_string())
            .and_then(|id| frame::view(tab_id, id));
        return match frame {
            Ok(frame) => start_drag(
                GestureView {
                    tab_id,
                    page,
                    document: GestureDocument::Frame(frame),
                },
                start,
                end,
                done,
            ),
            Err(error) => done(Err(error)),
        };
    }
    upload::in_main_world(
        tab_id,
        Box::new(move |context| match context {
            Ok(context) => start_drag(
                GestureView {
                    tab_id,
                    page,
                    document: GestureDocument::Main(context),
                },
                start,
                end,
                done,
            ),
            Err(error) => done(Err(error)),
        }),
    );
}

fn start_drag(view: GestureView, start: i64, end: i64, done: Reply) {
    if !view.current() {
        return done(Err("The page or iframe changed before the drag".into()));
    }
    let tab_id = view.tab_id;
    let capture = Rc::new(RefCell::new(None));
    let busy = CAPTURED_DRAGS.with_borrow_mut(|drags| {
        if let std::collections::btree_map::Entry::Vacant(entry) = drags.entry(tab_id) {
            entry.insert(capture.clone());
            false
        } else {
            true
        }
    });
    if busy {
        done(Err("A browser drag is already running on this tab".into()));
        return;
    }
    let complete: Reply = Box::new({
        let capture = capture.clone();
        move |result| {
            let reset = CAPTURED_DRAGS.with_borrow_mut(|drags| {
                drags
                    .get(&tab_id)
                    .is_some_and(|active| Rc::ptr_eq(active, &capture))
                    && drags.remove(&tab_id).is_some()
            });
            if reset {
                cdp(
                    tab_id,
                    "Input.setInterceptDrags",
                    json!({"enabled":false}),
                    Box::new(move |disabled| {
                        done(result.and_then(|value| disabled.map(|_| value)))
                    }),
                );
            } else {
                done(result);
            }
        }
    });
    let drag = Drag { view, end, capture };
    cdp(
        tab_id,
        "Input.setInterceptDrags",
        json!({"enabled":true}),
        Box::new(move |enabled| match enabled {
            Ok(_) => drag.view.clone().locate(
                start,
                true,
                Box::new(move |start| match start {
                    Ok(start) => begin_pointer_drag(drag, start, complete),
                    Err(error) => complete(Err(error)),
                }),
            ),
            Err(error) => complete(Err(error)),
        }),
    );
}

fn mouse_event(kind: &str, point: Point, down: bool) -> Json {
    let button = if kind == "mouseMoved" && !down {
        "none"
    } else {
        "left"
    };
    json!({"type":kind,"x":point.x,"y":point.y,"button":button,"buttons":u8::from(down),
        "clickCount":u8::from(kind != "mouseMoved")})
}

fn mouse_sequence(view: GestureView, mut events: std::vec::IntoIter<Json>, done: Reply) {
    let Some(event) = events.next() else {
        done(Ok(
            json!({"success":true,"message":"Dragged browser control."}),
        ));
        return;
    };
    if !view.current() {
        done(Err("The page or iframe changed during the drag".into()));
        return;
    }
    cdp(
        view.tab_id,
        "Input.dispatchMouseEvent",
        event,
        Box::new(move |result| match result {
            Ok(result) if result["dialogOpen"] == true => done(Ok(result)),
            Ok(_) => mouse_sequence(view, events, done),
            Err(error) => done(Err(error)),
        }),
    );
}

fn release_failed_drag(view: GestureView, error: String, done: Reply) {
    let GestureView { tab_id, page, .. } = view;
    if upload::page(tab_id).as_ref() != Ok(&page) {
        done(Err(error));
        return;
    }
    cdp(
        tab_id,
        "Input.cancelDragging",
        json!({}),
        Box::new(move |_| {
            if upload::page(tab_id).as_ref() != Ok(&page) {
                done(Err(error));
                return;
            }
            cdp(
                tab_id,
                "Input.dispatchMouseEvent",
                mouse_event("mouseReleased", Point { x: -1.0, y: -1.0 }, false),
                Box::new(move |_| done(Err(error))),
            );
        }),
    );
}

struct Drag {
    view: GestureView,
    end: i64,
    capture: CapturedDrag,
}

fn finish_pointer_drag(drag: Drag, at: Point, done: Reply) {
    let Drag { view, end, capture } = drag;
    let data = capture.take();
    match data {
        Some(Ok(data)) => dispatch_drop(
            DropRequest {
                view,
                index: end,
                data,
            },
            0,
            Some(at),
            done,
        ),
        Some(Err(error)) => release_failed_drag(view, error, done),
        None => mouse_sequence(
            view,
            vec![mouse_event("mouseReleased", at, false)].into_iter(),
            done,
        ),
    }
}

fn move_pointer_drag(drag: Drag, target: Point, done: Reply) {
    if drag.capture.borrow().is_some() {
        finish_pointer_drag(drag, target, done);
        return;
    }
    mouse_sequence(
        drag.view.clone(),
        vec![mouse_event("mouseMoved", target, true)].into_iter(),
        Box::new(move |moved| match moved {
            Ok(value) if value["dialogOpen"] == true => done(Ok(value)),
            Ok(_) => drag.view.clone().locate(
                drag.end,
                false,
                Box::new(move |ready| match ready {
                    Ok(point)
                        if (point.x, point.y) == (target.x, target.y)
                            || drag.capture.borrow().is_some() =>
                    {
                        finish_pointer_drag(drag, point, done)
                    }
                    Ok(_) => release_failed_drag(
                        drag.view,
                        "The drag destination moved before release".into(),
                        done,
                    ),
                    Err(error) => release_failed_drag(drag.view, error, done),
                }),
            ),
            Err(error) => release_failed_drag(drag.view, error, done),
        }),
    );
}

fn begin_pointer_drag(drag: Drag, start: Point, done: Reply) {
    let nudge = Point {
        x: if start.x >= 8.0 {
            start.x - 8.0
        } else {
            start.x + 8.0
        },
        y: start.y,
    };
    let events = vec![
        mouse_event("mouseMoved", start, false),
        mouse_event("mousePressed", start, true),
        mouse_event("mouseMoved", nudge, true),
    ];
    mouse_sequence(
        drag.view.clone(),
        events.into_iter(),
        Box::new(move |result| match result {
            Ok(result) if result["dialogOpen"] == true => done(Ok(result)),
            Ok(_) => drag.view.clone().locate(
                drag.end,
                true,
                Box::new(move |target| match target {
                    Ok(target) => move_pointer_drag(drag, target, done),
                    Err(error) => release_failed_drag(drag.view, error, done),
                }),
            ),
            Err(error) => release_failed_drag(drag.view, error, done),
        }),
    );
}
