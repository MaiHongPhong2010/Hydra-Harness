//! WebView2 and WKWebView tabs owned by the trusted Browser pane.
use crate::{session_windows, sign_in::external_destination_allowed};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    env, io,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};
use tauri::{AppHandle, Manager, State, Url, WebviewWindow};
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    NewWindowResponse, PageLoadEvent, PermissionResponse, Rect, WebContext, WebView,
    WebViewBuilder,
};

#[path = "browser_fixture_scope.rs"]
mod fixture_scope;

#[cfg(windows)]
#[path = "browser_desktop_control.rs"]
pub(crate) mod control;
#[cfg(windows)]
#[path = "browser_platform_agent.rs"]
mod agent;
#[cfg(windows)]
#[path = "browser_agent_history.rs"]
mod agent_history;
#[cfg(windows)]
#[path = "browser_platform_dialog.rs"]
mod dialog;
#[cfg(windows)]
#[path = "browser_platform_inflight.rs"]
mod inflight;
#[cfg(windows)]
#[path = "browser_vault.rs"]
mod vault;
#[cfg(windows)]
#[path = "browser_platform_autofill.rs"]
mod autofill;
#[cfg(windows)]
#[path = "browser_platform_data.rs"]
mod data;
#[cfg(windows)]
#[path = "browser_platform_upload.rs"]
mod upload;
#[cfg(windows)]
#[path = "browser_platform_annotation.rs"]
mod annotation;
#[cfg(windows)]
#[path = "browser_agent_console.rs"]
mod agent_console;
#[cfg(windows)]
#[path = "browser_agent_network.rs"]
mod agent_network;
#[cfg(windows)]
#[path = "browser_platform_history.rs"]
mod history;
#[cfg(windows)]
#[path = "browser_platform_navigation.rs"]
mod navigation;
#[cfg(windows)]
#[path = "browser_platform_store.rs"]
mod store;
#[cfg(windows)]
#[path = "browser_platform_sites.rs"]
mod sites;
#[cfg(windows)]
#[path = "browser_platform_downloads.rs"]
mod downloads;
#[cfg(windows)]
#[path = "browser_platform_page_menu.rs"]
mod page_menu;
#[cfg(windows)]
#[path = "browser_platform_popup.rs"]
mod popup;
#[cfg(windows)]
#[path = "browser_platform_permissions.rs"]
mod permissions;
#[cfg(windows)]
#[path = "browser_platform_page.rs"]
mod page_controls;
#[cfg(windows)]
#[path = "browser_shortcut.rs"]
mod shortcut;
#[cfg(windows)]
#[path = "browser_shortcut_guard_smoke.rs"]
mod shortcut_guard_smoke;

#[cfg(windows)]
pub(crate) fn verify_inspector_fixture_desktop() -> Result<(), String> {
    shortcut_guard_smoke::inspector_desktop()
}

#[cfg(windows)]
#[path = "browser_platform_bookmarks.rs"]
mod bookmarks;
#[cfg(windows)]
#[path = "browser_platform_download_permissions.rs"]
mod download_permissions;
#[cfg(windows)]
#[path = "browser_platform_download_observation.rs"]
mod download_observation;

#[cfg(windows)]
#[path = "browser_platform_legacy.rs"]
mod legacy;
#[cfg(all(test, windows))]
#[path = "browser_platform_migration_tests.rs"]
mod migration_tests;

static NEXT_TAB: AtomicU32 = AtomicU32::new(1);
static NEXT_DOCUMENT: AtomicU32 = AtomicU32::new(1);
thread_local! {
    static WINDOWS: RefCell<HashMap<String, Option<Tabs>>> = RefCell::default();
}

pub struct Browser {
    host: Url,
    fixture: Option<Url>,
    history_fixture: Option<Url>,
    profile: PathBuf,
    #[cfg(windows)]
    http: reqwest::Client,
    #[cfg(windows)]
    visits: history::History,
    #[cfg(windows)]
    bookmarks: bookmarks::Bookmarks,
    #[cfg(windows)]
    downloads: std::sync::Arc<downloads::History>,
}

pub(crate) fn fixture_url() -> Result<Url, Box<dyn std::error::Error>> {
    Ok(Url::parse(&env::var("HYDRA_DESKTOP_BROWSER_FIXTURE")?)?)
}

pub(crate) fn fixture_home() -> io::Result<PathBuf> {
    env::var_os("HYDRA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::other("Native Browser smoke needs an absolute fixture HYDRA_HOME")
        })
}

pub(crate) fn initialize(app: &AppHandle, host: &Url, smoke: bool) -> Result<(), Box<dyn std::error::Error>> {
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
        (Some(fixture), fixture_home()?.join("browser-fixture"))
    } else {
        (None, browser_profile()?)
    };
    let history_fixture=env::var("HYDRA_DESKTOP_BROWSER_HISTORY_FIXTURE").ok().map(|address| {
        let url=Url::parse(&address).map_err(|_|io::Error::other("Invalid history fixture origin"))?;
        if !fixture_scope::secondary_origin(smoke,
            &env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").unwrap_or_default(),
            env::var("HYDRA_DESKTOP_BROWSER_POPUP_FIXTURE").as_deref()==Ok("1"))
            || url.scheme()!="http" || url.host_str()!=Some("127.0.0.1") || url.path()!="/"
            || url.query().is_some() || url.fragment().is_some() || !external_destination_allowed(&url,host)
            || fixture.as_ref().is_none_or(|fixture|fixture.origin()==url.origin()) {
            return Err(io::Error::other("History fixture needs its exact separate loopback origin"));
        }
        Ok(url)
    }).transpose()?;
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
    #[cfg(windows)]
    let electron = if smoke { None } else {
        Some(crate::environment::hydra_home(env::var_os("HYDRA_HOME").as_deref(), env::home_dir)?
            .join("desktop-electron"))
    };
    #[cfg(windows)]
    let site_electron = if smoke && env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("site-migration") {
        Some(fixture_home()?.join("desktop-electron"))
    } else { electron.clone() };
    #[cfg(windows)]
    sites::migrate(&profile, site_electron.as_deref())?;
    #[cfg(windows)]
    let downloads = std::sync::Arc::new(downloads::History::new(profile.clone()).with_electron(electron.clone(), host.clone()));
    #[cfg(windows)]
    downloads.recover()?;
    app.manage(Browser {
        host: host.clone(),
        fixture,
        history_fixture,
        #[cfg(windows)]
        visits: history::History::new(profile.clone(), host.clone()).with_electron(electron.clone()),
        #[cfg(windows)]
        downloads,
        #[cfg(windows)]
        bookmarks: bookmarks::Bookmarks::new(profile.clone(), electron, host.clone()),
        profile,
        #[cfg(windows)]
        http: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(5))
            .build()?,
    });
    Ok(())
}

#[cfg(windows)]
fn browser_profile() -> io::Result<PathBuf> {
    crate::environment::hydra_home(env::var_os("HYDRA_HOME").as_deref(), env::home_dir)
        .map(|home| home.join("desktop-rust").join("browser"))
}

#[cfg(target_os = "macos")]
fn browser_profile() -> io::Result<PathBuf> {
    Err(io::Error::other("Native Browser is only available in the macOS smoke"))
}

