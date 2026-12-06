//! Native pointer input through the renderer sessions on an observed iframe path.
use super::{GROUP, Hop, STALE_REF, Scope, World, object_id};
use crate::browser_platform::agent::{click, input, show_feedback};
use serde_json::{Value, json};

const COVERED: &str = "The iframe target moved or is covered. Find it again before acting.";

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Click,
    Hover,
}

impl Kind {
    pub(super) fn for_method(method: &str) -> Option<Self> {
        match method {
            "click_element" => Some(Self::Click),
            "hover_element" => Some(Self::Hover),
            _ => None,
        }
    }

    pub(super) fn method(self) -> &'static str {
        match self {
            Self::Click => "click_element",
            Self::Hover => "hover_element",
        }
    }
}

pub(super) fn observed(scope: &Scope<'_>, leaf: &World, target: &str) -> Result<String, String> {
    let find = include_str!("browser_agent_find.js");
    let command = json!({"method":"resolve_scoped_find","target":target});
    let value = scope.read(leaf.session, "Runtime.evaluate", json!({
        "contextId":leaf.context,"objectGroup":GROUP,"timeout":1000,"expression":format!("{find}({command})"),
    }))?;
    object_id(&value, "object").map_err(|_| STALE_REF.into())
}

type Point = [f64; 2];

fn quad(value: &Value) -> Option<[Point; 4]> {
    let values = value.as_array().filter(|value| value.len() == 8)?;
    let mut result = [[0.0; 2]; 4];
    for (point, pair) in result.iter_mut().zip(values.chunks_exact(2)) {
        for (coordinate, value) in point.iter_mut().zip(pair) {
            *coordinate = value.as_f64().filter(|value| value.is_finite())?;
        }
    }
    Some(result)
}

fn sub([x, y]: Point, [a, b]: Point) -> Point { [x - a, y - b] }
fn cross([x, y]: Point, [a, b]: Point) -> f64 { x * b - y * a }

// The frame's content quad is in the parent renderer viewport. The perspective
// transform maps the child viewport's corners to it, including CSS rotation and scale.
fn project([a, b, c, d]: [Point; 4], [u, v]: Point) -> Option<Point> {
    let edges = [sub(b, a), sub(c, b), sub(d, c), sub(a, d)];
    let orientation = cross(edges[0], edges[1]);
    if orientation == 0.0 || (0..4).any(|i|
        cross(edges[i], edges[(i + 1) % 4]) * orientation <= 0.0) { return None; }
    let bc = sub(b, c);
    let dc = sub(d, c);
    let delta = sub(sub(a, b), dc);
    let denominator = cross(bc, dc);
    let g = cross(delta, dc) / denominator;
    let h = cross(bc, delta) / denominator;
    if [1.0 + g, 1.0 + h, 1.0 + g + h].into_iter().any(|weight| !weight.is_finite() || weight <= 0.0) {
        return None;
    }
    let weight = 1.0 + g * u + h * v;
    Some(std::array::from_fn(|axis|
        (a[axis] * (1.0 - u - v) + b[axis] * (1.0 + g) * u + d[axis] * (1.0 + h) * v) / weight))
}

struct Hit<'a> {
    world: &'a World,
    point: Point,
    viewport: [f64; 4],
    owner: Option<i64>,
}

fn route<'a>(scope: &Scope<'_>, root: &'a World, chain: &'a [Hop], mut point: Point) -> Result<Vec<Hit<'a>>, String> {
    let leaf = &chain.last().ok_or(STALE_REF)?.child;
    let viewport = |session| -> Result<[f64; 4], String> {
        let renderer = std::iter::once(root).chain(chain.iter().map(|hop| &hop.child))
            .find(|world| world.session == session).ok_or(STALE_REF)?;
        let value = scope.read(session, "Runtime.evaluate", json!({
            "contextId":renderer.context,"returnByValue":true,"expression":"[innerWidth, innerHeight, scrollX, scrollY]",
        }))?;
        let number = |axis: usize| value["result"]["value"][axis].as_f64().filter(|value| value.is_finite()).ok_or(COVERED);
        let result = [number(0)?, number(1)?, number(2)?, number(3)?];
        if result[0] < 1.0 || result[1] < 1.0 { return Err(COVERED.into()); }
        Ok(result)
    };
    let mut child_viewport = viewport(leaf.session)?;
    let mut hits = vec![Hit { world: leaf, point, viewport: child_viewport, owner: None }];
    for (index, hop) in chain.iter().enumerate().rev() {
        let parent = if index == 0 { root } else { &chain[index - 1].child };
        if parent.session == hop.child.session { continue; }
        let mapped = [point[0] / child_viewport[0], point[1] / child_viewport[1]];
        if mapped.into_iter().any(|unit| !(0.0..1.0).contains(&unit)) { return Err(COVERED.into()); }
        let model = scope.read(parent.session, "DOM.getBoxModel", json!({"objectId":hop.owner}))?;
        point = project(quad(&model["model"]["content"]).ok_or(COVERED)?, mapped).ok_or(COVERED)?;
        child_viewport = viewport(parent.session)?;
        hits.push(Hit { world: parent, point, viewport: child_viewport, owner: Some(hop.node) });
    }
    Ok(hits)
}

