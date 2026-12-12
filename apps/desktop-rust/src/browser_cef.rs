//! One supervised CEF Agent Browser per bound conversation. All HWND work stays on the UI thread.
use super::{control as bridge, with_tabs, Bounds, Browser, Request, Tabs, NEXT_TAB};
use crate::{
    browser_cef_history::Ledger,
    browser_cef_surface::Surface,
    browser_pipe::Replies,
    cef_session::{Config, Session, Update},
    session_windows,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    env, io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tauri::WebviewWindow;

const TAKEOVER: &str = "The user took over this Browser. Wait for them to return control.";
const CHANGED: &str = "window.dispatchEvent(new Event('hydra:browser-tab-state-changed'))";
static TASKS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

fn background(run: impl FnOnce() + Send + 'static) {
    let mut tasks = TASKS.lock().unwrap();
    tasks.retain(|job| !job.is_finished());
    tasks.push(thread::spawn(run));
}

pub(super) fn finish_shutdown() {
    let tasks = std::mem::take(&mut *TASKS.lock().unwrap());
    for job in tasks {
        let _ = job.join();
    }
}

struct Call {
    message: Value,
    replies: Replies,
    connection: String,
}

impl Call {
    fn reply(self, result: Result<Value, String>) {
        let line = result
            .unwrap_or_else(|error| json!({"id":self.message["id"],"ok":false,"error":error}));
        bridge::send(&self.replies, &self.connection, line);
    }
}

pub(super) struct Pane {
    pub owner: String,
    connection: String,
    surface: RefCell<Surface>,
    worker: Option<Arc<Session>>,
    ledger: Option<Arc<Ledger>>,
    ledger_error: Arc<Mutex<Option<String>>>,
    // UI IDs share a namespace with WebView tabs. Agent IDs remain local to the worker.
    ids: BTreeMap<u64, u32>,
    inventory: Value,
    paused: bool,
    cancelling: Arc<AtomicBool>,
    revoked: Arc<AtomicBool>,
    callbacks_paused: Arc<AtomicBool>,
}

impl Pane {
    fn refresh(&mut self, inventory: Value) {
        let mut ids = BTreeMap::new();
        for tab in inventory["tabs"].as_array().into_iter().flatten() {
            if let Some(id) = tab["id"].as_u64().filter(|n| *n > 0) {
                ids.insert(
                    id,
                    self.ids
                        .get(&id)
                        .copied()
                        .unwrap_or_else(|| NEXT_TAB.fetch_add(1, Ordering::Relaxed)),
                );
            }
        }
        self.ids = ids;
        self.inventory = inventory;
    }

    pub fn contains(&self, tab: u32) -> bool {
        self.ids.values().any(|id| *id == tab)
    }

    pub fn active(&self) -> Option<u32> {
        self.ids
            .get(&self.inventory["activeTabId"].as_u64()?)
            .copied()
    }

    pub fn rows(&self) -> Vec<Value> {
        self.inventory["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tab| {
                let id = self.ids.get(&tab["id"].as_u64()?)?;
                Some(
                    json!({"id":id,"url":tab["url"],"title":tab["title"],"loading":tab["loading"],
                "loadFailed":false,"zoomPercent":tab["zoomPercent"].as_u64().unwrap_or(100),
                "muted":tab["muted"]==true,"playingAudio":false,"canGoBack":tab["canGoBack"],
                "canGoForward":tab["canGoForward"],"agent":true,"agentPaused":self.paused,
                "document":0,"find":null,"blockedHost":false,"blockedHostRequest":false}),
                )
            })
            .collect()
    }

    pub fn present(
        &self,
        window: &WebviewWindow,
        bounds: Bounds,
        selected: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(worker) = &self.worker else {
            return Ok(());
        };
        let scale = window.scale_factor()?;
        let rect = bounds.rect(window)?.filter(|_| selected).map(|r| {
            let pos = r.position.to_physical::<i32>(scale);
            let size = r.size.to_physical::<u32>(scale);
            [pos.x, pos.y, size.width as i32, size.height as i32]
        });
        let value = self.surface.borrow_mut().set_bounds(
            window,
            rect,
            selected && bounds.present,
            u64::from(self.active().unwrap_or_default()),
        )?;
        worker
            .send(json!({"type":"present","value":value}))
            .map_err(io::Error::other)?;
        Ok(())
    }

    fn run(&self, call: Call) -> Result<(), String> {
        if self.paused || self.cancelling.load(Ordering::Acquire) {
            return Err(TAKEOVER.into());
        }
        let worker = self.worker.clone().ok_or("CEF is starting")?;
        let ledger = self.ledger.clone().ok_or("CEF history is starting")?;
        let ledger_error = self.ledger_error.clone();
        let revoked = self.revoked.clone();
        background(move || {
            let result = if revoked.load(Ordering::Acquire) {
                Err(TAKEOVER.into())
            } else if matches!(
                call.message["method"].as_str(),
                Some("search_browser_history" | "lab_downloads")
            ) {
                let result = if let Err(error) = worker.flush_events() {
                    Err(error)
                } else if let Some(error) = ledger_error.lock().unwrap().clone() {
                    Err(error)
                } else if call.message["method"] == "search_browser_history" {
                    ledger.search(&call.message["args"])
                } else {
                    let assigned = worker.inventory()["agentTabId"].as_u64();
                    let target = call.message["args"]["tabId"].as_u64().or(assigned);
                    if target.is_none() || target != assigned {
                        Err("The Browser task no longer owns the download tab".into())
                    } else {
                        ledger.downloads(target.unwrap())
                    }
                };
                result.map(|result| json!({"id":call.message["id"],"ok":true,"result":result}))
            } else {
                worker.agent(call.message.clone())
            };
            call.reply(if revoked.load(Ordering::Acquire) {
                Err(TAKEOVER.into())
            } else {
                result
            });
        });
        Ok(())
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.callbacks_paused.store(true, Ordering::Release);
        self.revoked.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let ledger = self.ledger.take();
            let _ = self.surface.get_mut().hide();
            self.surface.get_mut().detached(worker.pid);
            background(move || {
                let _ = worker.shutdown();
                if let Some(ledger) = ledger {
                    if let Err(error) = ledger.interrupt() {
                        eprintln!("CEF history shutdown: {error}");
                    }
                }
            });
        }
    }
}

