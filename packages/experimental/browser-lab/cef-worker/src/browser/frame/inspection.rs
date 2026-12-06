//! Builds explicit Browser snapshots and search results from authorized AX trees.

use super::{
    Document, EXPIRED, Json, MAX_AX_NODES, RemoteObject, Reply, SELECT_CONTROL, Target, document,
    input, is_iframe_role, json, main_document, next_view_id, upload,
};
use crate::browser::{navigation, regex_matcher, search::Search, tab_inventory};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

const MAX_FRAMES: usize = 16;
const MAX_FRAME_DEPTH: usize = 8;
const MAX_AX_DEPTH: usize = 48;
const MAX_ROWS: usize = 4_000;
const MAX_OUTPUT_ROWS: usize = 128;
const MAX_OUTPUT_BYTES: usize = 16_000;
const MAX_VALUE_CHECKS: usize = 64;

struct Published {
    revision: u64,
    main: BTreeMap<u64, i64>,
    frames: BTreeMap<u64, (Rc<Document>, BTreeSet<i64>)>,
}

thread_local! {
    static PUBLISHED: RefCell<BTreeMap<i32, Published>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn clear(tab: i32) {
    PUBLISHED.with_borrow_mut(|all| {
        all.remove(&tab);
    });
}

pub(super) fn main_node_for_ref(tab: i32, reference: u64) -> Result<i64, String> {
    PUBLISHED
        .with_borrow(|all| {
            all.get(&tab)
                .filter(|found| document(tab) == Some(found.revision))?
                .main
                .get(&reference)
                .copied()
        })
        .ok_or_else(|| "Browser element reference expired. Observe the page again.".into())
}

pub(in crate::browser) fn view_for_ref(
    tab: i32,
    view: u64,
    node: i64,
) -> Result<Rc<Document>, String> {
    let page = PUBLISHED.with_borrow(|all| {
        let found = all
            .get(&tab)
            .filter(|found| document(tab) == Some(found.revision))?;
        let (page, nodes) = found.frames.get(&view)?;
        nodes.contains(&node).then(|| page.clone())
    });
    page.filter(|page| page.current())
        .ok_or_else(|| EXPIRED.into())
}

enum Output {
    Snapshot(Json),
    Find(Search),
}

pub(in crate::browser) fn snapshot(tab: i32, args: &Json, metadata: Json, done: Reply) {
    let options = (|| {
        let depth = if args["depth"].is_null() {
            None
        } else {
            Some(
                args["depth"]
                    .as_u64()
                    .ok_or("Snapshot depth must be a non-negative integer")?,
            )
        };
        let boxes = if args["boxes"].is_null() {
            false
        } else {
            args["boxes"]
                .as_bool()
                .ok_or("Snapshot boxes must be a boolean")?
        };
        let target = if args["target"].is_null() {
            None
        } else {
            Some(Target::parse(tab, &json!({"target":args["target"]}))?)
        };
        Ok((depth, boxes, target))
    })();
    match options {
        Ok((depth, boxes, target)) => {
            start(tab, Output::Snapshot(metadata), target, depth, boxes, done)
        }
        Err(error) => done(Err(error)),
    }
}

pub(in crate::browser) fn find(tab: i32, args: &Json, done: Reply) {
    let query = args["text"].as_str().or_else(|| args["query"].as_str());
    let regex = args["regex"].as_str();
    match Search::parse(query, regex) {
        Ok(search) => start(tab, Output::Find(search), None, None, false, done),
        Err(error) => done(Err(error)),
    }
}

struct Capture {
    tab: i32,
    revision: u64,
    url: String,
    max_depth: usize,
    depth_limited: bool,
    boxes: bool,
    frames: usize,
    value_checks: usize,
    truncated: bool,
    unavailable_frames: bool,
    pending: Vec<Row>,
    rows: Vec<Row>,
    output: Output,
    done: Reply,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Root,
    Target,
    Iframe,
}

struct Row {
    page: Rc<Document>,
    scope: Option<u64>,
    main_ref: Option<u64>,
    depth: usize,
    frame_depth: usize,
    node: Option<i64>,
    iframe: bool,
    label: String,
    value: Option<String>,
    bounds: Option<String>,
}

fn start(
    tab: i32,
    output: Output,
    target: Option<Target>,
    depth: Option<u64>,
    boxes: bool,
    done: Reply,
) {
    let prepared = (|| {
        let revision = document(tab).ok_or(EXPIRED)?;
        let page = if let Some(Target::Observed(node)) = &target {
            upload::observed_controls(tab, &[*node])?
        } else {
            upload::page(tab)?
        };
        Ok((revision, page))
    })();
    let (revision, page): (_, upload::Page) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let capture = Capture {
        tab,
        revision,
        url: page.url().to_owned(),
        boxes,
        frames: 0,
        value_checks: 0,
        max_depth: depth
            .unwrap_or(MAX_AX_DEPTH as u64)
            .min(MAX_AX_DEPTH as u64) as usize,
        depth_limited: depth.is_some_and(|depth| depth <= MAX_AX_DEPTH as u64),
        truncated: false,
        unavailable_frames: false,
        pending: Vec::new(),
        rows: Vec::new(),
        output,
        done,
    };
    if let Some(Target::Framed { view, node }) = target {
        match view_for_ref(tab, view, node) {
            Ok(frame) => capture.resolve(frame, node),
            Err(error) => (capture.done)(Err(error)),
        }
        return;
    }
    main_document(
        tab,
        page,
        Box::new(move |result| {
            let frame = match result {
                Ok(frame) => frame,
                Err(error) => {
                    (capture.done)(Err(error));
                    return;
                }
            };
            match target {
                None => capture.read(frame, None, 0, 0, false),
                Some(Target::Observed(node)) => capture.resolve(frame, node),
                Some(Target::Css { frames, selector }) => frame.walk(
                    frames.into_iter(),
                    revision,
                    Box::new(move |result| match result {
                        Ok(frame) => capture.select(frame, selector),
                        Err(error) => (capture.done)(Err(error)),
                    }),
                ),
                _ => (capture.done)(Err(
                    "Expected a Browser snapshot reference or CSS selector".into()
                )),
            }
        }),
    );
}

impl Capture {
    fn current(&self) -> bool {
        document(self.tab) == Some(self.revision)
            && upload::page(self.tab).is_ok_and(|page| {
                page.url() == self.url && !navigation::browse_blocked(page.origin())
            })
    }

    fn resolve(self, frame: Rc<Document>, node: i64) {
        let selected = frame.clone();
        frame.resolve_node(
            node,
            Box::new(move |result| match result {
                Ok(target) => self.read(selected, Some(target), 0, 0, false),
                Err(error) => (self.done)(Err(error)),
            }),
        );
    }

    fn select(self, frame: Rc<Document>, selector: String) {
        let selected = frame.clone();
        let args = json!({"arguments":[{"value":selector},{"value":frame.url}]});
        frame.call_selector(&selector, SELECT_CONTROL, args,
            Box::new(move |reply| {
                let reply = match reply {
                    Ok(reply) => reply,
                    Err(error) => return (self.done)(Err(error)),
                };
                let target = RemoteObject::from_reply(selected.channel.clone(), &reply);
                if let Some(target) = target { self.read(selected, Some(target), 0, 0, false); }
                else { (self.done)(Err("Expected one live control matching the CSS selector".into())); }
            }));
    }

    fn read(
        self,
        frame: Rc<Document>,
        target: Option<RemoteObject>,
        depth: usize,
        frame_depth: usize,
        nested: bool,
    ) {
        let selected = frame.clone();
        frame.confirm(Box::new(move |current| {
            if let Err(error) = current {
                self.unavailable(nested, error);
                return;
            }
            if !self.current() {
                (self.done)(Err(EXPIRED.into()));
                return;
            }
            let (method, args) = if let Some(target) = &target {
                ("Accessibility.queryAXTree", json!({"objectId":target.id()}))
            } else {
                let id = selected
                    .embedder
                    .as_ref()
                    .map(|owner| owner.frame_id.as_str());
                (
                    "Accessibility.getFullAXTree",
                    id.map_or_else(|| json!({}), |id| json!({"frameId":id})),
                )
            };
            let checked = selected.clone();
            selected.channel.send(
                method,
                args,
                Box::new(move |reply| {
                    let scoped = target.is_some();
                    drop(target);
                    let selected = checked.clone();
                    let reply = reply.map_err(|error| {
                        format!("CEF could not read the accessibility tree ({method}): {error}")
                    });
                    checked.confirm(Box::new(move |current| match current.and(reply) {
                        Ok(reply) => {
                            self.add_rows(selected, reply, scoped, depth, frame_depth, nested)
                        }
                        Err(error) => self.unavailable(nested, error),
                    }));
                }),
            );
        }));
    }

    fn add_rows(
        mut self,
        page: Rc<Document>,
        reply: Json,
        scoped: bool,
        depth: usize,
        frame_depth: usize,
        nested: bool,
    ) {
        let Some(nodes) = reply["nodes"].as_array().filter(|nodes| !nodes.is_empty()) else {
            self.unavailable(
                nested,
                "CEF returned no accessibility tree for the Browser target".into(),
            );
            return;
        };
        let scope = if nested {
            Scope::Iframe
        } else if scoped {
            Scope::Target
        } else {
            Scope::Root
        };
        let (lines, truncated) = self.project_rows(nodes, page, depth, frame_depth, scope);
        self.pending.extend(lines.into_iter().rev());
        self.truncated |= truncated;
        self.advance();
    }

    fn unavailable(mut self, nested: bool, error: String) {
        if nested {
            self.unavailable_frames = true;
            self.advance();
        } else {
            (self.done)(Err(error));
        }
    }

    fn advance(mut self) {
        if !self.current() {
            (self.done)(Err(EXPIRED.into()));
            return;
        }
        while let Some(row) = self.pending.pop() {
            if let Some(node) = row.node.filter(|_| row.iframe) {
                self.frame(row, node);
                return;
            }
            if let (Some(node), Some(_)) = (row.node, &row.value)
                && self.value_checks < MAX_VALUE_CHECKS
            {
                self.value_checks += 1;
                self.value(row, node);
                return;
            }
            self.rows.push(row.without_value());
        }
        self.output_rows();
    }

    fn frame(mut self, mut row: Row, node: i64) {
        let doc = row.page.clone();
        doc.clone().iframe_origin(
            node,
            Box::new(move |hint| {
                let (depth, frame_depth) = (row.depth + 1, row.frame_depth + 1);
                if depth > self.max_depth
                    || frame_depth > MAX_FRAME_DEPTH
                    || self.frames == MAX_FRAMES
                {
                    if depth <= self.max_depth || !self.depth_limited {
                        self.truncated = true;
                    }
                    row.add_origin(hint.as_deref());
                    self.rows.push(row);
                    self.advance();
                    return;
                }
                self.frames += 1;
                doc.child_node(
                    node,
                    false,
                    Box::new(move |result| match result {
                        Ok(next) => {
                            row.add_origin(next.origins.last().map(String::as_str));
                            self.rows.push(row);
                            self.read(next, None, depth, frame_depth, true);
                        }
                        Err(_) => {
                            self.unavailable_frames = true;
                            row.add_origin(hint.as_deref());
                            row.label.push_str(" [contents unavailable]");
                            self.rows.push(row);
                            self.advance();
                        }
                    }),
                );
            }),
        );
    }

    fn value(mut self, mut row: Row, node: i64) {
        let channel = row.page.channel.clone();
        channel.send(
            "DOM.describeNode",
            json!({"backendNodeId":node}),
            Box::new(move |result| {
                if let (Ok(reply), Some(value)) = (result, row.value.take()) {
                    let node = &reply["node"];
                    if node["backendNodeId"].as_i64().is_some() {
                        let redacted = node["nodeName"] == "INPUT"
                            && node["attributes"].as_array().is_some_and(|attrs| {
                                attrs.chunks_exact(2).any(|pair| {
                                    pair[0] == "type"
                                        && pair[1]
                                            .as_str()
                                            .is_some_and(|ty| ty.eq_ignore_ascii_case("password"))
                                })
                            });
                        row.label.push_str(": ");
                        if redacted {
                            row.label.push_str("[redacted]");
                        } else {
                            row.label.push_str(&quoted(&value));
                        }
                    }
                }
                self.rows.push(row.without_value());
                self.advance();
            }),
        );
    }

    fn output_rows(self) {
        match &self.output {
            Output::Find(Search::Text(wanted)) => {
                let matches = self
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(index, row)| {
                        row.line().to_lowercase().contains(wanted).then_some(index)
                    })
                    .collect();
                self.matched(Some(matches));
            }
            Output::Find(Search::Regex(pattern)) => {
                let pattern = pattern.clone();
                let subjects = self
                    .rows
                    .iter()
                    .map(|row| {
                        let mut line = row.line();
                        line.pop();
                        line
                    })
                    .collect();
                regex_matcher::evaluate(
                    self.tab,
                    &pattern,
                    subjects,
                    Box::new(move |result| match result {
                        Ok(matches) => self.matched(Some(matches)),
                        Err(error) => (self.done)(Err(error)),
                    }),
                );
            }
            Output::Snapshot(_) => self.matched(None),
        }
    }

    fn matched(mut self, matches: Option<Vec<usize>>) {
        let hits = matches.as_ref().map(Vec::len);
        if let Some(matches) = matches {
            let mut keep = BTreeSet::new();
            for &index in &matches {
                let depth = self.rows[index].depth;
                keep.insert(index);
                keep.extend(
                    (index + 1..self.rows.len())
                        .take_while(|&child| self.rows[child].depth > depth),
                );
                let mut indent = depth;
                for ancestor in (0..index).rev() {
                    if self.rows[ancestor].depth >= indent {
                        continue;
                    }
                    indent = self.rows[ancestor].depth;
                    if self.rows[ancestor].iframe {
                        keep.insert(ancestor);
                        break;
                    }
                }
            }
            self.rows = self
                .rows
                .into_iter()
                .enumerate()
                .filter_map(|(index, row)| keep.contains(&index).then_some(row))
                .collect();
        }
        self.truncated |= self.rows.len() > MAX_OUTPUT_ROWS;
        self.rows.truncate(MAX_OUTPUT_ROWS);
        self.add_bounds(0, hits);
    }

    fn add_bounds(mut self, mut index: usize, hits: Option<usize>) {
        if self.boxes {
            while let Some(row) = self.rows.get(index) {
                let at = index;
                index += 1;
                if let Some(node) = row.node {
                    input::bounds(
                        row.page.clone(),
                        node,
                        Box::new(move |bounds| {
                            self.rows[at].bounds = bounds;
                            self.add_bounds(index, hits);
                        }),
                    );
                    return;
                }
            }
        }
        self.finish(hits);
    }

    fn finish(mut self, hits: Option<usize>) {
        if !self.current() {
            (self.done)(Err(EXPIRED.into()));
            return;
        }
        let mut out = String::new();
        let mut main = BTreeMap::new();
        let mut refs = BTreeMap::<u64, (Rc<Document>, BTreeSet<i64>)>::new();
        let mut checked = BTreeSet::new();
        for row in self.rows {
            if checked.insert(row.scope) && !row.page.current() {
                (self.done)(Err(EXPIRED.into()));
                return;
            }
            let line = row.line();
            if out.len() + line.len() > MAX_OUTPUT_BYTES {
                self.truncated = true;
                break;
            }
            out.push_str(&line);
            if let Some(node) = row.node {
                if let Some(scope) = row.scope {
                    refs.entry(scope)
                        .or_insert_with(|| (row.page, BTreeSet::new()))
                        .1
                        .insert(node);
                } else if let Some(reference) = row.main_ref {
                    main.insert(reference, node);
                }
            }
        }
        let metadata = json!({"document": self.revision, "url": self.url});
        upload::remember_controls(self.tab, &metadata, main.values().copied().collect());
        PUBLISHED.with_borrow_mut(|all| {
            all.insert(
                self.tab,
                Published {
                    revision: self.revision,
                    main,
                    frames: refs,
                },
            );
        });
        if self.truncated {
            out.push_str("(Browser observation truncated.)\n");
        }
        if self.unavailable_frames {
            out.push_str("(Some iframe contents were unavailable.)\n");
        }
        let result = match self.output {
            Output::Snapshot(mut state) => {
                let mut current_tabs = tab_inventory(false);
                for key in ["tabs", "activeTabId", "agentTabId"] {
                    state[key] = current_tabs[key].take();
                }
                state["content"] = json!(out.trim_end());
                state["truncated"] = json!(self.truncated);
                state
            }
            Output::Find(_) => {
                let hits = hits.unwrap_or(0);
                let message = if hits > 0 {
                    format!("Found {hits} matching nodes:\n{}", out.trim_end())
                } else if self.truncated || self.unavailable_frames {
                    format!(
                        "No matching accessibility nodes in the captured data.\n{}",
                        out.trim_end()
                    )
                } else {
                    "No matching accessibility nodes.".into()
                };
                json!({"success": hits > 0, "message":message})
            }
        };
        (self.done)(Ok(result));
    }
}

