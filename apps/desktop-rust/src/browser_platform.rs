//! WebView2 and WKWebView tabs owned by the trusted Browser pane.
use crate::{session_windows, sign_in::external_destination_allowed};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    env, io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};
use tauri::{AppHandle, Manager, State, Url, WebviewWindow};
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    NewWindowResponse, PageLoadEvent, PermissionResponse, Rect, WebContext, WebView,
    WebViewBuilder,
};

#[cfg(windows)]
#[path = "browser_desktop_control.rs"]
pub(crate) mod control;
#[cfg(windows)]
#[path = "browser_platform_agent.rs"]
mod agent;
#[cfg(all(windows, feature = "rust-host"))]
#[path = "browser_file_preview.rs"]
mod file_preview;
#[cfg(all(windows, feature = "rust-host"))]
#[path = "browser_preview_check.rs"]
mod preview_check;

#[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
#[path = "browser_cef.rs"]
mod cef;

#[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
pub(crate) fn cef_worker() -> io::Result<Option<PathBuf>> {
    let Some(worker) = env::var_os("HYDRA_RUST_CEF_WORKER").map(PathBuf::from) else { return Ok(None) };
    if !worker.is_absolute() || !worker.is_file() {
        return Err(io::Error::other("HYDRA_RUST_CEF_WORKER requires an absolute CEF worker executable path"));
    }
    Ok(Some(dunce::simplified(&worker.canonicalize()?).to_path_buf()))
}

static NEXT_TAB: AtomicU32 = AtomicU32::new(1);
static NEXT_DOCUMENT: AtomicU32 = AtomicU32::new(1);
thread_local! {
    static WINDOWS: RefCell<HashMap<String, Option<Tabs>>> = RefCell::default();
}

pub struct Browser {
    host: Url,
    fixture: Option<Url>,
    profile: PathBuf,
    #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
    cef_worker: Option<PathBuf>,
    #[cfg(all(windows, feature = "rust-host"))]
    recovery: bool,
}

pub(crate) fn fixture_url() -> Result<Url, Box<dyn std::error::Error>> {
    Ok(Url::parse(&env::var("HYDRA_DESKTOP_BROWSER_FIXTURE")?)?)
}

pub(crate) fn fixture_home(native_home: Option<&Path>) -> io::Result<PathBuf> {
    let home = native_home.map(Path::to_path_buf)
        .or_else(|| env::var_os("HYDRA_HOME").map(PathBuf::from))
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::other("Native Browser smoke needs an absolute fixture HYDRA_HOME")
        })?;
    #[cfg(windows)]
    let home = dunce::simplified(&home).to_path_buf();
    Ok(home)
}

pub(crate) fn initialize(app: &AppHandle, host: &Url, smoke: bool, native_home: Option<&Path>) -> Result<(), Box<dyn std::error::Error>> {
    let (fixture, profile) = if smoke {
        let fixture = fixture_url()?;
        if fixture.scheme() != "http"
            || fixture.host_str() != Some("127.0.0.1")
            || fixture.path() != "/"
            || fixture.query().is_some()
            || fixture.fragment().is_some()
            || !external_destination_allowed(&fixture, host)
        {
            return Err(io::Error::other("Expected a separate IPv4 loopback Browser fixture").into());
        }
        (Some(fixture), fixture_home(native_home)?.join("browser-fixture"))
    } else {
        (None, browser_profile(native_home)?)
    };
    app.add_capability(
        json!({
            "identifier": "hydra-browser-chrome",
            "local": false,
            "remote": { "urls": [format!("{}/*", host.origin().ascii_serialization())] },
            "webviews": ["main", "session-popout-*"],
            "permissions": ["allow-native-browser"],
        })
        .to_string(),
    )?;
    app.manage(Browser {
        host: host.clone(),
        #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
        cef_worker: if native_home.is_some() { cef_worker()? } else { None },
        fixture,
        profile,
        #[cfg(all(windows, feature = "rust-host"))]
        recovery: native_home.is_some(),
    });
    Ok(())
}

