//! Waits for one assigned tab to expose settled accessibility content.

use super::{
    Json, MAX_AX_NODES, Reply, STATE, browser_for, cdp, complete_compact_observation, dialog,
    frame, get_tree, http_url, json, navigation, observe, observed_metadata,
};
use cef::rc::Rc;
use cef::{
    Browser, CefString, ImplBrowser, ImplFrame, ImplTask, Task, ThreadId, WrapTask,
    post_delayed_task, wrap_task,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

const DEFAULT_TIMEOUT_MS: u64 = 45_000;
const MAX_TIMEOUT_MS: u64 = 59_000;
const POLL_MS: i64 = 250;
const QUIET_PERIOD: Duration = Duration::from_millis(500);
const RELEASED: &str = "The Browser no longer owns this observation";
pub(super) const BUSY_REGION: &str = ":is(html,body,main,[role=main],[aria-live],[role=status],[role=alert])[aria-busy=true i]:not([hidden],[hidden] *,[aria-hidden=true i],[aria-hidden=true i] *)";

#[derive(Eq, PartialEq)]
struct Stamp {
    revision: u64,
    url: String,
    digest: u64,
}

struct Read {
    tab: i32,
    call: Option<u64>,
    output: Output,
    candidate: Option<(Stamp, Instant)>,
    done: Reply,
}

#[derive(Clone)]
enum Output {
    Compact,
    Snapshot(Json),
    PageAgent,
}

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(0) };
    static TIMEOUT: Cell<u64> = const { Cell::new(DEFAULT_TIMEOUT_MS) };
    static READS: RefCell<BTreeMap<u64, Read>> = const { RefCell::new(BTreeMap::new()) };
    static SETTLED: RefCell<BTreeMap<i32, Stamp>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn configure(timeout: Option<u64>) {
    TIMEOUT.set(
        timeout
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(1, MAX_TIMEOUT_MS),
    );
}

pub(super) fn start(tab: i32, call: Option<u64>, options: Option<Json>, done: Reply) {
    start_read(
        tab,
        call,
        options.map_or(Output::Compact, Output::Snapshot),
        done,
    );
}

pub(super) fn start_page_agent(tab: i32, done: Reply) {
    start_read(tab, None, Output::PageAgent, done);
}

fn start_read(tab: i32, call: Option<u64>, output: Output, done: Reply) {
    let id = NEXT.get() + 1;
    NEXT.set(id);
    READS.with_borrow_mut(|reads| {
        reads.insert(
            id,
            Read {
                tab,
                call,
                output,
                candidate: None,
                done,
            },
        )
    });
    if schedule(id, true, TIMEOUT.get() as i64) {
        poll(id);
    }
}

pub(super) fn active(id: u64) -> bool {
    READS.with_borrow(|reads| reads.contains_key(&id))
}

pub(super) fn current(id: u64, output: &Json) -> bool {
    READS
        .with_borrow(|reads| reads.get(&id).map(|read| read.tab))
        .and_then(|tab| source(tab).ok())
        .is_some_and(|page| {
            !page.loading && output["document"] == page.revision && output["url"] == page.url
        })
}

pub(super) fn cancel_tab(tab: Option<i32>, reason: &str) {
    SETTLED.with_borrow_mut(|settled| settled.retain(|id, _| tab.is_some_and(|tab| tab != *id)));
    cancel(|read| tab.is_none_or(|tab| read.tab == tab), reason);
}

pub(super) fn cancel_call(call: u64) {
    cancel(
        |read| read.call == Some(call),
        "The Browser observation was cancelled",
    );
}

fn cancel(matches: impl Fn(&Read) -> bool, reason: &str) {
    let ids = READS.with_borrow(|reads| {
        reads
            .iter()
            .filter(|(_, read)| matches(read))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
    });
    for id in ids {
        finish(id, Err(reason.into()));
    }
}

fn finish(id: u64, result: Result<Json, String>) {
    if let Some(read) = READS.with_borrow_mut(|reads| reads.remove(&id)) {
        (read.done)(result);
    }
}

struct Source {
    browser: Browser,
    url: String,
    revision: u64,
    loading: bool,
}

fn source(tab: i32) -> Result<Source, String> {
    let (revision, navigating) = STATE
        .with_borrow(|state| {
            let control = state
                .tabs
                .get(&tab)
                .filter(|_| !state.closing && state.agent_tab == Some(tab))?;
            Some((control.document, control.navigation.is_some()))
        })
        .ok_or(RELEASED)?;
    let browser = browser_for(tab).ok_or(RELEASED)?;
    let frame = browser.main_frame().ok_or("CEF frame is unavailable")?;
    let url = CefString::from(&frame.url()).to_string();
    if http_url(&url)
        .is_some_and(|url| navigation::browse_blocked(&url.origin().ascii_serialization()))
    {
        return Err("The user blocked agent access to this site".into());
    }
    let loading = navigating || browser.is_loading() != 0;
    Ok(Source {
        browser,
        url,
        revision,
        loading,
    })
}