pub(crate) fn bridge(app: &AppHandle, origin: &str) -> String {
    if app.try_state::<Browser>().is_none() {
        return String::new();
    }
    format!(
        "if (window.top === window && location.origin === {origin:?}) {{ const browserManagement = false; const browserPageControls = {windows}; const browserKeyboardShortcuts = {windows}; const browserSession = {windows}; const browserAnnotation = {windows}; const browserHistory = {windows}; const browserData = {windows}; const browserSiteSettings = {windows}; const browserAutofill = {windows}; const browserDownloads = {windows}; const browserAgentUploads = {windows}; const browserAgentDrops = {windows}; const browserCdpDiagnostics = {windows}; const browserBookmarks = {windows}; {} }}",
        include_str!("browser_bridge.js"),
        windows = cfg!(windows),
    )
}

pub(crate) fn forget_window(label: &str) {
    #[cfg(windows)]
    inflight::close_window(label);
    #[cfg(windows)]
    permissions::cancel(label);
    #[cfg(windows)]
    control::forget_window(label);
    let removed = WINDOWS.with_borrow_mut(|windows| windows.remove(label));
    #[cfg(windows)]
    if let Some(Some(tabs)) = &removed {
        tabs.downloads.cancel(None);
    }
    drop(removed);
}

#[cfg(windows)]
pub(crate) fn close_uploads() { upload::shutdown(); }

pub(crate) fn close_all() {
    #[cfg(windows)]
    {
        let labels=WINDOWS.with_borrow(|windows|windows.keys().cloned().collect::<Vec<_>>());
        for label in labels {inflight::close_window(&label);}
    }
    let windows = WINDOWS.with_borrow_mut(std::mem::take);
    #[cfg(windows)]
    for label in windows.keys() { permissions::cancel(label); }
    #[cfg(windows)]
    for tabs in windows.values().filter_map(Option::as_ref) {
        tabs.downloads.cancel(None);
    }
    drop(windows);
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
    #[cfg(windows)]
    SmokeShortcutGuard { capture: bool, #[serde(default)] inspector: bool },
    #[cfg(windows)]
    Autofill { request: vault::Request },
    #[cfg(windows)]
    Bookmarks,
    #[cfg(windows)]
    RemoveBookmark { id: String },
    #[cfg(windows)]
    SetBookmark { tab: u32, url: String, saved: bool },
    #[cfg(windows)]
    OpenBookmark { tab: u32, id: String },
    State,
    New,
    OpenLink { url: String },
    Navigate { tab: u32, url: String, #[serde(default, rename = "activeOnly")] active_only: bool },
    Select { tab: u32 },
    Close { tab: u32 },
    Duplicate { tab: u32 },
    CloseOthers { tab: u32 },
    CloseRight { tab: u32 },
    Back { tab: u32 },
    Forward { tab: u32 },
    Reload {
        tab: u32,
        #[cfg(windows)]
        #[serde(default, rename = "bypassCache")]
        bypass_cache: bool,
    },
    #[cfg(windows)]
    Find { tab: u32, query: String },
    #[cfg(windows)]
    FindStep { tab: u32, backwards: bool },
    #[cfg(windows)]
    PageZoom { tab: u32, action: page_controls::Zoom },
    #[cfg(windows)]
    SetMuted { tab: u32, muted: bool },
    Bounds { bounds: Bounds },
    #[cfg(windows)]
    BindSession { session: Option<String> },
    #[cfg(windows)]
    AgentPaused { tab: u32, paused: bool },
    #[cfg(windows)]
    SmokePopup { tab: u32 },
    #[cfg(windows)]
    HandleUserDialog { tab:u32, document:u32, id:String, accept:bool, #[serde(rename="promptText")] prompt_text:Option<String> },
    #[cfg(windows)]
    Sites,
    #[cfg(windows)]
    SetSite { site: sites::Site },
    #[cfg(windows)]
    RemoveSite { origin: String },
    #[cfg(windows)]
    ClearData { scope: data::Scope },
    #[cfg(windows)]
    BeginAnnotation { tab: u32 },
    #[cfg(windows)]
    QuickAnnotation { ticket: String },
    #[cfg(windows)]
    PollAnnotation { ticket: String },
    #[cfg(windows)]
    CancelAnnotation { ticket: String },
    #[cfg(windows)]
    SmokeAnnotationGesture { region: bool },
    #[cfg(windows)]
    SmokeAnnotationAsk { tab: u32, action: annotation::ask_fixture::Action },
    #[cfg(windows)]
    Visits,
    #[cfg(windows)]
    OpenVisit { id: String },
    #[cfg(windows)]
    RemoveVisit { id: String },
    #[cfg(windows)]
    ClearVisits,
    #[cfg(windows)]
    SmokeQuickAnnotation { tab: u32, zoom: bool },
    #[cfg(windows)]
    SmokePageMenu { click: bool, #[serde(default)] host: bool, #[serde(default)] menu: Option<String> },
    #[cfg(windows)]
    PickDownloadDirectory,
    #[cfg(windows)]
    Downloads,
    #[cfg(windows)]
    OpenDownload { id: String },
    #[cfg(windows)]
    RevealDownload { id: String },
    #[cfg(windows)]
    RemoveDownload { id: String },
    #[cfg(windows)]
    ClearDownloads,
    #[cfg(windows)]
    SmokeDownloadDirectory,
    #[cfg(windows)]
    SmokeDownloadClick { #[serde(rename = "cancelDialog")] cancel_dialog: Option<String> },
    #[cfg(windows)]
    SmokePermissionClick { allow: Option<bool>, frame: bool, synthetic: bool },
}

#[derive(Default)]
struct Tabs {
    pages: Vec<Page>,
    context: Option<WebContext>,
    active: Option<u32>,
    snapshot_revision: Cell<u64>,
    bounds: Bounds,
    #[cfg(windows)]
    session: Option<String>,
    #[cfg(windows)]
    agent_tabs: HashMap<String, u32>,
    agent_profiles: HashMap<String, PathBuf>,
    #[cfg(windows)]
    annotation: Option<annotation::Pending>,
    #[cfg(windows)]
    menu_annotation: Option<annotation::MenuSelection>,
    #[cfg(windows)]
    downloads: Rc<downloads::Ui>,
}

#[derive(Default)]
struct Signals {
    #[cfg(windows)]
    dialog: dialog::State,
    #[cfg(windows)]
    console: Rc<RefCell<agent_console::State>>,
    #[cfg(windows)]
    network: Rc<RefCell<agent_network::State>>,
    #[cfg(windows)]
    frame_permit: RefCell<Option<agent::cross_frame::Permit>>,
    #[cfg(windows)]
    scoped_find: RefCell<Option<agent::cross_frame::Observation>>,
    #[cfg(windows)]
    scoped_find_serial: Cell<u64>,
    title: RefCell<String>,
    favicon: RefCell<Option<String>>,
    favicon_serial: Cell<u32>,
    find_query: RefCell<String>,
    find_ready: Cell<bool>,
    find_failure: Cell<Option<i32>>,
    find_serial: Cell<u32>,
    feedback_context: Cell<Option<i64>>,
    loading: Cell<bool>,
    load_failed: Cell<bool>,
    blocked_host: Cell<bool>,
    blocked_host_request: Cell<bool>,
    document: Cell<u32>,
    paused: Cell<bool>,
    #[cfg(windows)]
    control_revision: Cell<u32>,
    #[cfg(windows)]
    viewport_override: Cell<Option<(u32,u32)>>,
    #[cfg(windows)]
    viewport_cleanup: RefCell<Option<Rc<Cell<bool>>>>,
    agent_origin: RefCell<Option<String>>,
    #[cfg(windows)]
    page_command: RefCell<Option<page_menu::Pending>>,
    #[cfg(windows)]
    popup: RefCell<popup::State>,
    #[cfg(windows)]
    page_menu_fixture: Cell<Option<page_menu::FixtureMenu>>,
    #[cfg(windows)]
    source: RefCell<Option<page_menu::Source>>,
    #[cfg(windows)]
    form_requests: page_controls::FormRequests,
    permission_used: Cell<bool>,
    permission_reset: Cell<bool>,
    permission_frames_ok: Cell<bool>,
}

#[cfg(windows)]
impl Signals {
    fn clear_agent_console(&self) {
        self.console.borrow_mut().clear();
        self.network.borrow_mut().suspend();
        self.frame_permit.borrow_mut().take();
        self.scoped_find.borrow_mut().take();
    }
}

struct Page {
    id: u32,
    #[cfg(windows)]
    agent_console: Option<agent_console::Subscription>,
    #[cfg(windows)]
    agent_network: Option<agent_network::Subscription>,
    view: WebView,
    signals: Rc<Signals>,
    agent_session: Option<String>,
    _agent_context: Option<WebContext>,
}

#[cfg(windows)]
impl Drop for Page {
    fn drop(&mut self) {
        if let Some(ticket) = self.signals.viewport_cleanup.borrow_mut().take() { ticket.set(false); }
        self.signals.dialog.cancel();
    }
}

#[cfg(windows)]
fn attach_agent_console(view: &WebView, signals: &Rc<Signals>) -> Result<agent_console::Subscription, String> {
    use wry::WebViewExtWindows;

    let browser = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let frame = agent::cdp(&browser, "Page.getFrameTree", json!({}))?;
    let frame_id = frame.pointer("/frameTree/frame/id").and_then(Value::as_str)
        .ok_or("Agent console diagnostics require a top frame")?;
    let owner = Rc::downgrade(signals);
    agent_console::attach(&browser, signals.console.clone(), frame_id,
        move || owner.upgrade().is_none_or(|signals| signals.paused.get()))
}

#[cfg(windows)]
fn attach_agent_network(view: &WebView, signals: &Rc<Signals>) -> Result<agent_network::Subscription, String> {
    use wry::WebViewExtWindows;
    let browser = unsafe {view.controller().CoreWebView2()}.map_err(|error|error.to_string())?;
    let frame = agent::cdp(&browser,"Page.getFrameTree",json!({}))?;
    let frame = frame.pointer("/frameTree/frame/id").and_then(Value::as_str).ok_or("Network observation requires the main frame")?;
    agent_network::attach(&browser,signals.network.clone(),frame,Rc::downgrade(signals))
}

fn host_destination(url: &Url, host: &Url) -> bool {
    // The launcher's loopback port is reserved even when a website uses another hostname.
    url.port_or_known_default() == host.port_or_known_default()
}

fn allowed(url: &Url, host: &Url, fixture: Option<&Url>) -> bool {
    !host_destination(url, host)
        && external_destination_allowed(url, host)
        && fixture.is_none_or(|fixture| url.origin() == fixture.origin())
}

#[cfg(windows)]
fn protect_host_requests(view: &WebView, host: Url, signals: Rc<Signals>) -> windows::core::Result<()> {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            ICoreWebView2_22,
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
                let mut address = PWSTR::null();
                let request = args.Request()?;
                request.Uri(&mut address)?;
                let Ok(url) = Url::parse(&take_pwstr(address)) else { return Ok(()); };
                if host_destination(&url, &host) {
                    let response = environment.CreateWebResourceResponse(
                        None, 403, w!("Forbidden"), w!("Cache-Control: no-store"),
                    )?;
                    args.SetResponse(&response)?;
                    signals.blocked_host_request.set(true);
                    return Ok(());
                }
                let mut context = Default::default();
                args.ResourceContext(&mut context)?;
                if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                    let mut method = PWSTR::null();
                    request.Method(&mut method)?;
                    if !matches!(take_pwstr(method).as_str(), "GET" | "HEAD") {
                        signals.form_requests.record(&url);
                    }
                }
                Ok(())
            })),
            &mut 0,
        )
    }
}