#[cfg(windows)]
fn browser_profile(native_home: Option<&Path>) -> io::Result<PathBuf> {
    native_home.map(Path::to_path_buf).map_or_else(
        || crate::environment::hydra_home(env::var_os("HYDRA_HOME").as_deref(), env::home_dir),
        Ok,
    )
        .map(|home| {
            let directory = home.join("desktop-rust").join("browser");
            dunce::simplified(&directory).to_path_buf()
        })
}

#[cfg(target_os = "macos")]
fn browser_profile(_native_home: Option<&Path>) -> io::Result<PathBuf> {
    Err(io::Error::other("Native Browser is only available in the macOS smoke"))
}

pub(crate) fn bridge(app: &AppHandle, origin: &str) -> String {
    if app.try_state::<Browser>().is_none() {
        return String::new();
    }
    #[cfg(all(windows, feature = "rust-host"))]
    let file_preview = app.state::<Browser>().recovery;
    #[cfg(not(all(windows, feature = "rust-host")))]
    let file_preview = false;
    #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
    let recovery = file_preview && app.state::<Browser>().cef_worker.is_none();
    #[cfg(all(windows, not(target_arch = "x86_64"), feature = "rust-host"))]
    let recovery = file_preview;
    #[cfg(not(all(windows, feature = "rust-host")))]
    let recovery = false;
    format!(
        "if (window.top === window && location.origin === {origin:?}) {{ const browserManagement = false; const browserSession = {}; const browserRecovery = {recovery}; const browserFilePreview = {}; {} }}",
        cfg!(windows),
        file_preview,
        include_str!("browser_bridge.js"),
    )
}

pub(crate) fn forget_window(label: &str) {
    #[cfg(all(windows, feature = "rust-host"))]
    preview_check::forget_window(label);
    #[cfg(windows)]
    control::forget_window(label);
    let removed = WINDOWS.with_borrow_mut(|windows| windows.remove(label));
    drop(removed);
}