fn poll(id: u64) {
    let Some(tab) = READS.with_borrow(|reads| reads.get(&id).map(|read| read.tab)) else {
        return;
    };
    let page = match source(tab) {
        Ok(page) => page,
        Err(error) => return finish(id, Err(error)),
    };
    if let Some(observation) = dialog::observation(tab, &page.url, false) {
        return finish(id, Ok(observation));
    }
    if page.loading {
        return retry(id);
    }
    if page.url == "about:blank" {
        observe(
            page.browser,
            false,
            true,
            Box::new(move |result| finish(id, result)),
        );
        return;
    }
    get_tree(tab, Box::new(move |result| sample(id, tab, page, result)));
}

fn sample(id: u64, tab: i32, observed: Source, result: Result<Json, String>) {
    if !active(id) {
        return;
    }
    let page = match source(tab) {
        Ok(page) => page,
        Err(error) => return finish(id, Err(error)),
    };
    if let Some(dialog) = dialog::observation(tab, &page.url, false) {
        return finish(id, Ok(dialog));
    }
    if page.loading || observed.revision != page.revision || observed.url != page.url {
        return retry(id);
    }
    let nodes = match result {
        Ok(mut value) => match value["nodes"].take() {
            Json::Array(nodes) => nodes,
            _ => return finish(id, Err("CEF returned no accessibility tree".into())),
        },
        Err(error) => return finish(id, Err(error)),
    };
    let includes_frames = READS.with_borrow(|reads| {
        reads
            .get(&id)
            .is_some_and(|read| !matches!(read.output, Output::Compact))
    });
    let Some(digest) = digest(&nodes, includes_frames) else {
        return retry(id);
    };
    let stamp = Stamp {
        revision: page.revision,
        url: page.url,
        digest,
    };
    let known = SETTLED.with_borrow(|settled| settled.get(&tab) == Some(&stamp));
    let selection = READS.with_borrow_mut(|reads| {
        let read = reads.get_mut(&id)?;
        let quiet = read.candidate.as_ref().is_some_and(|(candidate, since)| {
            candidate == &stamp && since.elapsed() >= QUIET_PERIOD
        });
        if known || quiet {
            return Some((stamp, read.output.clone()));
        }
        if read
            .candidate
            .as_ref()
            .is_none_or(|(candidate, _)| candidate != &stamp)
        {
            read.candidate = Some((stamp, Instant::now()));
        }
        None
    });
    let Some((stamp, output)) = selection else {
        schedule(id, false, POLL_MS);
        return;
    };
    inspect_busy(
        tab,
        move || active(id),
        Box::new(move |result| {
            if !active(id) {
                return;
            }
            match source(tab) {
                Ok(page)
                    if page.revision == stamp.revision
                        && page.url == stamp.url
                        && !page.loading =>
                {
                    match result {
                        Ok(false) => complete(id, tab, stamp, output, nodes),
                        Ok(true) => retry(id),
                        Err(error) => finish(id, Err(error)),
                    }
                }
                Ok(_) => retry(id),
                Err(error) => finish(id, Err(error)),
            }
        }),
    );
}

pub(super) fn inspect_busy(
    tab: i32,
    current: impl Fn() -> bool + 'static,
    done: Box<dyn FnOnce(Result<bool, String>)>,
) {
    cdp(
        tab,
        "DOM.getDocument",
        json!({"depth":0}),
        Box::new(move |result| {
            if !current() {
                return done(Err("The document changed during observation".into()));
            }
            let root = result.and_then(|result| {
                result["root"]["nodeId"]
                    .as_i64()
                    .ok_or_else(|| "CEF returned no document root".into())
            });
            match root {
                Ok(root) => cdp(
                    tab,
                    "DOM.querySelector",
                    json!({"nodeId":root,"selector":BUSY_REGION}),
                    Box::new(move |result| {
                        if !current() {
                            return done(Err("The document changed during observation".into()));
                        }
                        done(
                            result.map(|result| result["nodeId"].as_i64().is_some_and(|id| id > 0)),
                        );
                    }),
                ),
                Err(error) => done(Err(error)),
            }
        }),
    );
}