impl Browser {
    fn site_allowed(&self, url: &Url) -> bool {
        #[cfg(windows)]
        return sites::allowed(&self.profile, url).unwrap_or(false);
        #[cfg(target_os = "macos")]
        return true;
    }

    fn address(&self, input: &str) -> Result<Url, &'static str> {
        let url = crate::browser_address::parse(input)?;
        self.destination_allowed(&url)
            .then_some(url)
            .ok_or("This address cannot be opened in the embedded browser")
    }

    fn destination_allowed(&self,url:&Url) -> bool {
        (allowed(url,&self.host,self.fixture.as_ref())
            || self.history_fixture.as_ref().is_some_and(|fixture|allowed(url,&self.host,Some(fixture)))) && self.site_allowed(url)
    }
}

impl Tabs {
    #[cfg(windows)]
    fn select_remaining(&mut self) {
        if !self.pages.iter().any(|page| self.is_visible(page) && Some(page.id) == self.active) {
            self.active = self.pages.iter().rev().find(|page| self.is_visible(page)).map(|page| page.id);
        }
    }

    fn add(
        &mut self,
        window: &WebviewWindow,
        browser: &Browser,
        url: Option<Url>,
        session: Option<&str>,
    ) -> Result<u32, String> {
        self.add_page(window, browser, url, session, true, false)
    }