impl Row {
    fn line(&self) -> String {
        let reference = match (self.node, self.scope, self.main_ref) {
            (Some(node), Some(scope), _) => format!(" [ref=f{scope}e{node}]"),
            (_, _, Some(reference)) => format!(" [ref=e{reference}]"),
            _ => String::new(),
        };
        format!(
            "{}- {}{}{}\n",
            "  ".repeat(self.depth),
            self.label,
            reference,
            self.bounds.as_deref().unwrap_or("")
        )
    }
    fn without_value(mut self) -> Self {
        self.value = None;
        self
    }
    fn add_origin(&mut self, origin: Option<&str>) {
        if let Some(origin) = origin {
            self.label.push_str(&format!(" ({origin})"));
        }
    }
}

impl Capture {
    fn project_rows(
        &self,
        nodes: &[Json],
        page: Rc<Document>,
        start: usize,
        frame_depth: usize,
        mode: Scope,
    ) -> (Vec<Row>, bool) {
        let scope = page.embedder.is_some().then(next_view_id);
        let limit = MAX_ROWS.saturating_sub(self.rows.len() + self.pending.len());
        let by_id: BTreeMap<_, _> = nodes
            .iter()
            .take(MAX_AX_NODES)
            .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
            .collect();
        let mut visited = BTreeSet::new();
        let mut pending = vec![(&nodes[0], start, None, true)];
        let mut rows = Vec::new();
        let mut truncated = nodes.len() > MAX_AX_NODES;
        while let Some((node, depth, parent_name, first)) = pending.pop() {
            if !node["nodeId"].as_str().is_some_and(|id| visited.insert(id)) {
                continue;
            }
            if depth > self.max_depth {
                if !self.depth_limited {
                    truncated = true;
                }
                continue;
            }
            let kind = node["role"]["value"].as_str().unwrap_or("generic");
            let name = node["name"]["value"].as_str().unwrap_or("");
            let iframe = is_iframe_role(kind);
            let render = first && mode == Scope::Target
                || (node["ignored"] != true
                    && kind != "InlineTextBox"
                    && !(mode == Scope::Iframe && first)
                    && !(kind == "StaticText" && parent_name == Some(name))
                    && !(matches!(kind, "none" | "generic") && name.is_empty()));
            let following = if render { depth + 1 } else { depth };
            if let Some(children) = node["childIds"].as_array() {
                pending.extend(children.iter().rev().filter_map(|child| {
                    Some((
                        *by_id.get(child.as_str()?)?,
                        following,
                        if render { Some(name) } else { parent_name },
                        false,
                    ))
                }));
            }
            if !render {
                continue;
            }
            if rows.len() == limit {
                truncated = true;
                break;
            }
            let role = match kind {
                "RootWebArea" => "document",
                "StaticText" => "text",
                "Iframe" | "IframePresentational" => "iframe",
                "none" | "generic" => "element",
                role => role,
            };
            let mut label = role.to_lowercase();
            if !name.is_empty() {
                label.push(' ');
                label.push_str(&quoted(name));
            }
            properties(node, &mut label);
            let id = (!matches!(kind, "RootWebArea" | "StaticText" | "InlineTextBox")
                || first && mode == Scope::Target)
                .then(|| node["backendDOMNodeId"].as_i64())
                .flatten()
                .filter(|id| *id > 0);
            let value = node["value"]["value"]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(|value| value.chars().take(320).collect());
            rows.push(Row {
                page: page.clone(),
                scope,
                main_ref: (scope.is_none() && id.is_some()).then(next_view_id),
                depth,
                frame_depth,
                node: id,
                iframe,
                label,
                value,
                bounds: None,
            });
        }
        (rows, truncated)
    }
}

fn quoted(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .take(320)
        .map(|character| {
            if character.is_control() || matches!(character, '[' | ']') {
                ' '
            } else {
                character
            }
        })
        .collect();
    json!(cleaned.trim()).to_string()
}

fn properties(node: &Json, line: &mut String) {
    let Some(items) = node["properties"].as_array() else {
        return;
    };
    for item in items {
        let name = item["name"].as_str().unwrap_or("");
        let value = &item["value"]["value"];
        match (name, value.as_bool(), value.as_str()) {
            (
                "expanded" | "disabled" | "focused" | "selected" | "required" | "readonly",
                Some(true),
                _,
            ) => {
                line.push_str(&format!(" [{name}]"));
            }
            ("expanded", Some(false), _) => line.push_str(" [collapsed]"),
            ("checked", _, Some("true")) => line.push_str(" [checked]"),
            ("checked", _, Some("mixed")) => line.push_str(" [checked=mixed]"),
            _ => {}
        }
    }
}