pub(super) fn has_accessible_content(nodes: &[Json]) -> bool {
    nodes.iter().take(MAX_AX_NODES).any(|node| {
        if node["ignored"] == true {
            return false;
        }
        let role = node["role"]["value"].as_str().unwrap_or_default();
        (role != "RootWebArea"
            && node["name"]["value"]
                .as_str()
                .is_some_and(|name| !name.trim().is_empty()))
            || matches!(
                role,
                "button"
                    | "link"
                    | "textbox"
                    | "searchbox"
                    | "combobox"
                    | "checkbox"
                    | "radio"
                    | "switch"
                    | "slider"
                    | "spinbutton"
            )
            || frame::is_iframe_role(role)
    })
}

fn complete(id: u64, tab: i32, stamp: Stamp, output: Output, nodes: Vec<Json>) {
    let metadata = observed_metadata(tab, stamp.revision, &stamp.url, &nodes);
    let done = Box::new(move |result: Result<Json, String>| {
        if !active(id) {
            return;
        }
        match source(tab) {
            Ok(page)
                if page.revision == stamp.revision && page.url == stamp.url && !page.loading =>
            {
                if result.is_ok() {
                    SETTLED.with_borrow_mut(|settled| settled.insert(tab, stamp));
                }
                finish(id, result);
            }
            Ok(_) => retry(id),
            Err(error) => finish(id, Err(error)),
        }
    });
    match output {
        Output::Snapshot(options) => frame::snapshot(tab, &options, metadata, done),
        Output::PageAgent
            if nodes.iter().take(MAX_AX_NODES).any(|node| {
                node["ignored"] != true
                    && node["role"]["value"]
                        .as_str()
                        .is_some_and(frame::is_iframe_role)
            }) =>
        {
            frame::snapshot(tab, &json!({}), metadata, done)
        }
        _ => complete_compact_observation(tab, metadata, nodes, Some(id), done),
    }
}

// Ignore the tab title and idle markup when judging whether the page has content.
fn digest(nodes: &[Json], includes_frames: bool) -> Option<u64> {
    let mut usable = false;
    let mut hash = DefaultHasher::new();
    for node in nodes
        .iter()
        .take(MAX_AX_NODES)
        .filter(|node| node["ignored"] != true)
    {
        let role = node["role"]["value"].as_str().unwrap_or_default();
        let name = node["name"]["value"].as_str().unwrap_or_default();
        if (role != "RootWebArea" && !name.trim().is_empty())
            || (includes_frames && frame::is_iframe_role(role))
        {
            usable = true;
        }
        node["backendDOMNodeId"].as_i64().hash(&mut hash);
        role.hash(&mut hash);
        name.hash(&mut hash);
        for property in node["properties"].as_array().into_iter().flatten() {
            let label = property["name"].as_str().unwrap_or_default();
            let value = &property["value"]["value"];
            if label == "busy" && (value == true || value == "true") {
                return None;
            }
            if matches!(
                label,
                "expanded" | "selected" | "checked" | "disabled" | "invalid"
            ) {
                label.hash(&mut hash);
                value.hash(&mut hash);
            }
        }
    }
    usable.then(|| hash.finish())
}

fn retry(id: u64) {
    let live = READS.with_borrow_mut(|reads| {
        reads
            .get_mut(&id)
            .map(|read| read.candidate = None)
            .is_some()
    });
    if live {
        schedule(id, false, POLL_MS);
    }
}

fn deadline(id: u64) {
    let Some(tab) = READS.with_borrow(|reads| reads.get(&id).map(|read| read.tab)) else {
        return;
    };
    let page = match source(tab) {
        Ok(page) => page,
        Err(error) => return finish(id, Err(error)),
    };
    SETTLED.with_borrow_mut(|settled| settled.remove(&tab));
    STATE.with_borrow_mut(|state| {
        if let Some(tab) = state.tabs.get_mut(&tab) {
            tab.upload = Default::default();
            tab.ui_baseline = None;
        }
    });
    observe(
        page.browser,
        false,
        true,
        Box::new(move |result| {
            finish(
                id,
                result.map(|mut state| {
                    state["settled"] = json!(false);
                    if state["content"].as_str().is_none_or(str::is_empty) {
                        state["header"] =
                            json!("The Browser page did not settle before the readiness deadline.");
                    }
                    state
                }),
            );
        }),
    );
}

fn schedule(id: u64, deadline: bool, delay: i64) -> bool {
    if post_delayed_task(ThreadId::UI, Some(&mut Tick::new(id, deadline)), delay) == 1 {
        return true;
    }
    finish(
        id,
        Err("CEF could not schedule the Browser observation".into()),
    );
    false
}

wrap_task! {
    struct Tick { id: u64, deadline: bool, }
    impl Task {
        fn execute(&self) { if self.deadline { deadline(self.id); } else { poll(self.id); } }
    }
}
