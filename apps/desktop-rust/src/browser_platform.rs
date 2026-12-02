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

static NEXT_TAB: AtomicU32 = AtomicU32::new(1);
thread_local! {
    static WINDOWS: RefCell<HashMap<String, Option<Tabs>>> = RefCell::default();
}

pub struct Browser {
    host: Url,
    fixture: Url,
    profile: PathBuf,
}

pub(crate) fn fixture_url() -> Result<Url, Box<dyn std::error::Error>> {
    Ok(Url::parse(&env::var("HYDRA_DESKTOP_BROWSER_FIXTURE")?)?)
}

pub(crate) fn profile() -> io::Result<PathBuf> {
    env::var_os("HYDRA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::other("Native Browser smoke needs an absolute fixture HYDRA_HOME")
        })
}

pub(crate) fn initialize(app: &AppHandle, host: &Url) -> Result<(), Box<dyn std::error::Error>> {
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
        fixture,
        profile: profile()?.join("browser-fixture"),
    });
    Ok(())
}

pub(crate) fn bridge(app: &AppHandle, origin: &str) -> String {
    if app.try_state::<Browser>().is_none() {
        return String::new();
    }
    format!(
        "if (window.top === window && location.origin === {origin:?}) {{ const browserManagement = false; {} }}",
        include_str!("browser_bridge.js"),
    )
}

pub(crate) fn forget_window(label: &str) {
    let removed = WINDOWS.with_borrow_mut(|windows| windows.remove(label));
    drop(removed);
}

pub(crate) fn close_all() {
    let windows = WINDOWS.with_borrow_mut(std::mem::take);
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
    State,
    New,
    OpenLink { url: String },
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
}

#[derive(Default)]
struct Tabs {
    pages: Vec<Page>,
    context: Option<WebContext>,
    active: Option<u32>,
    bounds: Bounds,
}

#[derive(Default)]
struct Signals {
    title: RefCell<String>,
    loading: Cell<bool>,
    blocked_host: Cell<bool>,
}

struct Page {
    id: u32,
    view: WebView,
    signals: Rc<Signals>,
}

fn allowed(url: &Url, host: &Url, fixture: &Url) -> bool {
    url.origin() == fixture.origin() && external_destination_allowed(url, host)
}

impl Browser {
    fn address(&self, input: &str) -> Result<Url, &'static str> {
        let input = input.trim();
        if input.len() <= 4_096 && !input.chars().any(char::is_control) {
            if let Ok(url) = Url::parse(input) {
                if allowed(&url, &self.host, &self.fixture) {
                    return Ok(url);
                }
            }
        }
        Err("This address cannot be opened in the embedded browser")
    }
}

impl Tabs {
    fn add(
        &mut self,
        window: &WebviewWindow,
        browser: &Browser,
        url: Option<Url>,
    ) -> Result<(), String> {
        let context = self
            .context
            .get_or_insert_with(|| WebContext::new(Some(browser.profile.clone())));
        let signals = Rc::new(Signals::default());
        let title = Rc::clone(&signals);
        let loading = Rc::clone(&signals);
        let blocked = Rc::clone(&signals);
        let host = browser.host.clone();
        let fixture = browser.fixture.clone();
        // Build directly through Wry so website pages inherit no Tauri initialization scripts.
        let view = WebViewBuilder::new_with_web_context(context)
            .with_incognito(true)
            .with_visible(false)
            .with_focused(false)
            .with_devtools(false)
            .with_general_autofill_enabled(false)
            .with_navigation_handler(move |destination| {
                let Ok(url) = Url::parse(&destination) else {
                    return false;
                };
                if url.origin() == host.origin() {
                    blocked.blocked_host.set(true);
                }
                allowed(&url, &host, &fixture)
            })
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_permission_handler(|_| PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_document_title_changed_handler(move |value| *title.title.borrow_mut() = value)
            .with_on_page_load_handler(move |event, _| {
                loading.loading.set(matches!(event, PageLoadEvent::Started))
            })
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        if let Some(url) = url {
            view.load_url(url.as_str())
                .map_err(|error| error.to_string())?;
        }
        let id = NEXT_TAB.fetch_add(1, Ordering::Relaxed);
        self.pages.push(Page { id, view, signals });
        self.active = Some(id);
        Ok(())
    }

    fn index(&self, tab: u32) -> Result<usize, &'static str> {
        self.pages
            .iter()
            .position(|page| page.id == tab)
            .ok_or("Browser tab has closed")
    }

    fn view(&self, tab: u32) -> Result<&WebView, &'static str> {
        Ok(&self.pages[self.index(tab)?].view)
    }

    fn sync_visibility(&self, window: &WebviewWindow) -> Result<(), Box<dyn std::error::Error>> {
        let rect = self.bounds.rect(window)?;
        for page in &self.pages {
            if Some(page.id) != self.active || rect.is_none() {
                page.view.set_visible(false)?;
            }
        }
        if let (Some(tab), Some(rect)) = (self.active, rect) {
            let view = self.view(tab)?;
            view.set_bounds(rect)?;
            view.set_visible(true)?;
        }
        Ok(())
    }

    fn snapshot(&self, window: &WebviewWindow) -> Result<Value, Box<dyn std::error::Error>> {
        let rows = self.pages.iter().map(|page| {
            let url = page.view.url()?;
            Ok(json!({
                "id": page.id, "url": if url == "about:blank" { "" } else { &url },
                "title": page.signals.title.borrow().as_str(),
                "loading": page.signals.loading.get(), "loadFailed": false,
                "zoomPercent": 100, "muted": false, "playingAudio": false,
                "canGoBack": page.view.can_go_back()?, "canGoForward": page.view.can_go_forward()?,
                "document": 0, "find": null, "blockedHost": page.signals.blocked_host.get(),
            }))
        }).collect::<Result<Vec<Value>, wry::Error>>()?;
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

    fn dispatch(
        &mut self,
        window: &WebviewWindow,
        browser: &Browser,
        request: Request,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        match request {
            Request::State => return self.snapshot(window),
            Request::Bounds { bounds } => {
                if !bounds.present {
                    self.pages.clear();
                    self.active = None;
                }
                self.bounds = bounds;
                self.sync_visibility(window)?;
                return Ok(Value::Null);
            }
            Request::New => self.add(window, browser, None)?,
            Request::OpenLink { url } => {
                let Ok(url) = browser.address(&url) else {
                    return Ok(Value::Null);
                };
                self.add(window, browser, Some(url))?;
            }
            Request::Navigate { tab, url } => {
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
                let url = browser.address(&self.view(tab)?.url()?).ok();
                self.add(window, browser, url)?;
            }
            Request::CloseOthers { tab } => {
                self.index(tab)?;
                self.pages.retain(|page| page.id == tab);
                self.active = Some(tab);
            }
            Request::CloseRight { tab } => {
                let index = self.index(tab)?;
                self.pages.truncate(index + 1);
                if !self.pages.iter().any(|page| Some(page.id) == self.active) {
                    self.active = Some(tab);
                }
            }
            Request::Back { tab } => self.view(tab)?.go_back()?,
            Request::Forward { tab } => self.view(tab)?.go_forward()?,
            Request::Reload { tab } => self.view(tab)?.reload()?,
        }
        self.sync_visibility(window)?;
        self.snapshot(window)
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
    let result = tabs
        .dispatch(owner, &browser, request)
        .map_err(|error| error.to_string());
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