fn check_hit(scope: &Scope<'_>, hit: &Hit<'_>, observed: &str) -> Result<(), String> {
    let [width, height, scroll_x, scroll_y] = hit.viewport;
    let [x, y] = hit.point;
    if !(0.0..width).contains(&x) || !(0.0..height).contains(&y) {
        return Err(COVERED.into());
    }
    // Quad and input coordinates are viewport-relative. DOM hit tests are document-relative.
    let [x, y] = [x + scroll_x, y + scroll_y];
    if [x, y].into_iter().any(|value| !(f64::from(i32::MIN)..f64::from(i32::MAX)).contains(&value)) {
        return Err(COVERED.into());
    }
    let mut nodes = Vec::new();
    // DOM hit tests accept integer coordinates. Check each neighboring pixel of the input point.
    for x in x.floor() as i64..=x.ceil() as i64 {
        for y in y.floor() as i64..=y.ceil() as i64 {
            let location = scope.read(hit.world.session, "DOM.getNodeForLocation", json!({"x":x,"y":y,"includeUserAgentShadowDOM":false}))
                .map_err(|error| if error.contains("No node found at given location") || error.contains("0x80070057") {
                    COVERED.into()
                } else { error })?;
            if location["frameId"] != hit.world.frame.id { return Err(COVERED.into()); }
            let node = location["backendNodeId"].as_i64().filter(|node| *node > 0).ok_or(COVERED)?;
            if let Some(owner) = hit.owner {
                if node != owner { return Err(COVERED.into()); }
            } else if !nodes.contains(&node) { nodes.push(node); }
        }
    }
    for node in nodes {
        let resolved = scope.read(hit.world.session, "DOM.resolveNode", json!({
            "backendNodeId":node,"executionContextId":hit.world.context,"objectGroup":GROUP,
        }))?;
        let node = resolved.pointer("/object/objectId").and_then(Value::as_str).ok_or(COVERED)?;
        let verdict = scope.read(hit.world.session, "Runtime.callFunctionOn", json!({
            "objectId":observed,"functionDeclaration":include_str!("browser_agent_frame_pointer.js"),
            "arguments":[{"objectId":node}],"returnByValue":true,
        }))?;
        match verdict.pointer("/result/value") {
            Some(Value::Null) => {}
            Some(Value::String(error)) => return Err(error.clone()),
            _ => return Err(STALE_REF.into()),
        }
    }
    Ok(())
}

pub(super) fn perform(
    scope: &Scope<'_>, root: &World, chain: &[Hop], selectors: &[String], kind: Kind, observed: &str,
) -> Result<Value, String> {
    let leaf = &chain.last().ok_or(STALE_REF)?.child;
    let resolved = scope.read(leaf.session, "Runtime.callFunctionOn", json!({
        "objectId":observed,"objectGroup":GROUP,
        "functionDeclaration":"function () { return this.current(true) ? this.element : null }",
    }))?;
    let element = object_id(&resolved, "node").map_err(|_| STALE_REF)?;
    for (parent, hop) in std::iter::once(root).chain(chain.iter().map(|hop| &hop.child)).zip(chain) {
        if parent.session != hop.child.session {
            scope.read(parent.session, "DOM.scrollIntoViewIfNeeded", json!({"objectId":hop.owner}))?;
        }
    }
    scope.read(leaf.session, "DOM.scrollIntoViewIfNeeded", json!({"objectId":element}))?;
    scope.validate(root, chain, selectors, false)?;
    let quads = scope.read(leaf.session, "DOM.getContentQuads", json!({"objectId":element}))?;
    let validate_hits = |hits: &[Hit<'_>]| -> Result<(), String> {
        for hit in hits.iter().rev() { check_hit(scope, hit, observed)?; }
        Ok(())
    };
    let mut selected = None;
    for vertices in quads["quads"].as_array().into_iter().flatten().take(8).filter_map(quad) {
        let local = std::array::from_fn(|axis| vertices.iter().map(|point| point[axis]).sum::<f64>() / 4.0);
        match route(scope, root, chain, local).and_then(|hits| {
            validate_hits(&hits)?;
            Ok(hits.last().ok_or(COVERED)?.point)
        }) {
            Ok(point) => { selected = Some((local, point)); break; }
            Err(error) if error == COVERED => {}
            Err(error) => return Err(error),
        }
    }
    let (local, [x, y]) = selected.ok_or(COVERED)?;
    let check = || {
        scope.validate(root, chain, selectors, false)?;
        let hits = route(scope, root, chain, local)?;
        if hits.last().ok_or(COVERED)?.point != [x, y] { return Err(COVERED.into()); }
        validate_hits(&hits)?;
        scope.check()
    };
    let point = json!({"success":true,"x":x,"y":y});
    let result = match kind {
        Kind::Click => click::dispatch(scope.page, scope.browser, &point, check)?,
        Kind::Hover => { check()?; input::hover(scope.browser, point, &scope.page.signals)? }
    };
    if result["success"] == true && scope.check().is_ok() {
        let kind = match kind { Kind::Click => "click", Kind::Hover => "hover" };
        show_feedback(scope.browser, &scope.page.signals, root.context, json!({"kind":kind,"x":x,"y":y}));
    }
    Ok(result)
}