fn retire(tabs: &mut Tabs) {
    if let Some(pane) = tabs.cef.take() {
        if tabs.active.is_some_and(|tab| pane.contains(tab)) {
            tabs.active = None;
        }
        bridge::retire(&pane.connection);
        tabs.select_remaining();
    }
}

fn update(window: &WebviewWindow, connection: &str, event: Update) {
    let _ = with_tabs(window, |tabs, _| {
        let Some(pane) = tabs
            .cef
            .as_mut()
            .filter(|p| p.connection == connection && p.worker.is_some())
        else {
            return Ok(());
        };
        match event {
            Update::Tabs(value) => {
                let selected = tabs.active.is_none_or(|tab| pane.contains(tab));
                pane.refresh(value);
                if selected {
                    tabs.active = pane.active();
                    tabs.select_remaining();
                }
            }
            Update::Closed(result) => {
                if let Err(error) = result {
                    eprintln!("CEF Browser stopped: {error}");
                }
                retire(tabs);
            }
            Update::Agent(_) | Update::Event(_) => {}
        }
        tabs.sync_visibility(window).map_err(|e| e.to_string())
    });
    let _ = window.eval(CHANGED);
}

pub(super) fn dispatch(
    window: &WebviewWindow,
    owner: &str,
    connection: &str,
    replies: Replies,
    message: Value,
    debug: crate::cef_session::DebugPolicy,
) -> Result<(), String> {
    with_tabs(window, |tabs, browser| {
        if tabs.session.as_deref() != Some(owner) {
            return Err("Switch back to the owning conversation to use its Browser tabs".into());
        }
        if let Some(url) = message["args"]["url"].as_str() {
            bridge::agent_url(browser, url)?;
        }
        let call = Call {
            message,
            replies,
            connection: connection.into(),
        };
        if let Some(pane) = &tabs.cef {
            if pane.connection != connection || pane.owner != owner {
                return Err("Another Browser connection owns this pane".into());
            }
            return pane.run(call);
        }
        let digest = Sha256::digest(owner.as_bytes());
        let directory: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let config = Config {
            worker: browser
                .cef_worker
                .clone()
                .ok_or("CEF worker is unavailable")?,
            profile: browser.profile.join("cef-agent").join(directory),
            supervisor: env::current_exe().map_err(|e| e.to_string())?,
            host_port: browser
                .host
                .port_or_known_default()
                .ok_or("Missing Host port")?,
            fixture_origin: browser
                .fixture
                .as_ref()
                .map(|url| url.origin().ascii_serialization()),
            startup_timeout: Duration::from_secs(20),
        };
        let revoked = Arc::new(AtomicBool::new(false));
        let callbacks_paused = Arc::new(AtomicBool::new(false));
        let ledger_error = Arc::new(Mutex::new(None));
        tabs.cef = Some(Pane {
            owner: owner.into(),
            connection: connection.into(),
            surface: Default::default(),
            worker: None,
            ledger: None,
            ledger_error: ledger_error.clone(),
            ids: BTreeMap::new(),
            inventory: Value::Null,
            paused: false,
            cancelling: Default::default(),
            revoked: revoked.clone(),
            callbacks_paused: callbacks_paused.clone(),
        });
        let parent = window.clone();
        let key = connection.to_owned();
        background(move || {
            let ui = parent.clone();
            let id = key.clone();
            let responses = call.replies.clone();
            let opened = Ledger::open(&config.profile).map(Arc::new).and_then(|ledger| {
                let events = ledger.clone();
                Session::open(config, debug, move |event| {
                    let event = match event {
                        Update::Event(frame) => {
                            if let Err(error) = events.event(&frame) {
                                *ledger_error.lock().unwrap() = Some(error.clone());
                                eprintln!("CEF history event: {error}");
                            }
                            return;
                        }
                        Update::Agent(message) => {
                            let cancellation = matches!(message["event"].as_str(), Some("browser:permission-cancelled" | "page-agent:llm-cancelled"));
                            if cancellation || !callbacks_paused.load(Ordering::Acquire) {
                                responses.send(json!({"type":"hydra-browser-event","connectionId":id,"event":message}));
                            }
                            return;
                        }
                        Update::Closed(result) => Update::Closed(result.and_then(|()| events.interrupt())),
                        event => event,
                    };
                    let window = ui.clone();
                    let connection = id.clone();
                    let _ = ui.run_on_main_thread(move || update(&window, &connection, event));
                }).map(|session| (session, ledger))
            });
            if revoked.load(Ordering::Acquire) {
                return;
            }
            let window = parent.clone();
            let _ = parent.run_on_main_thread(move || {
                let mut call = Some(call);
                let result = with_tabs(&window, |tabs, browser| {
                    let pane = tabs
                        .cef
                        .as_mut()
                        .filter(|p| p.connection == key)
                        .ok_or("Browser connection closed")?;
                    if !session_windows::trusted(&window, &browser.host)
                        || tabs.session.as_deref() != Some(&pane.owner)
                    {
                        return Err("Browser owner changed during launch".into());
                    }
                    let (session, ledger) = opened?;
                    let session = Arc::new(session);
                    pane.worker = Some(session.clone());
                    pane.ledger = Some(ledger);
                    pane.surface
                        .get_mut()
                        .attach(&window, session.pid, &session.handle)
                        .map_err(|e| e.to_string())?;
                    pane.refresh(session.inventory());
                    tabs.active = pane.active();
                    tabs.sync_visibility(&window).map_err(|e| e.to_string())?;
                    window
                        .eval("window.dispatchEvent(new Event('hydra:open-native-browser'))")
                        .map_err(|e| e.to_string())?;
                    tabs.cef.as_ref().unwrap().run(call.take().unwrap())
                });
                if let Err(error) = result {
                    if let Some(call) = call {
                        call.reply(Err(error));
                    }
                    let _ = with_tabs(&window, |tabs, _| {
                        if tabs.cef.as_ref().is_some_and(|p| p.connection == key) {
                            retire(tabs);
                        }
                        Ok(())
                    });
                }
                let _ = window.eval(CHANGED);
            });
        });
        Ok(())
    })
}