    fn add_page(
        &mut self,
        window: &WebviewWindow,
        browser: &Browser,
        url: Option<Url>,
        session: Option<&str>,
        select: bool,
        _paused: bool,
    ) -> Result<u32, String> {
        let mut agent_context = session.map(|session| {
            let profile = self.agent_profiles.entry(session.into()).or_insert_with(||
                browser.profile.join("agent").join(uuid::Uuid::new_v4().simple().to_string()));
            WebContext::new(Some(profile.clone()))
        });
        let context = agent_context.as_mut().unwrap_or_else(|| self.context
            .get_or_insert_with(|| WebContext::new(Some(browser.profile.clone()))));
        let signals = Rc::new(Signals::default());
        #[cfg(windows)]
        signals.paused.set(_paused);
        signals.document.set(NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed));
        if session.is_some() {
            *signals.agent_origin.borrow_mut() = url.as_ref().map(|url| url.origin().ascii_serialization());
        }
        let title = Rc::clone(&signals);
        let loading = Rc::clone(&signals);
        let blocked = Rc::clone(&signals);
        let host = browser.host.clone();
        let fixture = browser.fixture.clone();
        let history_fixture = browser.history_fixture.clone();
        #[cfg(windows)]
        let site_profile = browser.profile.clone();
        let agent = session.is_some();
        #[cfg(windows)]
        let visits = (!agent).then(|| browser.visits.clone());
        let id = NEXT_TAB.fetch_add(1, Ordering::Relaxed);
        #[cfg(windows)]
        let download_ui = Rc::clone(&self.downloads);
        // Build directly through Wry so website pages inherit no Tauri initialization scripts.
        let view = WebViewBuilder::new_with_web_context(context)
            .with_incognito(agent || browser.fixture.is_some())
            .with_visible(false)
            .with_focused(false)
            .with_devtools(cfg!(windows) && !agent)
            .with_general_autofill_enabled(false)
            .with_navigation_handler(move |destination| {
                if destination == "about:blank" && blocked.permission_reset.replace(false) { return true; }
                let Ok(url) = Url::parse(&destination) else {
                    return false;
                };
                if host_destination(&url, &host) {
                    blocked.blocked_host.set(true);
                }
                #[cfg(windows)]
                if !sites::allowed(&site_profile, &url).unwrap_or(false) {
                    return false;
                }
                let permitted = (allowed(&url, &host, fixture.as_ref())
                    || history_fixture.as_ref().is_some_and(|fixture|allowed(&url,&host,Some(fixture)))) && (!agent || blocked.paused.get()
                    || blocked.agent_origin.borrow().as_deref() == Some(url.origin().ascii_serialization().as_str()));
                #[cfg(windows)]
                if permitted && agent {
                    blocked.console.borrow_mut().navigation(blocked.document.get(), blocked.control_revision.get(),
                        blocked.agent_origin.borrow().as_deref());
                }
                permitted
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_permission_handler(|_| PermissionResponse::Deny)
            .with_download_started_handler(|_, _| cfg!(windows))
            .with_document_title_changed_handler(move |value| *title.title.borrow_mut() = value)
            .with_on_page_load_handler(move |event, _url| {
                #[cfg(not(windows))]
                loading.loading.set(matches!(event, PageLoadEvent::Started));
                if matches!(event, PageLoadEvent::Started) {
                    #[cfg(windows)]
                    loading.network.borrow_mut().clear();
                    #[cfg(windows)]
                    loading.dialog.cancel();
                    loading.document.set(NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed));
                    loading.permission_used.set(false);
                    *loading.favicon.borrow_mut() = None;
                    loading.find_query.borrow_mut().clear();
                    loading.find_ready.set(false);
                    loading.find_failure.set(None);
                    loading.find_serial.set(loading.find_serial.get().wrapping_add(1));
                    loading.feedback_context.set(None);
                    #[cfg(windows)]
                    if agent { download_ui.cancel_agent(id); }
                }
            })
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        #[cfg(windows)]
        protect_host_requests(&view, browser.host.clone(), Rc::clone(&signals))
            .map_err(|error| error.to_string())?;
        #[cfg(windows)]
        navigation::attach(&view, Rc::clone(&signals), visits).map_err(|error| error.to_string())?;
        #[cfg(windows)]
        dialog::attach(&view, id, session, Rc::clone(&signals))?;
        #[cfg(windows)]
        permissions::attach(&view, window.clone(), browser, id, Rc::clone(&signals), agent)?;
        #[cfg(windows)]
        page_controls::attach(&view, Rc::clone(&signals)).map_err(|error| error.to_string())?;
        #[cfg(windows)]
        page_controls::shortcuts(&view, window.clone(), id).map_err(|error| error.to_string())?;
        #[cfg(windows)]
        downloads::attach(&view, window.clone(), browser, id, Rc::clone(&signals), session, Rc::clone(&self.downloads))?;
        #[cfg(windows)]
        let agent_console = if agent {
            match attach_agent_console(&view, &signals) {
                Ok(subscription) => Some(subscription),
                Err(error) => {
                    eprintln!("hydra desktop: could not start Agent console diagnostics ({error})");
                    None
                }
            }
        } else {
            None
        };
        #[cfg(windows)]
        let agent_network = if agent {
            match attach_agent_network(&view,&signals) {
                Ok(subscription) => Some(subscription),
                Err(error) => {eprintln!("hydra desktop: could not start Agent network observation ({error})"); None}
            }
        } else {None};
        if let Some(url) = url {
            #[cfg(windows)]
            if agent {
                control::load_agent_url(&view, &signals, &url)?;
            } else {
                view.load_url(url.as_str()).map_err(|error| error.to_string())?;
            }
            #[cfg(not(windows))]
            view.load_url(url.as_str()).map_err(|error| error.to_string())?;
        }
        let page = Page { id, view, signals, agent_session: session.map(str::to_owned),
            #[cfg(windows)]
            agent_console,
            #[cfg(windows)]
            agent_network,
            _agent_context: agent_context };
        #[cfg(windows)]
        annotation::install_menu(&page, window).map_err(|error| error.to_string())?;
        #[cfg(windows)]
        autofill::install_menu(&page, window).map_err(|error| error.to_string())?;
        #[cfg(windows)]
        page_menu::install(&page, window).map_err(|error| error.to_string())?;
        #[cfg(windows)]
        popup::install(&page, window).map_err(|error| error.to_string())?;
        self.pages.push(page);
        if select { self.active = Some(id); }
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
        if let (Some(tab), Some(rect)) = (self.active, rect) {
            let page = &self.pages[self.index(tab)?];
            page.view.set_bounds(rect)?;
            page.view.set_visible(true)?;
        }
        Ok(())
    }