pub(crate) fn close_all() {
    #[cfg(all(windows, feature = "rust-host"))]
    preview_check::close_all();
    let windows = WINDOWS.with_borrow_mut(std::mem::take);
    drop(windows);
    #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
    cef::finish_shutdown();
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Bounds {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    visible: bool,
    present: bool,
    #[serde(default)]
    tab_menu_open: bool,
}

impl Bounds {
    fn rect(self, window: &WebviewWindow) -> tauri::Result<Option<Rect>> {
        if !self.present || !self.visible || self.tab_menu_open {
            return Ok(None);
        }
        let client = window
            .inner_size()?
            .to_logical::<i32>(window.scale_factor()?);
        let x = self.x.clamp(0, client.width);
        let y = self.y.clamp(0, client.height);
        let width = self
            .width
            .saturating_add(self.x.min(0))
            .clamp(0, client.width - x);
        let height = self
            .height
            .saturating_add(self.y.min(0))
            .clamp(0, client.height - y);
        Ok((width > 0 && height > 0).then_some(Rect {
            position: LogicalPosition::new(x, y).into(),
            size: LogicalSize::new(width, height).into(),
        }))
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    State,
    New,
    OpenLink { url: String },
    #[cfg(all(windows, feature = "rust-host"))]
    OpenFile { path: PathBuf, root: PathBuf },
    Navigate { tab: u32, url: String },
    Select { tab: u32 },
    Close { tab: u32 },
    Duplicate { tab: u32 },
    CloseOthers { tab: u32 },
    CloseRight { tab: u32 },
    Back { tab: u32 },
    Forward { tab: u32 },
    Reload { tab: u32 },
    Bounds { bounds: Bounds },
    #[cfg(windows)]
    BindSession { session: Option<String> },
    #[cfg(windows)]
    AgentPaused { tab: u32, paused: bool },
    #[cfg(all(windows, feature = "rust-host"))]
    AgentProfiles,
    #[cfg(all(windows, feature = "rust-host"))]
    SelectAgentProfile { profile: Option<String> },
}

#[derive(Default)]
struct Tabs {
    #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
    cef: Option<cef::Pane>,
    pages: Vec<Page>,
    context: Option<WebContext>,
    active: Option<u32>,
    bounds: Bounds,
    #[cfg(windows)]
    session: Option<String>,
    #[cfg(windows)]
    agent_tabs: HashMap<String, u32>,
}

#[derive(Default)]
struct Signals {
    title: RefCell<String>,
    loading: Cell<bool>,
    #[cfg(target_os = "macos")]
    committed: Cell<bool>,
    blocked_host: Cell<bool>,
    blocked_host_request: Cell<bool>,
    document: Cell<u32>,
    paused: Cell<bool>,
    agent_origin: RefCell<Option<String>>,
}

struct Page {
    id: u32,
    view: WebView,
    signals: Rc<Signals>,
    agent_session: Option<String>,
    _agent_context: Option<WebContext>,
    #[cfg(all(windows, feature = "rust-host"))]
    preview: Option<file_preview::Preview>,
}

impl Page {
    fn url(&self) -> Result<String, wry::Error> {
        // WKWebView has no URL until didCommitNavigation, which Wry reports as Started.
        #[cfg(target_os = "macos")]
        if !self.signals.committed.get() {
            return Ok(String::new());
        }
        let url = self.view.url()?;
        Ok(if url == "about:blank" { String::new() } else { url })
    }
}

enum PageMode<'a> {
    Web,
    Agent(&'a str),
    #[cfg(all(windows, feature = "rust-host"))]
    Preview(file_preview::Preview),
}

fn host_destination(url: &Url, host: &Url) -> bool {
    // The launcher's loopback port is reserved even when a website uses another hostname.
    url.port_or_known_default() == host.port_or_known_default()
}

fn allowed(url: &Url, host: &Url, fixture: Option<&Url>) -> bool {
    #[cfg(all(windows, feature = "rust-host"))]
    if file_preview::preview_origin(url) {
        return false;
    }
    !host_destination(url, host)
        && external_destination_allowed(url, host)
        && fixture.is_none_or(|fixture| url.origin() == fixture.origin())
}

#[cfg(windows)]
fn protect_host_requests(
    view: &WebView,
    host: Url,
    signals: Rc<Signals>,
    preview: Option<Url>,
    #[cfg(feature = "rust-host")] reviewed: Option<file_preview::Preview>,
) -> windows::core::Result<()> {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            ICoreWebView2_22, ICoreWebView2WebResourceResponse,
        },
        WebResourceRequestedEventHandler, take_pwstr,
    };
    use windows::core::{Interface, PWSTR, w};
    use wry::WebViewExtWindows;

    let environment = view.environment();
    // The controller and its callbacks stay on the thread that owns the WebView.
    unsafe {
        let browser = view.controller().CoreWebView2()?;
        browser.cast::<ICoreWebView2_22>()?.AddWebResourceRequestedFilterWithRequestSourceKinds(
            w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        )?;
        browser.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()); };
                if let Some(preview) = &preview {
                    // Install denial before parsing so failed checks cannot fall through to the network.
                    let forbidden = environment.CreateWebResourceResponse(
                        None, 403, w!("Forbidden"), w!("Cache-Control: no-store"),
                    )?;
                    args.SetResponse(&forbidden)?;
                    let accepted = (|| -> windows::core::Result<bool> {
                        let request = args.Request()?;
                        let mut address = PWSTR::null();
                        request.Uri(&mut address)?;
                        let Ok(url) = Url::parse(&take_pwstr(address)) else { return Ok(false); };
                        if host_destination(&url, &host) || url.scheme() == "file" {
                            return Ok(false);
                        }
                        if url.origin() == preview.origin() || matches!(url.scheme(), "data" | "blob") {
                            args.SetResponse(None::<&ICoreWebView2WebResourceResponse>)?;
                            return Ok(true);
                        }
                        #[cfg(feature = "rust-host")]
                        if let Some(bytes) = reviewed.as_ref().and_then(|preview| preview.script(&url)) {
                            use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT;
                            use windows::Win32::UI::Shell::SHCreateMemStream;
                            let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                            let mut method = PWSTR::null();
                            args.ResourceContext(&mut context)?;
                            request.Method(&mut method)?;
                            if context != COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT || take_pwstr(method) != "GET" {
                                return Ok(false);
                            }
                            let Some(stream) = SHCreateMemStream(Some(bytes)) else { return Ok(false); };
                            let response = environment.CreateWebResourceResponse(
                                &stream, 200, w!("OK"),
                                w!("Content-Type: text/javascript; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer"),
                            )?;
                            args.SetResponse(&response)?;
                            return Ok(true);
                        }
                        Ok(false)
                    })().unwrap_or(false);
                    if !accepted { signals.blocked_host_request.set(true); }
                    return Ok(());
                }
                let mut address = PWSTR::null();
                args.Request()?.Uri(&mut address)?;
                let address = take_pwstr(address);
                let blocked = Url::parse(&address).is_ok_and(|url| host_destination(&url, &host));
                if blocked {
                    let response = environment.CreateWebResourceResponse(
                        None, 403, w!("Forbidden"), w!("Cache-Control: no-store"),
                    )?;
                    args.SetResponse(&response)?;
                    signals.blocked_host_request.set(true);
                }
                Ok(())
            })),
            &mut 0,
        )
    }
}