/// Resolve a Host callback only within its original live conversation and CEF connection.
pub(super) fn callback(
    window: &WebviewWindow,
    owner: &str,
    connection: &str,
    message: Value,
) -> Result<(), String> {
    if !matches!(
        message["method"].as_str(),
        Some("browser_permission_response" | "page_agent_llm_response")
    ) || !message["args"].is_object()
    {
        return Err("Invalid Browser callback reply".into());
    }
    with_tabs(window, |tabs, browser| {
        if !session_windows::trusted(window, &browser.host)
            || tabs.session.as_deref() != Some(owner)
        {
            return Err("The Browser callback conversation has changed".into());
        }
        let pane = tabs
            .cef
            .as_ref()
            .filter(|pane| pane.owner == owner && pane.connection == connection)
            .ok_or("The Browser callback connection has closed")?;
        if pane.paused
            || pane.cancelling.load(Ordering::Acquire)
            || pane.revoked.load(Ordering::Acquire)
        {
            return Err(TAKEOVER.into());
        }
        pane.worker
            .as_ref()
            .ok_or("CEF is starting")?
            .send(json!({"type":"agent","message":message}))
    })
}

pub(super) fn control(
    tabs: &mut Tabs,
    window: &WebviewWindow,
    browser: &Browser,
    request: &Request,
) -> Result<bool, String> {
    let Some(pane) = tabs.cef.as_mut() else {
        return Ok(false);
    };
    if let Request::BindSession { session } = request {
        if session.as_deref() != Some(&pane.owner) {
            retire(tabs);
        }
        return Ok(false);
    }
    let tab = match request {
        Request::Select { tab }
        | Request::Close { tab }
        | Request::AgentPaused { tab, .. }
        | Request::Back { tab }
        | Request::Forward { tab }
        | Request::Reload { tab }
        | Request::Navigate { tab, .. } => *tab,
        _ => return Ok(false),
    };
    let Some((&worker_tab, _)) = pane.ids.iter().find(|(_, id)| **id == tab) else {
        return Ok(false);
    };
    let worker = pane.worker.clone().ok_or("CEF is starting")?;
    let mut args = json!({"tabId":worker_tab});
    let method = match request {
        Request::AgentPaused { paused, .. } => {
            if *paused != pane.paused {
                if *paused {
                    pane.callbacks_paused.store(true, Ordering::Release);
                    pane.revoked.store(true, Ordering::Release);
                    pane.cancelling.store(true, Ordering::Release);
                    let cancelling = pane.cancelling.clone();
                    background(move || {
                        if worker.cancel().is_ok() {
                            cancelling.store(false, Ordering::Release);
                        }
                    });
                    let _ = pane.surface.borrow().focus();
                } else {
                    if pane.cancelling.load(Ordering::Acquire) {
                        return Err("Wait for the Browser action to stop".into());
                    }
                    pane.revoked = Default::default();
                    pane.callbacks_paused.store(false, Ordering::Release);
                }
                pane.paused = *paused;
            }
            return Ok(true);
        }
        Request::Select { .. } => {
            tabs.active = Some(tab);
            "lab_select_tab"
        }
        Request::Close { .. } if pane.ids.len() == 1 => {
            retire(tabs);
            return Ok(true);
        }
        Request::Close { .. } if pane.paused || pane.inventory["agentTabId"] != worker_tab => {
            "lab_close_tab"
        }
        _ if !pane.paused => return Err("Take over the Agent tab to navigate or close it".into()),
        Request::Back { .. } | Request::Forward { .. } | Request::Reload { .. } => {
            args["action"] = match request {
                Request::Back { .. } => "back",
                Request::Forward { .. } => "forward",
                _ => "reload",
            }
            .into();
            "lab_navigation"
        }
        Request::Navigate { url, .. } => {
            args["url"] = browser.address(url)?.as_str().into();
            "route_user_url"
        }
        Request::Close { .. } => "lab_close_tab",
        _ => return Ok(false),
    };
    let parent = window.clone();
    background(move || {
        if let Err(error) = worker.command(method, args) {
            eprintln!("CEF Browser control: {error}");
        }
        let _ = parent.eval(CHANGED);
    });
    Ok(true)
}