    fn snapshot(&self, window: &WebviewWindow) -> Result<Value, Box<dyn std::error::Error>> {
        let rows = self.pages.iter().filter(|page| self.is_visible(page)).map(|page| -> Result<Value, Box<dyn std::error::Error>> {
            let url = page.view.url()?;
            #[cfg(windows)]
            let url = page.signals.source.borrow().as_ref().map_or(url.clone(), |source| source.url.clone());
            #[cfg(windows)]
            let controls = page_controls::state(&page.view, &page.signals)?;
            #[cfg(windows)]
            let dialog = if page.agent_session.is_some() { dialog::detail(page)? } else { Value::Null };
            #[cfg(target_os = "macos")]
            let dialog = Value::Null;
            #[cfg(target_os = "macos")]
            let controls = json!({"zoomPercent":100,"muted":false,"playingAudio":false,"find":null});
            Ok(json!({
                "id": page.id, "url": if url == "about:blank" { "" } else { &url },
                "title": page.signals.title.borrow().as_str(),
                "loading": page.signals.loading.get(), "loadFailed": page.signals.load_failed.get(),
                "favicon":page.signals.favicon.borrow().as_deref(),
                "zoomPercent":controls["zoomPercent"],"muted":controls["muted"],"playingAudio":controls["playingAudio"],
                "canGoBack": page.view.can_go_back()?, "canGoForward": page.view.can_go_forward()?,
                "document": page.signals.document.get(), "find":controls["find"], "blockedHost": page.signals.blocked_host.get(),
                "blockedHostRequest": page.signals.blocked_host_request.get(),
                "agent": page.agent_session.is_some(), "agentPaused": page.signals.paused.get(),
                "dialog":dialog,
            }))
        }).collect::<Result<Vec<Value>, Box<dyn std::error::Error>>>()?;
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
        #[cfg(windows)]
        let download_status = self.downloads.status.borrow().clone();
        #[cfg(target_os = "macos")]
        let download_status: Option<String> = None;
        let revision = self.snapshot_revision.get() + 1;
        self.snapshot_revision.set(revision);
        let can_annotate = cfg!(windows) && self.bound_session().is_some()
            && !self.pages.iter().any(|page| Some(page.id) == self.active && page.signals.load_failed.get());
        Ok(json!({ "revision": revision, "active": self.active, "tabs": rows, "placement": placement, "downloadStatus":download_status, "canAnnotate": can_annotate }))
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
        #[cfg(windows)] policy: Option<annotation::ScreenshotPolicy>,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        match request {
            #[cfg(windows)]
            Request::SmokeShortcutGuard { .. } => return Err("Run the shortcut guard fixture outside the tab inventory".into()),
            #[cfg(windows)]
            Request::Sites => return Ok(serde_json::to_value(sites::list(&browser.profile)?)?),
            #[cfg(windows)]
            Request::SetSite { site } => {
                let origin = Url::parse(&site.origin)?.origin().ascii_serialization();
                sites::set(&browser.profile, site)?;
                self.invalidate_site_permissions(&origin)?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::RemoveSite { origin } => {
                sites::remove(&browser.profile, &origin)?;
                self.invalidate_site_permissions(&Url::parse(&origin)?.origin().ascii_serialization())?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::Autofill { .. } => unreachable!("vault requests execute outside the UI thread"),
            #[cfg(windows)]
            Request::PickDownloadDirectory | Request::Downloads | Request::OpenDownload { .. } | Request::RevealDownload { .. }
                | Request::RemoveDownload { .. } | Request::ClearDownloads | Request::SmokeDownloadDirectory => {
                return Err("Download management requires the native Host command".into());
            }
            #[cfg(windows)]
            Request::SmokeDownloadClick { cancel_dialog } => {
                let fixture = browser.fixture.as_ref().ok_or("The download fixture is unavailable")?;
                let tab = self.active.ok_or("The Browser fixture tab is missing")?;
                let page = &self.pages[self.index(tab)?];
                if page.agent_session.is_some() || Url::parse(&page.view.url()?)?.origin() != fixture.origin() {
                    return Err("The download click requires its owned fixture".into());
                }
                if let Some(dialog) = cancel_dialog {
                    let title = match dialog.as_str() {
                        "approval" => "Allow download?",
                        "save" => "Save download",
                        _ => return Err("The download fixture dialog is invalid".into()),
                    };
                    downloads::cancel_fixture_dialog(window, title)?;
                }
                page.view.evaluate_script("document.getElementById('download').click()")?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::SmokePermissionClick { allow, frame, synthetic } => {
                let fixture = browser.fixture.as_ref().ok_or("The permission fixture is unavailable")?;
                if env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() != Ok("permissions") {
                    return Err("The permission fixture is unavailable".into());
                }
                let page = &self.pages[self.index(self.active.ok_or("Select the permission fixture tab")?)?];
                if page.agent_session.is_some() || Url::parse(&page.view.url()?)?.origin() != fixture.origin() {
                    return Err("The permission gesture requires its personal fixture tab".into());
                }
                permissions::fixture_click(page, window, allow, frame, synthetic)?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::ClearData { scope } => {
                data::clear(scope, |scope| {
                    if let Some(page) = self.pages.iter().find(|page| page.agent_session.is_none()) {
                        data::clear_profile(&page.view, scope)
                    } else {
                        let context = self.context.get_or_insert_with(|| WebContext::new(Some(browser.profile.clone())));
                        let view = WebViewBuilder::new_with_web_context(context)
                            .with_incognito(browser.fixture.is_some())
                            .with_visible(false)
                            .with_focused(false)
                            .build_as_child(window).map_err(|error| error.to_string())?;
                        data::clear_profile(&view, scope)
                    }
                }, || browser.visits.clear().map_err(|error| error.to_string()),
                    || browser.downloads.clear().map_err(|error| error.to_string()))?;
                return Ok(Value::Null);
            }
            Request::State => {
                #[cfg(windows)]
                popup::drain_manual(self, window, browser)?;
                #[cfg(windows)]
                page_menu::drain(self, window, browser)?;
                #[cfg(windows)]
                self.cancel_stale_annotation();
                return self.snapshot(window);
            }
            #[cfg(windows)]
            Request::SmokePopup { tab } => return popup::smoke(self, window, browser, tab).map_err(Into::into),
            #[cfg(windows)]
            Request::Find { tab, query } => {
                self.require_manual(tab)?;
                let page = &self.pages[self.index(tab)?];
                if !query.is_empty() && page.signals.load_failed.get() {
                    return Err(navigation::FAILED_PAGE.into());
                }
                page_controls::find(&page.view, Rc::clone(&page.signals), query)?;
            }
            #[cfg(windows)]
            Request::FindStep { tab, backwards } => {
                self.require_manual(tab)?;
                let page = &self.pages[self.index(tab)?];
                if page.signals.load_failed.get() { return Err(navigation::FAILED_PAGE.into()); }
                page_controls::step(&page.view, backwards)?;
            }
            #[cfg(windows)]
            Request::PageZoom { tab, action } => {
                self.require_manual(tab)?;
                page_controls::zoom(self.view(tab)?, action)?;
            }
            #[cfg(windows)]
            Request::SetMuted { tab, muted } => {
                page_controls::mute(self.view(tab)?, muted)?;
            }
            Request::Bounds { bounds } => {
                self.bounds = bounds;
                #[cfg(windows)]
                self.cancel_stale_annotation();
                self.sync_visibility(window)?;
                return Ok(Value::Null);
            }
            Request::New => { self.add(window, browser, None, None)?; }
            Request::OpenLink { url } => {
                let Ok(url) = browser.address(&url) else {
                    return Ok(Value::Null);
                };
                self.add(window, browser, Some(url), None)?;
            }
            #[cfg(windows)]
            Request::Visits => return Ok(browser.visits.list()?),
            #[cfg(windows)]
            Request::RemoveVisit { id } => {
                browser.visits.remove(&id)?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::ClearVisits => {
                browser.visits.clear()?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::OpenVisit { id } => {
                let url = browser.visits.url(&id)?;
                if !allowed(&url, &browser.host, browser.fixture.as_ref()) {
                    return Err("The visit cannot be opened in this Browser".into());
                }
                self.add(window, browser, Some(url), None)?;
            }
            #[cfg(windows)]
            Request::Bookmarks => return Ok(browser.bookmarks.list()?),
            #[cfg(windows)]
            Request::RemoveBookmark { id } => {
                browser.bookmarks.remove(&id)?;
                bookmarks_changed(window.app_handle(), &browser.host);
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::SetBookmark { tab, url, saved } => {
                self.require_manual(tab)?;
                let page = &self.pages[self.index(tab)?];
                if page.view.url()? != url || page.signals.loading.get() || page.signals.load_failed.get() {
                    return Err("The page changed before the bookmark was saved".into());
                }
                browser.bookmarks.set(&url, &page.signals.title.borrow(), saved, page.signals.favicon.borrow().clone())?;
                bookmarks_changed(window.app_handle(), &browser.host);
            }
            #[cfg(windows)]
            Request::OpenBookmark { tab, id } => {
                self.require_manual(tab)?;
                let url = browser.address(browser.bookmarks.url(&id)?.as_str())?;
                self.view(tab)?.load_url(url.as_str())?;
            }
            Request::Navigate { tab, url, active_only } => {
                if active_only && self.active != Some(tab) {
                    return Err("The active Browser tab changed before navigation".into());
                }
                self.require_manual(tab)?;
                let url = browser.address(&url)?;
                #[cfg(windows)]
                self.pages[self.index(tab)?].signals.source.borrow_mut().take();
                self.view(tab)?.load_url(url.as_str())?
            }
            Request::Select { tab } => {
                self.index(tab)?;
                self.active = Some(tab);
            }
            Request::Close { tab } => {
                let index = self.index(tab)?;
                #[cfg(windows)]
                self.downloads.cancel(Some(tab));
                self.pages.remove(index);
                if self.active == Some(tab) {
                    self.active = self
                        .pages
                        .get(index)
                        .or_else(|| self.pages.last())
                        .map(|page| page.id);
                }
                #[cfg(windows)]
                self.select_remaining();
            }
            Request::Duplicate { tab } => {
                #[cfg(windows)]
                let source = self.pages[self.index(tab)?].signals.source.borrow().clone();
                #[cfg(windows)]
                if let Some(source) = source {
                    self.add_source(window, browser, source)?;
                    self.sync_visibility(window)?;
                    return self.snapshot(window);
                }
                let url = browser.address(&self.view(tab)?.url()?).ok();
                self.add(window, browser, url, None)?;
            }
            Request::CloseOthers { tab } => {
                self.index(tab)?;
                let session = self.bound_session().map(str::to_owned);
                #[cfg(windows)]
                for page in self.pages.iter().filter(|page| page.id != tab && page.agent_session.is_none()) {
                    self.downloads.cancel(Some(page.id));
                }
                self.pages.retain(|page| page.id == tab
                    || page.agent_session.as_deref().is_some_and(|owner| Some(owner) != session.as_deref()));
                self.active = Some(tab);
            }
            Request::CloseRight { tab } => {
                let index = self.index(tab)?;
                let session = self.bound_session().map(str::to_owned);
                #[cfg(windows)]
                for page in self.pages.iter().skip(index + 1).filter(|page| page.agent_session.is_none()) {
                    self.downloads.cancel(Some(page.id));
                }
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
            Request::Reload { tab, #[cfg(windows)] bypass_cache } => {
                self.require_manual(tab)?;
                let page = &self.pages[self.index(tab)?];
                #[cfg(windows)]
                let source = page.signals.source.borrow().clone();
                #[cfg(windows)]
                if let Some(source) = source {
                    source.render(page)?;
                    return self.snapshot(window);
                }
                #[cfg(windows)]
                page_controls::reload(window, browser, page, bypass_cache)?;
                #[cfg(not(windows))]
                {
                    browser.address(&page.view.url()?)?;
                    page.view.reload()?;
                }
            }
            #[cfg(windows)]
            Request::BindSession { session } => {
                if self.session != session {
                    if let Some(previous) = self.session.as_deref() { control::cancel_session_downloads(window.label(), previous); }
                }
                self.session = session.filter(|id| session_windows::valid_session_id(id));
                for page in &self.pages {
                    if page.agent_session.is_some() {
                        page.signals.dialog.set_active(page.agent_session.as_deref() == self.session.as_deref());
                    }
                }
                self.select_remaining();
                self.cancel_stale_annotation();
                self.sync_visibility(window)?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::AgentPaused { tab, paused } => {
                let page = &self.pages[self.index(tab)?];
                let session = page.agent_session.as_deref().ok_or("Select an Agent tab")?;
                if paused {
                    page.signals.control_revision.set(page.signals.control_revision.get().saturating_add(1));
                }
                if !paused {
                    page_controls::find(&page.view, Rc::clone(&page.signals), String::new())?;
                    *page.signals.agent_origin.borrow_mut() = Url::parse(&page.view.url()?).ok()
                        .map(|url| url.origin().ascii_serialization());
                }
                if paused {
                    control::revoke_session_control(window.label(), session);
                    control::cancel_session_downloads(window.label(), session);
                }
                page.signals.clear_agent_console();
                dialog::user_control(page, paused);
                if paused { agent::viewport::clear(page)?; }
                if paused { agent::clear_feedback(page); }
            }
            #[cfg(windows)]
            Request::HandleUserDialog { tab, document, id, accept, prompt_text } => {
                if self.active != Some(tab) || self.bounds.rect(window)?.is_none() {
                    return Err("Select the visible Browser tab to answer its dialog".into());
                }
                let page = &self.pages[self.index(tab)?];
                dialog::handle_user(page, document, &id, accept, prompt_text)?;
            }
            #[cfg(windows)]
            Request::BeginAnnotation { tab } => {
                if self.active != Some(tab) || self.bounds.rect(window)?.is_none() {
                    return Err("Select the visible Browser tab to annotate it".into());
                }
                self.require_manual(tab)?;
                self.clear_annotation();
                let session = self.bound_session().ok_or("Open a chat before annotating a website")?;
                let page = &self.pages[self.index(tab)?];
                let policy = policy.ok_or("The Browser annotation setting is unavailable")?;
                page.view.focus().map_err(|error| error.to_string())?;
                let pending = annotation::Pending::start(page, session, policy)?;
                let result = json!(pending.ticket);
                self.annotation = Some(pending);
                return Ok(result);
            }
            #[cfg(windows)]
            Request::QuickAnnotation { ticket } => {
                let source = self.menu_annotation.take_if(|source| source.ticket() == ticket)
                    .ok_or("The Browser context selection has expired")?;
                let policy = policy.ok_or("The Browser annotation setting is unavailable")?;
                return source.start(self, window, policy).map(|ticket| json!(ticket)).map_err(Into::into);
            }
            #[cfg(windows)]
            Request::PollAnnotation { ticket } => {
                self.cancel_stale_annotation();
                let Some(pending) = self.annotation.as_ref().filter(|pending| pending.ticket == ticket) else {
                    return Ok(json!({"pending":false}));
                };
                let result = pending.poll(&self.pages[self.index(pending.tab)?], window);
                if result.as_ref().map_or(true, |value| value["pending"] != true) {
                    self.clear_annotation();
                }
                return Ok(result?);
            }
            #[cfg(windows)]
            Request::CancelAnnotation { ticket } => {
                if self.annotation.as_ref().is_some_and(|pending| pending.ticket == ticket) {
                    self.clear_annotation();
                }
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::SmokeAnnotationAsk { tab, action } => {
                let fixture = browser.fixture.as_ref().ok_or("The annotation Ask fixture is unavailable")?;
                return annotation::ask_fixture::run(self, window, fixture, tab, action, policy).map_err(Into::into);
            }
            #[cfg(windows)]
            Request::SmokeAnnotationGesture { region } => {
                self.cancel_stale_annotation();
                let pending = self.annotation.as_ref().ok_or("Start the fixture annotation first")?;
                let page = &self.pages[self.index(pending.tab)?];
                let fixture = browser.fixture.as_ref().ok_or("Annotation gestures are available only in the Browser smoke")?;
                let url = Url::parse(&page.view.url()?)?;
                if url.origin() != fixture.origin() {
                    return Err("The annotation gesture requires the Browser fixture origin".into());
                }
                annotation::fixture_gesture(page, region)?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::SmokeQuickAnnotation { tab, zoom } => {
                let page = &self.pages[self.index(tab)?];
                let fixture = browser.fixture.as_ref().ok_or("The context menu fixture is unavailable")?;
                let url = Url::parse(&page.view.url()?)?;
                if url.origin() != fixture.origin() {
                    return Err("The context menu requires the Browser fixture origin".into());
                }
                annotation::fixture_context_menu(page, zoom)?;
                return Ok(Value::Null);
            }
            #[cfg(windows)]
            Request::SmokePageMenu { click, host, menu } => {
                let fixture = browser.fixture.as_ref().ok_or("The page menu fixture is unavailable")?;
                let tab = self.active.ok_or("The fixture tab has closed")?;
                let page = &self.pages[self.index(tab)?];
                if page.signals.source.borrow().is_none() && Url::parse(&page.view.url()?)?.origin() != fixture.origin() {
                    return Err("The page menu requires the Browser fixture origin".into());
                }
                return Ok(page_menu::fixture(page, click, host, menu.as_deref(), &browser.host)?);
            }
        }
        #[cfg(windows)]
        self.cancel_stale_annotation();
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

    #[cfg(windows)]
    fn invalidate_site_permissions(&self, origin: &str) -> Result<(), String> {
        permissions::changed();
        let revoke = |tabs: &Tabs| -> Result<(), String> {
            for page in &tabs.pages {
                if page.agent_session.is_none() && page.signals.permission_used.get()
                    && Url::parse(&page.view.url().map_err(|error| error.to_string())?).is_ok_and(|url| url.origin().ascii_serialization() == origin) {
                    // Replacing the document stops active capture even when the site's access rule blocks reload.
                    page.signals.permission_reset.set(true);
                    page.view.load_url("about:blank").map_err(|error| error.to_string())?;
                    page.signals.permission_used.set(false);
                    page.signals.document.set(NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed));
                }
            }
            Ok(())
        };
        revoke(self)?;
        WINDOWS.with_borrow(|windows| {
            for tabs in windows.values().filter_map(Option::as_ref) { revoke(tabs)?; }
            Ok(())
        })
    }

    fn bound_session(&self) -> Option<&str> {
        #[cfg(windows)]
        return self.session.as_deref();
        #[cfg(target_os = "macos")]
        return None;
    }

    #[cfg(windows)]
    fn clear_annotation(&mut self) {
        if let Some(pending) = self.annotation.take() {
            if let Some(page) = self.pages.iter().find(|page| page.id == pending.tab) {
                pending.cancel(page);
            }
        }
    }

    #[cfg(windows)]
    fn cancel_stale_annotation(&mut self) {
        if self.menu_annotation.as_ref().is_some_and(|selection| !selection.current(self)) {
            self.menu_annotation = None;
        }
        if self.annotation.as_ref().is_some_and(|pending| {
            self.active != Some(pending.tab) || self.bound_session() != Some(pending.session.as_str())
                || !self.bounds.visible || !self.bounds.present || self.bounds.tab_menu_open
                || self.index(pending.tab).map_or(true, |index| !pending.current(&self.pages[index]))
                || self.require_manual(pending.tab).is_err()
        }) {
            self.clear_annotation();
        }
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
    #[cfg(windows)]
    if let Request::SmokeShortcutGuard { capture, inspector } = request {
        return shortcut_guard_smoke::run(window, capture, inspector).await;
    }
    #[cfg(windows)]
    if let Request::Autofill { request } = request {
        let directory = browser.profile.clone();
        return tauri::async_runtime::spawn_blocking(move || vault::execute(&directory, request))
            .await.map_err(|_| "The Browser vault operation was interrupted".to_owned())?;
    }
    #[cfg(windows)]
    if let Request::OpenLink { url } = &request {
        let target = crate::sign_in::external_link(url, &browser.host)?;
        if crate::sign_in::is_supported_authorization(&target)
            || crate::sign_in::browser_link_opens_in_system(&browser.http, &browser.host, &target).await?
        {
            crate::sign_in::launch_system_browser(target).await?;
            return Ok(Value::Null);
        }
    }
    #[cfg(windows)]
    let policy = if matches!(&request, Request::BeginAnnotation { .. } | Request::QuickAnnotation { .. }
        | Request::SmokeAnnotationAsk { action: annotation::ask_fixture::Action::Start { .. }, .. }) {
        Some(annotation::ScreenshotPolicy::load(&browser.host).await?)
    } else {
        None
    };
    #[cfg(windows)]
    {
        match &request {
            Request::SmokeDownloadDirectory => {
                if browser.fixture.is_none() { return Err("The download fixture is unavailable".into()) }
                return Ok(json!(fixture_home().map_err(|error| error.to_string())?.join("saved-downloads")));
            }
            Request::Downloads => return browser.downloads.list().map_err(|error| error.to_string()),
            Request::RemoveDownload { id } => return browser.downloads.remove(id).map(|_| Value::Null).map_err(|error| error.to_string()),
            Request::ClearDownloads => return browser.downloads.clear().map(|_| Value::Null).map_err(|error| error.to_string()),
            Request::OpenDownload { id } => return browser.downloads.open(id).map(|_| Value::Null).map_err(|error| error.to_string()),
            Request::RevealDownload { id } => return browser.downloads.reveal(id).map(|_| Value::Null).map_err(|error| error.to_string()),
            Request::PickDownloadDirectory => {
                let settings = downloads::settings(&browser.host).await?;
                let (send, receive) = tokio::sync::oneshot::channel();
                let owner = window.clone();
                window.run_on_main_thread(move || {
                    let result = downloads::pick_directory(&owner, &settings);
                    let _ = send.send(result);
                }).map_err(|error| error.to_string())?;
                return receive.await.map_err(|_| "The download folder chooser was interrupted".to_string())?;
            }
            _ => {}
        }
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    let owner = window.clone();
    window
        .run_on_main_thread(move || {
            if !session_windows::trusted(&owner,&owner.state::<Browser>().host) {
                let _=send.send(Err("Browser controls are unavailable to this window".into()));
                return;
            }
            #[cfg(windows)]
            inflight::intercept_ui(owner.label(), &request);
            let label=owner.label().to_owned();
            let action:Box<dyn FnOnce()>=Box::new(move || {
                let result = dispatch(&owner, request, #[cfg(windows)] policy);
                let _ = send.send(result);
            });
            #[cfg(windows)]
            match inflight::defer(&label,action) { Ok(())=>{}, Err(action)=>action() }
            #[cfg(not(windows))]
            { let _=label; action(); }
        })
        .map_err(|error| error.to_string())?;
    receive
        .await
        .map_err(|_| "Browser window has closed".to_owned())?
}

fn dispatch(owner: &WebviewWindow, request: Request, #[cfg(windows)] policy: Option<annotation::ScreenshotPolicy>) -> Result<Value, String> {
    if !session_windows::trusted(owner,&owner.state::<Browser>().host) {
        return Err("Browser controls are unavailable to this window".into());
    }
    with_tabs(owner, |tabs, browser| tabs.dispatch(owner, browser, request, #[cfg(windows)] policy).map_err(|error| error.to_string()))
}

fn with_tabs<T>(owner: &WebviewWindow, run: impl FnOnce(&mut Tabs, &Browser) -> Result<T, String>) -> Result<T, String> {
    let browser = owner.state::<Browser>();
    let label = owner.label();
    if owner.get_webview_window(label).is_none() {
        return Err("Browser window has closed".into());
    }
    // WebView2 creation and protocol waits pump native messages while this call owns the tabs.
    let mut tabs = WINDOWS
        .with_borrow_mut(|windows| {
            windows
                .entry(label.to_owned())
                .or_insert_with(|| Some(Tabs::default()))
                .take()
        })
        .ok_or("Browser window is busy")?;
    #[cfg(windows)]
    let lease=match inflight::WindowLease::new(label) {
        Ok(lease)=>lease,
        Err(error)=>{
            WINDOWS.with_borrow_mut(|windows|{if let Some(slot)=windows.get_mut(label) {*slot=Some(tabs);}});
            return Err(error);
        }
    };
    let result = run(&mut tabs, &browser);
    #[cfg(windows)]
    let result=result.and_then(|value| {inflight::check_window(label)?; Ok(value)});
    let closed=owner.get_webview_window(label).is_none();
    let removed = WINDOWS.with_borrow_mut(|windows| {
        if let Some(slot) = windows.get_mut(label) {
            *slot = Some(tabs);
            None
        } else {
            Some(tabs)
        }
    });
    drop(removed);
    #[cfg(windows)]
    // Deferred UI requests need the restored inventory before they acknowledge state.
    drop(lease);
    if closed || owner.get_webview_window(label).is_none() { return Err("Browser window has closed".into()); }
    result
}

#[cfg(windows)]
fn manual_download_owner(owner: &WebviewWindow, tab: u32, document: u32) -> bool {
    if !session_windows::trusted(owner, &owner.state::<Browser>().host) {
        return false;
    }
    WINDOWS.with(|windows| windows.try_borrow().ok().is_some_and(|windows| {
        windows.get(owner.label()).and_then(Option::as_ref).is_some_and(|tabs| {
            tabs.active == Some(tab) && tabs.bounds.visible && tabs.bounds.present && !tabs.bounds.tab_menu_open
                && tabs.pages.iter().any(|page| page.id == tab && page.agent_session.is_none()
                    && page.signals.document.get() == document)
        })
    }))
}

#[cfg(windows)]
fn shortcut_target(label: &str, tab: u32) -> Option<shortcut::Target> {
    WINDOWS.with(|windows| {
        let windows = windows.try_borrow().ok()?;
        let tabs = windows.get(label)?.as_ref()?;
        let page = &tabs.pages[tabs.index(tab).ok()?];
        (tabs.active == Some(tab) && tabs.bounds.visible && tabs.bounds.present && !tabs.bounds.tab_menu_open)
            .then(|| shortcut::Target { tab, document: page.signals.document.get(), session: tabs.session.clone() })
    })
}

#[cfg(windows)]
fn apply_shortcut(window: &WebviewWindow, target: shortcut::Target, action: shortcut::Action) -> Result<(), String> {
    use shortcut::Action;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC;
    if !session_windows::trusted(window, &window.state::<Browser>().host) { return Err("Browser shortcut window is unavailable".into()); }
    with_tabs(window, |tabs, browser| {
        let active = tabs.active.ok_or("The Browser shortcut tab has closed")?;
        let page = &tabs.pages[tabs.index(active)?];
        let current = shortcut::Target {tab:active,document:page.signals.document.get(),session:tabs.session.clone()};
        let manual = tabs.require_manual(active).is_ok();
        if !target.current(&current, tabs.bounds.rect(window).map_err(|error| error.to_string())?.is_some(), manual)
            || !action.allowed(manual, page.agent_session.is_none()) {
            return Err("The Browser shortcut tab, document or conversation changed".into());
        }
        if page.signals.load_failed.get() && matches!(action, Action::Find | Action::Bookmark) {
            return Ok(());
        }
        let request = match action {
            Action::New => {
                let snapshot = tabs.dispatch(window, browser, Request::New, None).map_err(|error| error.to_string())?;
                window.eval(format!(
                    "window.dispatchEvent(new CustomEvent('hydra:browser-tab-opened', {{detail:{snapshot}}}))"
                )).map_err(|error| error.to_string())?;
                window.with_webview(|shell| unsafe {
                    let _ = shell.controller().MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }).map_err(|error| error.to_string())?;
                return Ok(());
            }
            Action::Close => Some(Request::Close {tab:active}),
            Action::Cycle {backwards} => {
                let ids=tabs.pages.iter().filter(|page|tabs.is_visible(page)).map(|page|page.id).collect::<Vec<_>>();
                shortcut::cycle(&ids,active,backwards).map(|tab|Request::Select {tab})
            }
            Action::SelectIndex(index) => tabs.pages.iter().filter(|page| tabs.is_visible(page))
                .nth(index).map(|page| Request::Select { tab: page.id }),
            Action::Bookmark => {
                let url=page.view.url().map_err(|error|error.to_string())?;
                let saved=browser.bookmarks.list().map_err(|error|error.to_string())?.as_array()
                    .is_some_and(|entries|entries.iter().any(|entry|entry["url"]==url));
                Some(Request::SetBookmark {tab:active,url,saved:!saved})
            }
            Action::DeveloperTools => {
                page_menu::developer_tools(page)?;
                None
            }
            Action::Address | Action::Find => {
                let event=if action==Action::Address {"hydra:focus-browser-address"} else {"hydra:find-page"};
                window.with_webview(|shell| unsafe {let _=shell.controller().MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);}).map_err(|error|error.to_string())?;
                window.eval(format!("window.dispatchEvent(new Event({event:?}))")).map_err(|error|error.to_string())?;
                None
            }
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                let zoom=match action {Action::ZoomIn=>page_controls::Zoom::In,Action::ZoomOut=>page_controls::Zoom::Out,_=>page_controls::Zoom::Reset};
                page_controls::zoom(&page.view,zoom).map_err(|error|error.to_string())?;
                None
            }
        };
        if let Some(request)=request {tabs.dispatch(window,browser,request,None).map_err(|error|error.to_string())?;}
        if action==Action::Close && tabs.active.is_none() {
            window.with_webview(|shell| unsafe {let _=shell.controller().MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);}).map_err(|error|error.to_string())?;
        } else if matches!(action,Action::Close|Action::Cycle {..}|Action::SelectIndex(_)) {
            if let Some(tab)=tabs.active {tabs.view(tab)?.focus().map_err(|error|error.to_string())?;}
        }
        let event=if tabs.pages.iter().any(|page|tabs.is_visible(page)) {"hydra:browser-tab-state-changed"} else {"hydra:browser-tabs-empty"};
        window.eval(format!("window.dispatchEvent(new Event({event:?}))")).map_err(|error|error.to_string())?;
        Ok(())
    })
}

#[cfg(windows)]
fn bookmarks_changed(app: &AppHandle, host: &Url) {
    for shell in app.webview_windows().into_values() {
        if session_windows::trusted(&shell, host) {
            let _ = shell.eval("window.dispatchEvent(new Event('hydra:browser-bookmarks-changed'))");
        }
    }
}

#[cfg(windows)]
fn agent_download_owner(window: &WebviewWindow, owner: &download_permissions::Owner,
    tab: u32, document: u32, origin: &str) -> bool {
    let browser = window.state::<Browser>();
    if window.label() != owner.window() || !session_windows::trusted(window, &browser.host) { return false; }
    WINDOWS.with(|windows| windows.try_borrow().ok().is_some_and(|windows|
        windows.get(window.label()).and_then(Option::as_ref).is_some_and(|tabs|
            tabs.session.as_deref() == Some(owner.session())
                && !tabs.pages.iter().any(|page| page.agent_session.as_deref() == Some(owner.session()) && page.signals.paused.get())
                && tabs.pages.iter().any(|page| page.id == tab && page.agent_session.as_deref() == Some(owner.session())
                    && page.signals.document.get() == document && !page.signals.paused.get()
                    && page.view.url().ok().and_then(|address| Url::parse(&address).ok()).is_some_and(|url|
                        matches!(url.scheme(), "http" | "https") && url.origin().ascii_serialization() == origin && browser.site_allowed(&url))))))
}