impl Browser {
    #[cfg(all(windows, feature = "rust-host"))]
    fn preview_profile(&self) -> Result<&Path, &'static str> {
        self.profile.parent().and_then(Path::parent)
            .filter(|path| path.is_absolute())
            .ok_or("The native Preview profile is unavailable")
    }

    fn address(&self, input: &str) -> Result<Url, &'static str> {
        let url = crate::browser_address::parse(input)?;
        allowed(&url, &self.host, self.fixture.as_ref())
            .then_some(url)
            .ok_or("This address cannot be opened in the embedded browser")
    }
}

impl Tabs {
    #[cfg(windows)]
    fn select_remaining(&mut self) {
        #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
        if let Some(pane) = &self.cef {
            if self.active.is_some_and(|id| pane.contains(id)) { return; }
            if self.active.is_none() { self.active = pane.active(); }
            if self.active.is_some_and(|id| pane.contains(id)) { return; }
        }
        if !self.pages.iter().any(|page| self.is_visible(page) && Some(page.id) == self.active) {
            self.active = self.pages.iter().rev().find(|page| self.is_visible(page)).map(|page| page.id);
        }
    }

    fn add(
        &mut self,
        window: &WebviewWindow,
        browser: &Browser,
        url: Option<Url>,
        mode: PageMode<'_>,
    ) -> Result<u32, String> {
        let session = match &mode { PageMode::Agent(session) => Some(*session), _ => None };
        #[cfg(all(windows, feature = "rust-host"))]
        let preview = match mode { PageMode::Preview(preview) => Some(preview), _ => None };
        #[cfg(all(windows, feature = "rust-host"))]
        let preview_url = preview.as_ref().map(|preview| preview.url.clone());
        #[cfg(not(all(windows, feature = "rust-host")))]
        let preview_url: Option<Url> = None;
        let navigation_preview = preview_url.clone();
        let mut agent_context = session.map(|session| -> Result<WebContext, String> {
            // Windows can treat distinct session IDs as the same path component.
            let directory = Sha256::digest(session.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let directory = browser.profile.join("agent").join(directory);
            #[cfg(all(windows, feature = "rust-host"))]
            let directory = if browser.recovery {
                hydra_desktop_rust::browser_profiles::Profiles::new(browser.profile.clone())
                    .resolve(session).map_err(|_| "The saved Agent login could not be opened".to_owned())?
            } else { directory };
            #[cfg(windows)]
            let directory = dunce::simplified(&directory).to_path_buf();
            Ok(WebContext::new(Some(directory)))
        }).transpose()?;
        let context = agent_context.as_mut().unwrap_or_else(|| self.context
            .get_or_insert_with(|| WebContext::new(Some(browser.profile.clone()))));
        let signals = Rc::new(Signals::default());
        signals.document.set(NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed));
        if session.is_some() {
            *signals.agent_origin.borrow_mut() = url.as_ref().map(|url| url.origin().ascii_serialization());
        }
        let title = Rc::clone(&signals);
        let loading = Rc::clone(&signals);
        let blocked = Rc::clone(&signals);
        let host = browser.host.clone();
        let fixture = browser.fixture.clone();
        let agent = session.is_some();
        // Build directly through Wry so website pages inherit no Tauri initialization scripts.
        let builder = WebViewBuilder::new_with_web_context(context)
            .with_incognito(!agent && (browser.fixture.is_some() || preview_url.is_some()))
            .with_visible(false)
            .with_focused(false)
            .with_devtools(false)
            .with_general_autofill_enabled(false)
            .with_navigation_handler(move |destination| {
                let Ok(url) = Url::parse(&destination) else {
                    return false;
                };
                if let Some(preview) = &navigation_preview {
                    return url.origin() == preview.origin() && url.path() == preview.path()
                        && url.query() == preview.query();
                }
                if host_destination(&url, &host) {
                    blocked.blocked_host.set(true);
                }
                allowed(&url, &host, fixture.as_ref()) && (!agent || blocked.paused.get()
                    || blocked.agent_origin.borrow().as_deref() == Some(url.origin().ascii_serialization().as_str()))
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_permission_handler(|_| PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_document_title_changed_handler(move |value| *title.title.borrow_mut() = value)
            .with_on_page_load_handler(move |event, _| {
                loading.loading.set(matches!(event, PageLoadEvent::Started));
                if matches!(event, PageLoadEvent::Started) {
                    #[cfg(target_os = "macos")]
                    loading.committed.set(true);
                    loading.document.set(NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed));
                }
            });
        #[cfg(all(windows, feature = "rust-host"))]
        let builder = if let Some(preview) = &preview { preview.install(builder) } else { builder };
        let view = builder.build_as_child(window)
            .map_err(|error| error.to_string())?;
        #[cfg(windows)]
        protect_host_requests(&view, browser.host.clone(), Rc::clone(&signals), preview_url,
            #[cfg(feature = "rust-host")] preview.clone())
            .map_err(|error| error.to_string())?;
        if let Some(url) = url {
            signals.loading.set(true);
            view.load_url(url.as_str())
                .map_err(|error| error.to_string())?;
        }
        let id = NEXT_TAB.fetch_add(1, Ordering::Relaxed);
        self.pages.push(Page { id, view, signals, agent_session: session.map(str::to_owned),
            _agent_context: agent_context,
            #[cfg(all(windows, feature = "rust-host"))]
            preview,
        });
        self.active = Some(id);
        Ok(id)
    }

    fn index(&self, tab: u32) -> Result<usize, &'static str> {
        self.pages
            .iter()
            .position(|page| page.id == tab && self.is_visible(page))
            .ok_or("Browser tab has closed")
    }

    fn view(&self, tab: u32) -> Result<&WebView, &'static str> {
        Ok(&self.pages[self.index(tab)?].view)
    }

    fn sync_visibility(&self, window: &WebviewWindow) -> Result<(), Box<dyn std::error::Error>> {
        let rect = self.bounds.rect(window)?;
        for page in &self.pages {
            if Some(page.id) != self.active || rect.is_none() || !self.is_visible(page) {
                page.view.set_visible(false)?;
            }
        }
        #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
        if let Some(pane) = &self.cef {
            let selected = self.active.is_some_and(|id| pane.contains(id));
            pane.present(window, self.bounds, selected)?;
            if selected { return Ok(()); }
        }
        if let (Some(tab), Some(rect)) = (self.active, rect) {
            let view = self.view(tab)?;
            view.set_bounds(rect)?;
            view.set_visible(true)?;
        }
        Ok(())
    }

    fn snapshot(&self, window: &WebviewWindow) -> Result<Value, Box<dyn std::error::Error>> {
        let rows = self.pages.iter().filter(|page| self.is_visible(page)).map(|page| {
            Ok(json!({
                "id": page.id, "url": page.url()?,
                "title": page.signals.title.borrow().as_str(),
                "loading": page.signals.loading.get(), "loadFailed": false,
                "zoomPercent": 100, "muted": false, "playingAudio": false,
                "canGoBack": page.view.can_go_back()?, "canGoForward": page.view.can_go_forward()?,
                "document": page.signals.document.get(), "find": null, "blockedHost": page.signals.blocked_host.get(),
                "blockedHostRequest": page.signals.blocked_host_request.get(),
                "agent": page.agent_session.is_some(), "agentPaused": page.signals.paused.get(),
            }))
        }).collect::<Result<Vec<Value>, wry::Error>>()?;
        #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
        let rows = if let Some(pane) = &self.cef {
            let mut rows = rows;
            rows.extend(pane.rows());
            if self.active.is_some_and(|id| pane.contains(id)) {
                let placement = self.bounds.rect(window)?.map(|rect| {
                    let pos = rect.position.to_logical::<i32>(window.scale_factor().unwrap_or(1.0));
                    let size = rect.size.to_logical::<u32>(window.scale_factor().unwrap_or(1.0));
                    json!({"x":pos.x,"y":pos.y,"width":size.width,"height":size.height})
                });
                return Ok(json!({"active":self.active,"tabs":rows,"placement":placement}));
            }
            rows
        } else { rows };
        let placement = match self.active {
            Some(tab) if self.bounds.rect(window)?.is_some() => {
                let rect = self.view(tab)?.bounds()?;
                let scale = window.scale_factor()?;
                let pos = rect.position.to_logical::<f64>(scale);
                let size = rect.size.to_logical::<f64>(scale);
                Some(json!({ "x": pos.x, "y": pos.y, "width": size.width, "height": size.height }))
            }
            _ => None,
        };
        Ok(json!({ "active": self.active, "tabs": rows, "placement": placement }))
    }

    fn is_visible(&self, page: &Page) -> bool {
        #[cfg(windows)]
        return page.agent_session.as_deref().is_none_or(|session| self.session.as_deref() == Some(session));
        #[cfg(target_os = "macos")]
        return page.agent_session.is_none();
    }

    fn dispatch(
        &mut self,
        window: &WebviewWindow,
        browser: &Browser,
        request: Request,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
        if cef::control(self, window, browser, &request)? {
            self.sync_visibility(window)?;
            return self.snapshot(window);
        }
        match request {
            Request::State => return self.snapshot(window),
            #[cfg(all(windows, feature = "rust-host"))]
            Request::OpenFile { .. } => return Err("Open files must be checked before Browser navigation".into()),
            #[cfg(all(windows, feature = "rust-host"))]
            Request::AgentProfiles | Request::SelectAgentProfile { .. } => {
                return Err("Agent login recovery must run outside a Browser tab operation".into());
            }
            Request::Bounds { bounds } => {
                self.bounds = bounds;
                self.sync_visibility(window)?;
                return Ok(Value::Null);
            }
            Request::New => { self.add(window, browser, None, PageMode::Web)?; }
            Request::OpenLink { url } => {
                let Ok(url) = browser.address(&url) else {
                    return Ok(Value::Null);
                };
                self.add(window, browser, Some(url), PageMode::Web)?;
            }
            Request::Navigate { tab, url } => {
                self.require_manual(tab)?;
                self.view(tab)?.load_url(browser.address(&url)?.as_str())?
            }
            Request::Select { tab } => {
                self.index(tab)?;
                self.active = Some(tab);
            }
            Request::Close { tab } => {
                let index = self.index(tab)?;
                self.pages.remove(index);
                if self.active == Some(tab) {
                    self.active = self
                        .pages
                        .get(index)
                        .or_else(|| self.pages.last())
                        .map(|page| page.id);
                }
            }
            Request::Duplicate { tab } => {
                #[cfg(all(windows, feature = "rust-host"))]
                if let Some(preview) = self.pages[self.index(tab)?].preview.clone() {
                    let preview = preview.reopen(browser.preview_profile()?)?;
                    let url = preview.url.clone();
                    self.add(window, browser, Some(url), PageMode::Preview(preview))?;
                    self.sync_visibility(window)?;
                    return self.snapshot(window);
                }
                let url = browser.address(&self.pages[self.index(tab)?].url()?).ok();
                self.add(window, browser, url, PageMode::Web)?;
            }
            Request::CloseOthers { tab } => {
                self.index(tab)?;
                let session = self.bound_session().map(str::to_owned);
                self.pages.retain(|page| page.id == tab
                    || page.agent_session.as_deref().is_some_and(|owner| Some(owner) != session.as_deref()));
                self.active = Some(tab);
            }
            Request::CloseRight { tab } => {
                let index = self.index(tab)?;
                let session = self.bound_session().map(str::to_owned);
                let mut pos = 0;
                self.pages.retain(|page| {
                    let keep = pos <= index
                        || page.agent_session.as_deref().is_some_and(|owner| Some(owner) != session.as_deref());
                    pos += 1;
                    keep
                });
                if !self.pages.iter().any(|page| Some(page.id) == self.active) {
                    self.active = Some(tab);
                }
            }
            Request::Back { tab } => { self.require_manual(tab)?; self.view(tab)?.go_back()?; }
            Request::Forward { tab } => { self.require_manual(tab)?; self.view(tab)?.go_forward()?; }
            Request::Reload { tab } => {
                self.require_manual(tab)?;
                #[cfg(all(windows, feature = "rust-host"))]
                if let Some(preview) = self.pages[self.index(tab)?].preview.clone() {
                    let preview = preview.reopen(browser.preview_profile()?)?;
                    let active = self.active;
                    let index = self.index(tab)?;
                    self.add(window, browser, Some(preview.url.clone()), PageMode::Preview(preview))?;
                    let mut replacement = self.pages.pop().expect("newly created Preview tab");
                    replacement.id = tab;
                    self.pages[index] = replacement;
                    self.active = active;
                    self.sync_visibility(window)?;
                    return self.snapshot(window);
                }
                self.view(tab)?.reload()?;
            }
            #[cfg(windows)]
            Request::BindSession { session } => {
                self.session = session.filter(|id| session_windows::valid_session_id(id));
                self.select_remaining();
                self.sync_visibility(window)?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::AgentPaused { tab, paused } => {
                let page = &self.pages[self.index(tab)?];
                if page.agent_session.is_none() {
                    return Err("Select an Agent tab".into());
                }
                if !paused {
                    *page.signals.agent_origin.borrow_mut() = Url::parse(&page.view.url()?).ok()
                        .map(|url| url.origin().ascii_serialization());
                }
                page.signals.paused.set(paused);
            }
        }
        self.sync_visibility(window)?;
        self.snapshot(window)
    }

    fn require_manual(&self, tab: u32) -> Result<(), &'static str> {
        let page = &self.pages[self.index(tab)?];
        if page.agent_session.is_some() && !page.signals.paused.get() {
            return Err("Take over the Agent tab to navigate it");
        }
        Ok(())
    }

    fn bound_session(&self) -> Option<&str> {
        #[cfg(windows)]
        return self.session.as_deref();
        #[cfg(target_os = "macos")]
        return None;
    }
}

#[tauri::command]
pub async fn native_browser(
    window: WebviewWindow,
    browser: State<'_, Browser>,
    request: Request,
) -> Result<Value, String> {
    if !session_windows::trusted(&window, &browser.host) {
        return Err("Browser controls are unavailable to this window".into());
    }
    #[cfg(all(windows, feature = "rust-host"))]
    if let Request::OpenFile { path, root } = request {
        if !browser.recovery || !file_preview::document(&path) {
            return Ok(Value::Null);
        }
        let profile = browser.preview_profile()?.to_owned();
        let preview = tauri::async_runtime::spawn_blocking(move || file_preview::Preview::open(root, &path, &profile))
            .await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
        if !session_windows::trusted(&window, &browser.host) {
            return Err("Browser controls are unavailable to this window".into());
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        let owner = window.clone();
        window.run_on_main_thread(move || {
            let result = with_tabs(&owner, |tabs, browser| {
                tabs.add(&owner, browser, Some(preview.url.clone()), PageMode::Preview(preview))?;
                tabs.sync_visibility(&owner).map_err(|error| error.to_string())?;
                tabs.snapshot(&owner).map_err(|error| error.to_string())
            });
            let _ = send.send(result);
        }).map_err(|error| error.to_string())?;
        return receive.await.map_err(|_| "Browser window has closed".to_owned())?;
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    let owner = window.clone();
    window
        .run_on_main_thread(move || {
            let result = dispatch(&owner, request);
            let _ = send.send(result);
        })
        .map_err(|error| error.to_string())?;
    receive
        .await
        .map_err(|_| "Browser window has closed".to_owned())?
}

fn dispatch(owner: &WebviewWindow, request: Request) -> Result<Value, String> {
    #[cfg(all(windows, feature = "rust-host"))]
    if matches!(&request, Request::AgentProfiles | Request::SelectAgentProfile { .. }) {
        return recovery(owner, request);
    }
    with_tabs(owner, |tabs, browser| tabs.dispatch(owner, browser, request).map_err(|error| error.to_string()))
}

#[cfg(all(windows, feature = "rust-host"))]
fn recovery(owner: &WebviewWindow, request: Request) -> Result<Value, String> {
    let session = with_tabs(owner, |tabs, browser| {
        #[cfg(all(windows, target_arch = "x86_64", feature = "rust-host"))]
        if browser.cef_worker.is_some() { return Err("Agent login recovery is unavailable with CEF".into()); }
        if !browser.recovery { return Err("Agent login recovery is unavailable".into()); }
        tabs.session.clone().ok_or_else(|| "Open a conversation before restoring an Agent login".into())
    })?;
    let browser = owner.state::<Browser>();
    let profiles = hydra_desktop_rust::browser_profiles::Profiles::new(browser.profile.clone());
    let result = match request {
        Request::AgentProfiles => profiles.list(&session),
        Request::SelectAgentProfile { profile } => {
            // A page operation can pump UI messages while its WebView is borrowed.
            // Refuse recovery until every window has returned its tabs to the registry.
            if WINDOWS.with_borrow(|windows| windows.values().any(Option::is_none)) {
                return Err("The Browser is busy. Try restoring the login again when it is idle.".into());
            }
            control::reset_session(owner.app_handle(), &session)?;
            profiles.select(&session, profile.as_deref())
        }
        _ => unreachable!(),
    }.map_err(|_| "The saved Agent login could not be selected. It may already belong to another chat.".to_owned())?;
    serde_json::to_value(result).map_err(|error| error.to_string())
}

fn with_tabs<T>(owner: &WebviewWindow, run: impl FnOnce(&mut Tabs, &Browser) -> Result<T, String>) -> Result<T, String> {
    let browser = owner.state::<Browser>();
    let label = owner.label();
    if owner.get_webview_window(label).is_none() {
        return Err("Browser window has closed".into());
    }
    // WebView2 creation pumps native messages. Own the tabs outside the registry until it returns.
    let mut tabs = WINDOWS
        .with_borrow_mut(|windows| {
            windows
                .entry(label.to_owned())
                .or_insert_with(|| Some(Tabs::default()))
                .take()
        })
        .ok_or("Browser window is busy")?;
    let result = run(&mut tabs, &browser);
    let removed = WINDOWS.with_borrow_mut(|windows| {
        if let Some(slot) = windows.get_mut(label) {
            *slot = Some(tabs);
            None
        } else {
            Some(tabs)
        }
    });
    drop(removed);
    result
}
