//! User-controlled browser tabs attached to trusted Linux desktop windows.
mod bookmarks;
mod download_history;
mod downloads;
mod favicon;
mod find;
mod inspector;
mod page_source;
mod page_zoom;
mod profile_store;
mod selection;
mod uploads;
mod visit_history;
mod website_menu;

use crate::sign_in::{external_destination_allowed, external_link};
use std::{
    cell::RefCell,
    collections::HashMap,
    net::IpAddr,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    rc::Rc,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};

use gtk::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State, Url, WebviewWindow};
use webkit2gtk::{
    ContextMenuAction, ContextMenuItem, ContextMenuItemExt, CookieManagerExt, CookiePersistentStorage,
    FaviconDatabaseExt, NavigationPolicyDecision,
    NavigationPolicyDecisionExt, PermissionRequestExt, PolicyDecisionExt, PolicyDecisionType,
    SettingsExt, URIRequestExt, URIResponseExt, UserContentManager, UserMediaPermissionRequestExt, WebContext, WebContextExt, WebInspectorExt, WebResourceExt, WebView, WebViewExt, WebsiteDataManager,
    WebsiteDataManagerExtManual, WebsiteDataTypes,
};

static NEXT_TAB: AtomicU32 = AtomicU32::new(1);

#[derive(Clone)]
pub struct Browser {
    data_directory: PathBuf,
    http: reqwest::Client,
    history: Arc<download_history::History>,
    visits: Arc<visit_history::VisitHistory>,
    bookmarks: Arc<bookmarks::Bookmarks>,
    page_zoom: Arc<page_zoom::Zoom>,
    mock_capture: bool,
}

#[derive(Default)]
struct GtkBrowser {
    context: Option<WebContext>,
    windows: HashMap<String, Tabs>,
}

thread_local! {
    static GTK_BROWSER: RefCell<GtkBrowser> = RefCell::default();
}

#[derive(Default)]
struct Tabs {
    overlay: Option<gtk::Overlay>,
    items: Vec<Page>,
    active: Option<u32>,
    bounds: Bounds,
    controls_focused: bool,
    downloads: Rc<downloads::Ui>,
    smoke_capture_next_search: bool,
}

struct Page {
    id: u32,
    view: WebView,
    find: find::Find,
    icon: Rc<RefCell<favicon::Icon>>,
    source: Option<page_source::Document>,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    visible: bool,
    present: bool,
    #[serde(default, rename = "tabMenuOpen")]
    tab_menu_open: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    State,
    New,
    OpenLink { url: String },
    #[serde(skip)]
    OpenPageSource { document: page_source::Document },
    PickDownloadDirectory,
    Downloads,
    OpenDownload { id: String },
    RemoveDownload { id: String },
    Visits,
    OpenVisit { id: String },
    RemoveVisit { id: String },
    Bookmarks,
    SetBookmark { tab: u32, url: String, saved: bool },
    OpenBookmark { tab: u32, id: String },
    RemoveBookmark { id: String },
    ClearData { scope: ClearScope },
    Select { tab: u32 },
    Close { tab: u32 },
    Duplicate { tab: u32 },
    CloseOthers { tab: u32 },
    CloseRight { tab: u32 },
    Navigate { tab: u32, url: String },
    Back { tab: u32 },
    Forward { tab: u32 },
    Reload {
        tab: u32,
        #[serde(default)]
        bypass_cache: bool,
    },
    Find { tab: u32, query: String },
    FindStep { tab: u32, backwards: bool },
    PageZoom { tab: u32, action: PageZoomAction },
    SetMuted { tab: u32, muted: bool },
    FocusControls { focused: bool },
    Bounds { bounds: Bounds },
}

pub(crate) use page_zoom::Action as PageZoomAction;

#[derive(Clone, Copy)]
pub(crate) enum Shortcut {
    Address,
    Inspector,
    New,
    Close,
    Reload { bypass_cache: bool },
    Cycle { backwards: bool },
    Select(usize),
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClearScope {
    All,
    History,
    SiteData,
    Cache,
    Downloads,
}

impl ClearScope {
    fn website_data(self) -> WebsiteDataTypes {
        use WebsiteDataTypes as Data;
        match self {
            Self::SiteData => {
                Data::COOKIES
                    | Data::LOCAL_STORAGE
                    | Data::INDEXEDDB_DATABASES
                    | Data::SERVICE_WORKER_REGISTRATIONS
                    | Data::WEBSQL_DATABASES
            }
            Self::Cache => Data::MEMORY_CACHE | Data::DISK_CACHE | Data::DOM_CACHE,
            Self::All => Data::ALL,
            Self::History | Self::Downloads => Data::empty(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PageState {
    id: u32,
    url: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    favicon: Option<String>,
    loading: bool,
    load_failed: bool,
    zoom_percent: u16,
    muted: bool,
    playing_audio: bool,
    can_go_back: bool,
    can_go_forward: bool,
    document: u32,
    find: Option<find::FindResult>,
}

pub fn initialize(app: &AppHandle, origin: &str, mock_capture: bool) -> Result<(), Box<dyn std::error::Error>> {
    app.add_capability(
        json!({
            "identifier": "hydra-browser-chrome",
            "local": false,
            "remote": { "urls": [format!("{origin}/*")] },
            "webviews": ["main", "session-popout-*"],
            "permissions": ["allow-native-browser"],
        })
        .to_string(),
    )?;
    let data_directory = app.path().app_data_dir()?.join("browser");
    let legacy_home = std::env::var_os("HYDRA_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| app.path().home_dir().ok().map(|home| home.join(".hydra")))
        .map(|home| home.join("desktop-electron"));
    app.manage(Browser {
        mock_capture,
        history: Arc::new(download_history::History::new(
            data_directory.clone(),
            legacy_home.clone(),
        )),
        visits: Arc::new(visit_history::VisitHistory::new(
            data_directory.clone(),
            legacy_home.clone(),
            origin.parse()?,
        )),
        bookmarks: Arc::new(bookmarks::Bookmarks::new(
            data_directory.clone(),
            legacy_home.clone(),
            origin.parse()?,
        )),
        page_zoom: Arc::new(page_zoom::Zoom::new(data_directory.clone(), legacy_home)),
        data_directory,
        http: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()?,
    });
    Ok(())
}

pub fn bridge(origin: &str) -> String {
    format!(
        "if (window.top === window && location.origin === {origin:?}) {{ const browserManagement = true; {} }}",
        include_str!("browser_bridge.js"),
    )
}

pub fn forget_window(label: &str) {
    GTK_BROWSER.with_borrow_mut(|browser| {
        browser.windows.remove(label);
    });
}

fn allowed(url: &Url, host: &Url) -> bool {
    url.as_str() == "about:blank" || external_destination_allowed(url, host)
}

fn is_failed_web_page(view: &WebView) -> bool {
    // WebKit commits its local error document at the failed HTTP(S) address without an HTTP status.
    view.uri().is_some_and(|uri| uri.starts_with("http://") || uri.starts_with("https://"))
        && view.main_resource().and_then(|resource| resource.response())
            .is_some_and(|response| response.status_code() == 0)
}

fn google_search(query: &str) -> Url {
    let mut search = Url::parse("https://www.google.com/search").expect("fixed search URL");
    search.query_pairs_mut().append_pair("q", query);
    search
}

fn location(input: &str, host: &Url) -> Result<Url, &'static str> {
    let input = input.trim();
    if input.is_empty() || input.len() > 4_096 || input.chars().any(char::is_control) {
        return Err("Enter a web address or search query");
    }
    let invalid_address = "This address cannot be opened in the embedded browser";
    let has_scheme = input.split_once(':').is_some_and(|(scheme, rest)| {
        !scheme.is_empty()
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
            && (rest.starts_with("//")
                || matches!(
                    scheme.to_ascii_lowercase().as_str(),
                    "http" | "https" | "about" | "file" | "data" | "javascript" | "blob"
                        | "mailto" | "tel" | "sms" | "view-source"
                )
                || (scheme.len() == 1 && rest.starts_with(['/', '\\'])))
    });
    let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
    let name = authority.split(':').next().unwrap_or_default().trim_end_matches('.');
    let local = name.eq_ignore_ascii_case("localhost") || name.starts_with("127.");
    let bracketed = authority.starts_with('[');
    let url = match Url::parse(input) {
        Ok(url) if matches!(url.scheme(), "http" | "https" | "about") => url,
        _ if has_scheme
            || input.starts_with(['/', '\\'])
            || ["./", "../", "~/"].iter().any(|prefix| input.starts_with(prefix)) =>
        {
            return Err(invalid_address);
        }
        _ if !input.chars().any(char::is_whitespace) && (local || bracketed || name.contains('.')) =>
        {
            let scheme = if local || bracketed { "http" } else { "https" };
            Url::parse(&format!("{scheme}://{input}")).map_err(|_| invalid_address)?
        }
        _ => google_search(input),
    };
    if allowed(&url, host) {
        Ok(url)
    } else {
        Err(invalid_address)
    }
}

fn open_in_tab(window: &WebviewWindow, tab: u32, view: &WebView, url: Url) {
    open_from_tab(window, tab, view, Request::OpenLink { url: url.into() });
}

fn open_from_tab(window: &WebviewWindow, tab: u32, view: &WebView, request: Request) {
    let owner = window.clone();
    let document_url = view.uri().map(|uri| uri.to_string());
    // WebKit can emit policy signals while the Browser registry is updating a view.
    gtk::glib::idle_add_local_once(move || {
        let caller = owner.clone();
        let _ = owner.with_webview(move |shell| {
            let host = crate::session_windows::host_url(caller.app_handle()).clone();
            if !crate::session_windows::trusted(&caller, &host) {
                return;
            }
            GTK_BROWSER.with_borrow_mut(|browser| {
                let is_active = browser.windows.get(caller.label())
                    .filter(|tabs| tabs.active == Some(tab))
                    .and_then(|tabs| tabs.page(tab).ok())
                    .is_some_and(|view| view.is_mapped() && view.uri().as_deref() == document_url.as_deref());
                if !is_active {
                    return;
                }
                let settings = caller.state::<Browser>().inner().clone();
                if let Err(error) = browser.execute(caller.clone(), &shell.inner(), settings, host, request) {
                    eprintln!("hydra desktop: Browser could not open a new tab: {error}");
                    return;
                }
                if let Some(view) = browser.windows.get(caller.label())
                    .and_then(|tabs| tabs.active.and_then(|id| tabs.page(id).ok()))
                {
                    view.grab_focus();
                }
                tab_state_changed(&caller);
            });
        });
    });
}

fn page_title(title: &str, url: &str) -> String {
    let title: String = title
        .chars()
        .filter(|ch| !ch.is_control())
        .take(512)
        .collect();
    if title.is_empty() {
        url.to_owned()
    } else {
        title
    }
}

fn bookmarks_changed(app: &AppHandle, host: &Url) {
    for shell in app.webview_windows().into_values() {
        if crate::session_windows::trusted(&shell, host) {
            let _ =
                shell.eval("window.dispatchEvent(new Event('hydra:browser-bookmarks-changed'))");
        }
    }
}

fn tab_state_changed(window: &WebviewWindow) {
    let _ = window.eval("window.dispatchEvent(new Event('hydra:browser-tab-state-changed'))");
}

pub(crate) fn visible_page(window: &WebviewWindow) -> bool {
    GTK_BROWSER.with_borrow(|browser| {
        browser
            .windows
            .get(window.label())
            .and_then(|tabs| tabs.active.and_then(|tab| tabs.page(tab).ok()))
            .is_some_and(|page| page.is_mapped())
    })
}

pub(crate) fn tab_menu_open(window: &WebviewWindow) -> bool {
    GTK_BROWSER.with_borrow(|browser| {
        browser.windows.get(window.label()).is_some_and(|tabs| tabs.bounds.tab_menu_open)
    })
}

fn page_has_focus(view: &WebView, native: &impl IsA<gtk::Window>) -> bool {
    native.focused_widget().is_some_and(|widget| {
        &widget == view.upcast_ref::<gtk::Widget>() || widget.is_ancestor(view)
    })
}

pub(crate) fn focused_page(window: &WebviewWindow, native: &impl IsA<gtk::Window>) -> Option<WebView> {
    GTK_BROWSER.with_borrow(|browser| {
        let tabs = browser.windows.get(window.label())?;
        let view = tabs.page(tabs.active?).ok()?;
        (view.is_mapped() && page_has_focus(view, native)).then(|| view.clone())
    })
}

pub(crate) fn shortcut(
    window: &WebviewWindow,
    native: &impl IsA<gtk::Window>,
    action: Shortcut,
) -> bool {
    let page = GTK_BROWSER.with_borrow(|browser| {
        let tabs = browser.windows.get(window.label())?;
        if matches!(action, Shortcut::Select(index) if index >= tabs.items.len()) {
            return None;
        }
        tabs.page(tabs.keyboard_tab(native)?).ok().cloned()
    });
    let Some(page) = page else { return false };
    if matches!(action, Shortcut::Inspector) {
        return inspector::toggle(&page);
    }
    let owner = window.clone();
    if matches!(action, Shortcut::Address) {
        let _ = window.with_webview(move |shell| {
            shell.inner().grab_focus();
            let _ = owner.eval("window.dispatchEvent(new Event('hydra:focus-browser-address'))");
        });
        return true;
    }
    let _ = window.with_webview(move |shell| {
        let result = GTK_BROWSER.with_borrow_mut(|browser| -> Result<bool, String> {
            let Some(tabs) = browser.windows.get(owner.label()) else {
                return Ok(false);
            };
            let Some(request) = tabs.shortcut_request(action) else {
                return Ok(false);
            };
            let previous = tabs.active;
            let settings = owner.state::<Browser>().inner().clone();
            let host = crate::session_windows::host_url(owner.app_handle()).clone();
            browser.execute(owner.clone(), &shell.inner(), settings, host, request)?;
            let Some(tabs) = browser.windows.get(owner.label()) else {
                return Ok(false);
            };
            if tabs.active != previous {
                if let Some(view) = tabs.active.and_then(|tab| tabs.page(tab).ok()) {
                    view.grab_focus();
                }
            }
            Ok(matches!(action, Shortcut::Close) && tabs.items.is_empty())
        });
        match result {
            Ok(true) => {
                let _ = owner.eval("window.dispatchEvent(new Event('hydra:browser-tabs-empty'))");
            }
            Ok(false) => tab_state_changed(&owner),
            Err(error) => eprintln!("hydra desktop: Browser shortcut failed: {error}"),
        }
    });
    true
}

pub(crate) fn zoom_focused_page(
    window: &WebviewWindow,
    native: &impl IsA<gtk::Window>,
    action: PageZoomAction,
) -> bool {
    GTK_BROWSER.with_borrow(|browser| {
        let Some(tabs) = browser.windows.get(window.label()) else {
            return false;
        };
        let Some(id) = tabs.keyboard_tab(native) else {
            return false;
        };
        if let Err(error) = browser.adjust_zoom(window.label(), id, action, &window.state::<Browser>())
        {
            eprintln!("hydra desktop: could not change Browser page zoom: {error}");
        }
        true
    })
}

fn destination_field(url: &Url) -> &'static str {
    if url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }) {
        "localDestination"
    } else {
        "webDestination"
    }
}

impl Browser {
    async fn settings(&self, host: &Url) -> Result<Value, String> {
        let reply = self.http.post(host.join("api/settings.describe").map_err(|error| error.to_string())?)
            .json(&json!({
                "type": "client-request", "rpcId": "desktop-browser-settings", "method": "settings.describe", "payload": {},
            }))
            .send().await.and_then(reqwest::Response::error_for_status)
            .map_err(|_| "Could not read Browser settings from the Host")?
            .json::<Value>().await.map_err(|_| "The Host returned invalid Browser settings")?;
        if reply["rpcId"] != "desktop-browser-settings" || reply["result"]["ok"] != true {
            return Err("The Host did not return Browser settings".into());
        }
        reply
            .pointer("/result/value/namespaces")
            .and_then(Value::as_array)
            .and_then(|rows| rows.iter().find(|row| row["ns"] == "browser-electron"))
            .and_then(|row| row.get("value"))
            .cloned()
            .ok_or_else(|| "Browser settings are unavailable".into())
    }

    async fn opens_in_system(&self, host: &Url, target: &Url) -> Result<bool, String> {
        match self.settings(host).await?[destination_field(target)].as_str() {
            Some("hydra") => Ok(false),
            Some("system") => Ok(true),
            _ => Err("The Browser link destination is unavailable".into()),
        }
    }
}

impl Tabs {
    fn index(&self, id: u32) -> Result<usize, String> {
        self.items
            .iter()
            .position(|page| page.id == id)
            .ok_or_else(|| "Browser tab is no longer open".into())
    }

    fn close(&mut self, index: usize) {
        let page = self.items.remove(index);
        self.remove(&page.view);
        if self.active == Some(page.id) {
            self.active = self.items.get(index)
                .or_else(|| self.items.last())
                .map(|page| page.id);
        }
    }

    fn keyboard_tab(&self, native: &impl IsA<gtk::Window>) -> Option<u32> {
        let id = self.active?;
        let view = self.page(id).ok()?;
        (view.is_mapped() && (page_has_focus(view, native) || self.controls_focused)).then_some(id)
    }

    fn shortcut_request(&self, action: Shortcut) -> Option<Request> {
        let tab = self.active?;
        Some(match action {
            Shortcut::Address | Shortcut::Inspector => return None,
            Shortcut::New => Request::New,
            Shortcut::Close => Request::Close { tab },
            Shortcut::Reload { bypass_cache } => Request::Reload { tab, bypass_cache },
            Shortcut::Select(index) => Request::Select { tab: self.items.get(index)?.id },
            Shortcut::Cycle { backwards } => {
                let current = self.items.iter().position(|page| page.id == tab)?;
                let count = self.items.len();
                let step = if backwards { count - 1 } else { 1 };
                Request::Select { tab: self.items[(current + step) % count].id }
            }
        })
    }

    fn entry(&self, id: u32) -> Result<&Page, String> {
        self.index(id).map(|index| &self.items[index])
    }

    fn page(&self, id: u32) -> Result<&WebView, String> {
        self.entry(id).map(|page| &page.view)
    }

    fn sync_visibility(&self, shell: &WebView) {
        let allocation = shell.allocation();
        let zoom = shell.zoom_level();
        let bounds = self.bounds;
        let clip = |value: i32, edge: i32| {
            (f64::from(value) * zoom)
                .clamp(0.0, f64::from(edge.max(0)))
                .round() as i32
        };
        let x = clip(bounds.x, allocation.width());
        let y = clip(bounds.y, allocation.height());
        let width = clip(bounds.x.saturating_add(bounds.width), allocation.width()) - x;
        let height = clip(bounds.y.saturating_add(bounds.height), allocation.height()) - y;
        for Page { id, view, .. } in &self.items {
            if Some(*id) == self.active && bounds.visible && width > 0 && height > 0 {
                view.set_margin_start(x);
                view.set_margin_top(y);
                view.set_size_request(width, height);
                view.show();
            } else {
                view.hide();
            }
        }
    }

    fn add(
        &mut self,
        shell: &WebView,
        context: &WebContext,
        host: Url,
        browser: &Browser,
        window: &WebviewWindow,
        source: Option<page_source::Document>,
    ) -> Result<&WebView, String> {
        if self.overlay.is_none() {
            let parent = shell
                .parent()
                .and_downcast::<gtk::Box>()
                .ok_or("Browser cannot attach to this window")?;
            let position = parent
                .children()
                .iter()
                .position(|child| child == shell.upcast_ref::<gtk::Widget>())
                .ok_or("Browser cannot attach to this window")?;
            let overlay = gtk::Overlay::new();
            parent.pack_start(&overlay, true, true, 0);
            parent.reorder_child(&overlay, position as i32);
            parent.remove(shell);
            overlay.add(shell);
            shell.show();
            overlay.show();
            self.overlay = Some(overlay);
        }
        let view = WebView::builder().web_context(context)
            .user_content_manager(&UserContentManager::new())
            .build();
        let mock_capture = browser.mock_capture;
        if mock_capture {
            let settings = WebViewExt::settings(&view).ok_or("Missing Browser permission fixture settings")?;
            settings.set_enable_mock_capture_devices(true);
            settings.set_enable_media_stream(true);
        }
        inspector::attach(&view);
        let id = NEXT_TAB.fetch_add(1, Ordering::Relaxed);
        view.set_halign(gtk::Align::Start);
        view.set_valign(gtk::Align::Start);
        uploads::attach(&view, browser.clone(), host.clone());
        visit_history::attach(&view, browser.visits.clone());
        let icon = favicon::attach(&view, window.app_handle().clone(), host.clone(), browser.bookmarks.clone());
        website_menu::attach(&view, window.clone(), host.clone(), id);
        let zoom = browser.page_zoom.clone();
        view.connect_load_changed(move |view, event| {
            if event == webkit2gtk::LoadEvent::Committed {
                zoom.apply_to(view);
            }
        });
        let owner = window.clone();
        let source_address = source.as_ref().map(|source| source.address.clone());
        view.connect_decide_policy(move |view, decision, kind| {
            if kind == PolicyDecisionType::Response {
                return false;
            }
            let action = decision.downcast_ref::<NavigationPolicyDecision>()
                .and_then(|navigation| navigation.navigation_action());
            let target = action.as_ref().and_then(|action| action.request())
                .and_then(|request| request.uri());
            if kind == PolicyDecisionType::NavigationAction && target.as_deref().is_some_and(|uri| {
                source_address.as_deref() == Some(uri)
                    || Url::parse(uri).is_ok_and(|url| allowed(&url, &host))
            })
            {
                return false;
            }
            decision.ignore();
            if kind == PolicyDecisionType::NewWindowAction
                && action.is_some_and(|action| action.is_user_gesture())
            {
                if let Some(url) = target.and_then(|uri| external_link(&uri, &host).ok()) {
                    open_in_tab(&owner, id, view, url);
                }
            }
            true
        });
        view.connect_permission_request(move |_, request| {
            let capture_probe = mock_capture && request.downcast_ref::<webkit2gtk::UserMediaPermissionRequest>()
                .is_some_and(|request| request.is_for_audio_device() && request.is_for_video_device());
            request.deny();
            if capture_probe {
                println!("hydra browser smoke: mock-capture-denied");
            }
            true
        });
        if std::mem::take(&mut self.smoke_capture_next_search) {
            smoke_capture_search(&view, window.clone());
        }
        self.overlay.as_ref().unwrap().add_overlay(&view);
        let find = find::Find::attach(&view);
        self.items.push(Page { id, view, find, icon, source });
        self.active = Some(id);
        self.page(id)
    }

    fn snapshot(&self) -> Value {
        let tabs = self
            .items
            .iter()
            .map(
                |Page {
                     id,
                     view: page,
                     find,
                     icon,
                     source,
                 }| PageState {
                    id: *id,
                    url: page
                        .uri()
                        .filter(|uri| uri != "about:blank")
                        .map_or_else(String::new, |uri| uri.to_string()),
                    title: if source.as_ref().is_some_and(|source| page.uri().as_deref() == Some(&source.address)) {
                        "Page source".into()
                    } else {
                        page.title().unwrap_or_default()
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(256)
                            .collect()
                    },
                    favicon: icon.borrow().png.clone(),
                    loading: page.is_loading(),
                    load_failed: is_failed_web_page(page),
                    zoom_percent: page_zoom::percent(page),
                    muted: page.is_muted(),
                    playing_audio: page.is_playing_audio(),
                    can_go_back: page.can_go_back(),
                    can_go_forward: page.can_go_forward(),
                    document: find.document(),
                    find: find.result(),
                },
            )
            .collect::<Vec<_>>();
        json!({ "active": self.active, "tabs": tabs, "downloadStatus": *self.downloads.status.borrow(),
            "uploadStatus": *self.downloads.upload_status.borrow() })
    }

    fn remove(&self, view: &WebView) {
        if let Some(overlay) = &self.overlay {
            inspector::close(view);
            view.stop_loading();
            overlay.remove(view);
        }
    }
}

impl GtkBrowser {
    fn adjust_zoom(
        &self,
        owner: &str,
        tab: u32,
        action: PageZoomAction,
        browser: &Browser,
    ) -> Result<Value, String> {
        let tabs = self
            .windows
            .get(owner)
            .ok_or("Browser window has no tabs")?;
        let page = tabs.page(tab)?;
        let percent = action.apply(page_zoom::percent(page));
        let scale = f64::from(percent) / 100.0;
        if let Some(host) = page_zoom::host(page) {
            browser
                .page_zoom
                .save(&host, percent)
                .map_err(|error| format!("Could not save Browser page zoom: {error}"))?;
            for tab in self.windows.values().flat_map(|window| &window.items) {
                if page_zoom::host(&tab.view).as_deref() == Some(host.as_str()) {
                    tab.view.set_zoom_level(scale);
                }
            }
        } else {
            page.set_zoom_level(scale);
        }
        Ok(tabs.snapshot())
    }

    fn context(&mut self, browser: &Browser, host: &Url) -> Result<WebContext, String> {
        if let Some(context) = &self.context {
            return Ok(context.clone());
        }
        let directory = &browser.data_directory;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(|error| error.to_string())?;
        let data = WebsiteDataManager::builder()
            .base_data_directory(
                directory
                    .join("data")
                    .to_str()
                    .ok_or("Invalid browser data directory")?,
            )
            .base_cache_directory(
                directory
                    .join("cache")
                    .to_str()
                    .ok_or("Invalid browser cache directory")?,
            )
            .build();
        let context = WebContext::builder().website_data_manager(&data).build();
        page_source::register(&context)?;
        context.set_favicon_database_directory(Some(
            directory
                .join("favicons")
                .to_str()
                .ok_or("Invalid browser favicon path")?,
        ));
        if let Some(cookies) = context.cookie_manager() {
            cookies.set_persistent_storage(
                directory
                    .join("cookies.db")
                    .to_str()
                    .ok_or("Invalid browser cookie path")?,
                CookiePersistentStorage::Sqlite,
            );
        }
        downloads::attach(&context, browser.clone(), host.clone());
        self.context = Some(context.clone());
        Ok(context)
    }

    fn execute(
        &mut self,
        window: WebviewWindow,
        shell: &WebView,
        browser: Browser,
        host: Url,
        request: Request,
    ) -> Result<Value, String> {
        let owner = window.label().to_owned();
        if let Request::PageZoom { tab, action } = request {
            return self.adjust_zoom(&owner, tab, action, &browser);
        }
        let context = matches!(
            &request,
            Request::New | Request::Duplicate { .. } | Request::OpenLink { .. }
                | Request::OpenPageSource { .. } | Request::OpenVisit { .. }
        )
        .then(|| self.context(&browser, &host))
        .transpose()?;
        let tabs = self.windows.entry(owner).or_default();
        match request {
            Request::Bounds { bounds } => {
                if !bounds.present {
                    for page in std::mem::take(&mut tabs.items) {
                        tabs.remove(&page.view);
                    }
                    tabs.active = None;
                }
                if !bounds.visible {
                    tabs.controls_focused = false;
                }
                tabs.bounds = bounds;
                tabs.sync_visibility(shell);
                return Ok(Value::Null);
            }
            Request::State => return Ok(tabs.snapshot()),
            Request::FocusControls { focused } => {
                tabs.controls_focused = focused;
                return Ok(Value::Null);
            }
            Request::SetMuted { tab, muted } => tabs.page(tab)?.set_is_muted(muted),
            Request::New => {
                tabs.add(
                    shell,
                    &context.expect("new tab requires a context"),
                    host,
                    &browser,
                    &window,
                    None,
                )?;
            }
            Request::Duplicate { tab } => {
                let page = tabs.entry(tab)?;
                let address = page.view.uri();
                let source = page.source.as_ref()
                    .filter(|source| address.as_deref() == Some(&source.address))
                    .cloned();
                if address.as_ref().is_some_and(|uri| {
                    source.is_none() && !Url::parse(uri).is_ok_and(|url| allowed(&url, &host))
                }) {
                    return Err("This page cannot be duplicated".into());
                }
                let opened = tabs.add(
                    shell,
                    &context.expect("duplicate tab requires a context"),
                    host,
                    &browser,
                    &window,
                    source,
                )?;
                if let Some(url) = address {
                    opened.load_uri(&url);
                }
            }
            Request::OpenPageSource { document } => {
                let address = document.address.clone();
                tabs.add(
                    shell,
                    &context.expect("page source requires a context"),
                    host,
                    &browser,
                    &window,
                    Some(document),
                )?.load_uri(&address);
            }
            Request::OpenLink { url } => {
                let url = external_link(&url, &host)?;
                tabs.add(
                    shell,
                    &context.expect("new tab requires a context"),
                    host,
                    &browser,
                    &window,
                    None,
                )?
                .load_uri(url.as_str());
            }
            Request::OpenVisit { id } => {
                let url = browser.visits.url(&id).map_err(|error| error.to_string())?;
                tabs.add(
                    shell,
                    &context.expect("open visit requires a context"),
                    host,
                    &browser,
                    &window,
                    None,
                )?
                .load_uri(&url);
            }
            Request::OpenBookmark { tab, id } => {
                let url = browser
                    .bookmarks
                    .url(&id)
                    .map_err(|error| error.to_string())?;
                tabs.page(tab)?.load_uri(url.as_str());
            }
            Request::SetBookmark { tab, url, saved } => {
                let entry = tabs.entry(tab)?;
                let page = &entry.view;
                if tabs.active != Some(tab)
                    || page.is_loading()
                    || is_failed_web_page(page)
                    || page.uri().as_deref() != Some(url.as_str())
                {
                    return Err("The page changed before the bookmark was saved".into());
                }
                browser
                    .bookmarks
                    .set(
                        &url,
                        &page.title().unwrap_or_default(),
                        saved,
                        entry.icon.borrow().png.clone(),
                    )
                    .map_err(|error| error.to_string())?;
            }
            Request::PickDownloadDirectory
            | Request::Downloads
            | Request::OpenDownload { .. }
            | Request::RemoveDownload { .. }
            | Request::Visits
            | Request::RemoveVisit { .. }
            | Request::Bookmarks
            | Request::RemoveBookmark { .. }
            | Request::PageZoom { .. }
            | Request::ClearData { .. } => {
                unreachable!("request is handled outside the tab registry")
            }
            Request::Select { tab } => {
                tabs.page(tab)?;
                tabs.active = Some(tab);
            }
            Request::Close { tab } => tabs.close(tabs.index(tab)?),
            Request::CloseOthers { tab } => {
                let keep = tabs.index(tab)?;
                for index in (0..tabs.items.len()).rev().filter(|index| *index != keep) {
                    tabs.close(index);
                }
            }
            Request::CloseRight { tab } => {
                let keep = tabs.index(tab)?;
                for index in (keep + 1..tabs.items.len()).rev() {
                    tabs.close(index);
                }
            }
            Request::Navigate { tab, url } => {
                tabs.page(tab)?.load_uri(location(&url, &host)?.as_str())
            }
            Request::Back { tab } => tabs.page(tab)?.go_back(),
            Request::Forward { tab } => tabs.page(tab)?.go_forward(),
            Request::Reload { tab, bypass_cache } => {
                let view = tabs.page(tab)?;
                if bypass_cache {
                    view.reload_bypass_cache();
                } else {
                    view.reload();
                }
            }
            Request::Find { tab, query } => {
                let page = tabs.entry(tab)?;
                if query.is_empty() || (!page.view.is_loading() && tabs.active == Some(tab)) {
                    page.find.search(&page.view, &query)?;
                }
            }
            Request::FindStep { tab, backwards } => {
                let page = tabs.entry(tab)?;
                if tabs.active == Some(tab) && !page.view.is_loading() {
                    page.find.step(&page.view, backwards)?;
                }
            }
        }
        tabs.sync_visibility(shell);
        Ok(tabs.snapshot())
    }
}

async fn clear_browser_data(
    window: &WebviewWindow,
    browser: Browser,
    host: Url,
    scope: ClearScope,
) -> Result<Value, String> {
    let types = scope.website_data();
    if !types.is_empty() {
        let (send, receive) = tokio::sync::oneshot::channel();
        let browser = browser.clone();
        window
            .run_on_main_thread(move || {
                let manager = GTK_BROWSER
                    .with_borrow_mut(|state| state.context(&browser, &host))
                    .and_then(|context| {
                        let manager = context
                            .website_data_manager()
                            .ok_or_else(|| "Browser data is unavailable".to_owned())?;
                        if matches!(scope, ClearScope::Cache | ClearScope::All) {
                            if let Some(database) = context.favicon_database() {
                                database.clear();
                            }
                        }
                        Ok(manager)
                    });
                match manager {
                    Ok(manager) => manager.clear(
                        types,
                        gtk::glib::TimeSpan(0),
                        gtk::gio::Cancellable::NONE,
                        move |result| {
                            let _ = send.send(result.map_err(|error| error.to_string()));
                        },
                    ),
                    Err(error) => {
                        let _ = send.send(Err(error));
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        receive
            .await
            .map_err(|_| "Clearing Browser data was interrupted".to_owned())??;
    }
    if matches!(
        scope,
        ClearScope::All | ClearScope::History | ClearScope::Downloads
    ) {
        tauri::async_runtime::spawn_blocking(move || {
            let history = matches!(scope, ClearScope::All | ClearScope::History)
                .then(|| browser.visits.clear());
            let downloads = matches!(scope, ClearScope::All | ClearScope::Downloads)
                .then(|| browser.history.clear());
            history
                .transpose()
                .map_err(|error| format!("Could not clear saved browsing history: {error}"))?;
            downloads
                .transpose()
                .map_err(|error| format!("Could not clear download history: {error}"))?;
            Ok::<(), String>(())
        })
        .await
        .map_err(|error| error.to_string())??;
    }
    Ok(Value::Null)
}

#[tauri::command]
pub async fn native_browser(
    window: WebviewWindow,
    state: State<'_, Browser>,
    request: Request,
) -> Result<Value, String> {
    let host = crate::session_windows::host_url(window.app_handle()).clone();
    if !crate::session_windows::trusted(&window, &host) {
        return Err("Browser controls are unavailable to this window".into());
    }
    if let Request::ClearData { scope } = request {
        return clear_browser_data(&window, state.inner().clone(), host, scope).await;
    }
    if matches!(
        &request,
        Request::Bookmarks | Request::RemoveBookmark { .. }
    ) {
        let changed = matches!(&request, Request::RemoveBookmark { .. });
        let bookmarks = state.bookmarks.clone();
        let app = window.app_handle().clone();
        let icon_host = host.clone();
        let value = tauri::async_runtime::spawn_blocking(move || match request {
            Request::Bookmarks => {
                let entries = bookmarks.list()?;
                match bookmarks.take_icon_sources(&entries) {
                    Ok(sources) if !sources.is_empty() => {
                        tauri::async_runtime::spawn_blocking(move || {
                            favicon::restore_imported(app, icon_host, bookmarks, sources);
                        });
                    }
                    Err(error) => eprintln!("hydra desktop: could not read Electron bookmark icons ({:?})", error.kind()),
                    Ok(_) => {}
                }
                Ok(serde_json::to_value(entries)?)
            }
            Request::RemoveBookmark { id } => bookmarks.remove(&id).map(|()| Value::Null),
            _ => unreachable!("non-bookmark request"),
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        if changed {
            bookmarks_changed(window.app_handle(), &host);
        }
        return Ok(value);
    }
    if matches!(&request, Request::Visits | Request::RemoveVisit { .. }) {
        let visits = state.visits.clone();
        return tauri::async_runtime::spawn_blocking(move || match request {
            Request::Visits => visits.list(),
            Request::RemoveVisit { id } => visits.remove(&id).map(|()| Value::Null),
            _ => unreachable!("non-visit request"),
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string());
    }
    if matches!(
        &request,
        Request::Downloads | Request::OpenDownload { .. } | Request::RemoveDownload { .. }
    ) {
        let history = state.history.clone();
        return tauri::async_runtime::spawn_blocking(move || match request {
            Request::Downloads => history.list(),
            Request::OpenDownload { id } => history.open(&id).map(|()| Value::Null),
            Request::RemoveDownload { id } => history.remove(&id).map(|()| Value::Null),
            _ => unreachable!("non-history request"),
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string());
    }
    if matches!(request, Request::PickDownloadDirectory) {
        let settings = downloads::settings(&state, &host).await?;
        let (send, receive) = tokio::sync::oneshot::channel();
        let owner = window.clone();
        window
            .run_on_main_thread(move || {
                let Ok(parent) = owner.gtk_window() else {
                    return;
                };
                gtk::glib::MainContext::default().spawn_local(async move {
                    let result = downloads::pick_directory(parent.upcast_ref(), &settings).await;
                    let _ = send.send(result);
                });
            })
            .map_err(|error| error.to_string())?;
        return receive
            .await
            .map_err(|_| "The download folder chooser was interrupted".to_owned())?
            .map(|path| path.map_or(Value::Null, Value::String));
    }
    if let Request::OpenLink { url } = &request {
        let url = external_link(url, &host)?;
        if crate::sign_in::is_supported_authorization(&url)
            || state.opens_in_system(&host, &url).await?
        {
            crate::sign_in::launch_system_browser(url).await?;
            return Ok(Value::Null);
        }
    }
    let changed = matches!(&request, Request::SetBookmark { .. });
    let bookmark_host = changed.then(|| host.clone());
    let (owner, settings) = (window.clone(), state.inner().clone());
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .with_webview(move |view| {
            let answer = GTK_BROWSER.with_borrow_mut(|browser| {
                browser.execute(owner, &view.inner(), settings, host, request)
            });
            let _ = send.send(answer);
        })
        .map_err(|error| error.to_string())?;
    let value = receive
        .await
        .map_err(|_| "Browser command was interrupted".to_owned())??;
    if let Some(host) = bookmark_host {
        bookmarks_changed(window.app_handle(), &host);
    }
    Ok(value)
}

fn smoke_capture_search(view: &WebView, owner: WebviewWindow) {
    view.connect_decide_policy(move |_, decision, kind| {
        if kind != PolicyDecisionType::NavigationAction {
            return false;
        }
        let address = decision.downcast_ref::<NavigationPolicyDecision>()
            .and_then(|navigation| navigation.navigation_action())
            .and_then(|action| action.request())
            .and_then(|request| request.uri());
        let Some(url) = address.filter(|value| value.starts_with("https://www.google.com/search?")) else {
            return false;
        };
        decision.ignore();
        let detail = json!(url.as_str());
        let _ = owner.eval(format!(
            "window.dispatchEvent(new CustomEvent('hydra-browser-smoke-search', {{ detail: {detail} }}))"
        ));
        true
    });
}

fn smoke_report_inspector(owner: WebviewWindow, opening: bool, shell_enabled: Option<bool>) {
    let native = owner.gtk_window().ok().map(|window| window.upcast::<gtk::Window>());
    gtk::glib::MainContext::default().spawn_local(async move {
        let mut detail = Value::Null;
        for _ in 0..80 {
            let tools = GTK_BROWSER.with_borrow(|browser| {
                browser.windows.get(owner.label()).into_iter().flat_map(|tabs| &tabs.items)
                    .filter_map(|page| {
                        let inspector = page.view.inspector()?;
                        let widget = inspector.web_view().filter(|widget| widget.is_mapped())?;
                        let window = widget.toplevel().and_downcast::<gtk::Window>();
                        let parent = window.as_ref().and_then(|window| window.transient_for());
                        Some(json!({
                            "tab": page.id, "uri": page.view.uri().as_deref(),
                            "detached": !inspector.is_attached() && window.is_some(),
                            "owned": parent.is_some() && parent.as_ref() == native.as_ref(),
                        }))
                    }).collect::<Vec<_>>()
            });
            let windows = gtk::Window::list_toplevels().into_iter().filter(|widget| {
                widget.is_mapped() && widget.type_().name() == "WebKitInspectorWindow"
            }).count();
            let ready = if opening {
                windows == 1 && tools.len() == 1 && tools[0]["owned"] == true
            } else {
                windows == 0 && tools.is_empty()
            };
            detail = json!({ "shellEnabled": shell_enabled, "tools": tools, "windows": windows });
            if ready {
                break;
            }
            gtk::glib::timeout_future(Duration::from_millis(100)).await;
        }
        let _ = owner.eval(format!(
            "window.dispatchEvent(new CustomEvent('hydra-browser-smoke-inspector', {{ detail: {detail} }}))"
        ));
    });
}

pub fn smoke_title(window: WebviewWindow, title: String) {
    if title == "hydra browser smoke watch inspector" {
        let owner = window.clone();
        let _ = window.with_webview(move |shell| {
            let inspector = GTK_BROWSER.with_borrow(|browser| {
                let tabs = browser.windows.get(owner.label())?;
                tabs.page(tabs.active?).ok()?.inspector()
            });
            let Some(inspector) = inspector else { return };
            let shell_enabled = WebViewExt::settings(&shell.inner()).map(|settings| settings.enables_developer_extras());
            let observed = owner.clone();
            inspector.connect_open_window(move |_| {
                smoke_report_inspector(observed.clone(), true, shell_enabled);
                false
            });
            let observed = owner.clone();
            inspector.connect_closed(move |_| smoke_report_inspector(observed.clone(), false, shell_enabled));
            let _ = owner.eval("window.dispatchEvent(new Event('hydra-browser-smoke-inspector-ready'))");
        });
        return;
    }
    if matches!(title.as_str(), "hydra browser smoke capture search" | "hydra browser smoke capture new tab search") {
        let next_tab = title == "hydra browser smoke capture new tab search";
        let owner = window.clone();
        let _ = window.with_webview(move |_| {
            let ready = GTK_BROWSER.with_borrow_mut(|browser| {
                let Some(tabs) = browser.windows.get_mut(owner.label()) else { return false };
                if next_tab {
                    tabs.smoke_capture_next_search = true;
                } else if let Some(page) = tabs.active.and_then(|id| tabs.page(id).ok()) {
                    smoke_capture_search(page, owner.clone());
                } else {
                    return false;
                }
                true
            });
            if ready {
                let _ = owner.eval("window.dispatchEvent(new Event('hydra-browser-smoke-search-ready'))");
            }
        });
        return;
    }
    if title == "hydra browser smoke edit delete" {
        crate::chrome::smoke_menu(&window, "browser", "edit-delete", 1);
        return;
    }
    if let Some((key, _)) = title.strip_prefix("hydra browser smoke key ").and_then(|value| value.split_once(' ')) {
        if matches!(
            key, "address-key" | "new-tab-key" | "next-tab-key" | "previous-tab-key"
                | "first-tab-key" | "second-tab-key" | "reload-key" | "f5-key"
                | "hard-reload-key" | "hard-f5-key" | "close-tab-key" | "tab-menu-key" | "tab-menu-escape"
                | "website-menu-select"
                | "paste-address-key" | "select-text-key" | "inspector-key" | "inspector-close-key"
        ) {
            println!("hydra browser smoke: {key}");
        }
        return;
    }
    if let Some(action) = title.strip_prefix("hydra browser smoke media ") {
        if matches!(action,
            "zoom-in" | "zoom-out" | "zoom-reset" | "window-in" | "window-reset"
                | "audio-play" | "audio-mute" | "audio-unmute"
        ) {
            println!("hydra browser smoke: {action}");
        }
        return;
    }
    if title == "hydra browser smoke find shortcut" {
        println!("hydra browser smoke: find-key");
        return;
    }
    if title.starts_with("hydra browser smoke bookmark shortcut ") {
        println!("hydra browser smoke: bookmark-key");
        return;
    }
    if let Some(action) = title.strip_prefix("hydra browser smoke download dialog ") {
        downloads::smoke_dialog(&window, action);
        return;
    }
    if let Some(action) = title.strip_prefix("hydra browser smoke print dialog ") {
        if matches!(action, "cancel" | "confirm") {
            website_menu::smoke_print_dialog(&window, action == "confirm");
        }
        return;
    }
    let point = [("link", "click"), ("tab-context", "tab-context")]
        .into_iter()
        .find_map(|(kind, stage)| {
            let point = title.strip_prefix(&format!("hydra browser smoke {kind} "))?;
            let (x, y) = point.split_once(',')?;
            Some((stage, x.parse::<i32>().ok()?, y.parse::<i32>().ok()?))
        });
    let menu_action = title.strip_prefix("hydra browser smoke website item ")
        .and_then(|value| value.split_once(' '))
        .map(|(action, _)| action);
    let menu_item: Option<fn(&ContextMenuItem) -> bool> = match menu_action {
        Some("copy-link") => Some(|item| item.stock_action() == ContextMenuAction::CopyLinkToClipboard),
        Some("copy-image") => Some(|item| item.stock_action() == ContextMenuAction::CopyImageUrlToClipboard),
        Some("save-image") => Some(|item| item.stock_action() == ContextMenuAction::DownloadImageToDisk),
        Some("inspect") => Some(|item| item.stock_action() == ContextMenuAction::InspectElement),
        Some("print") => Some(|item| item.gaction().is_some_and(|action| action.name() == "print-page")),
        Some("search-selection" | "search-selection-keyboard") => Some(|item| item.gaction().is_some_and(|action| action.name() == "search-selection")),
        Some("view-page-source") => Some(|item| item.gaction().is_some_and(|action| action.name() == "view-page-source")),
        _ => None,
    };
    if !matches!(
        title.as_str(),
        "hydra browser smoke click" | "hydra browser smoke hidden" | "hydra browser smoke website context"
            | "hydra browser smoke inspector focus"
    ) && point.is_none()
        && menu_item.is_none()
        && !title.starts_with("hydra browser smoke download click ")
        && !title.starts_with("hydra browser smoke upload click ")
    {
        return;
    }
    let keyboard_menu = menu_action == Some("search-selection-keyboard");
    let owner = window.clone();
    let _ = window.with_webview(move |shell| {
        if let Some((stage, x, y)) = point {
            if let Some((x, y)) = owner
                .gtk_window()
                .ok()
                .and_then(|native| shell.inner().translate_coordinates(&native, x, y))
            {
                println!("hydra browser smoke: {stage}:{x},{y}");
            }
            return;
        }
        if title.ends_with("hidden") {
            if GTK_BROWSER.with_borrow(|browser| {
                browser.windows.get(owner.label()).is_some_and(|tabs| {
                    !tabs.items.is_empty() && tabs.items.iter().all(|page| !page.view.is_visible())
                })
            }) {
                let _ = owner.eval("window.dispatchEvent(new Event('hydra-browser-smoke-hidden'))");
            }
            return;
        }
        gtk::glib::MainContext::default().spawn_local(async move {
            for _ in 0..80 {
                let point = GTK_BROWSER.with_borrow(|browser| {
                    let tabs = browser.windows.get(owner.label())?;
                    let page = tabs.active.and_then(|id| tabs.page(id).ok())?;
                    let native = owner.gtk_window().ok()?;
                    let allocation = page.allocation();
                    if !page.is_mapped() || allocation.width() < 100 || allocation.height() < 100 {
                        return None;
                    }
                    let point = page.translate_coordinates(
                        &native,
                        allocation.width() / 2,
                        allocation.height() / 2,
                    )?;
                    if let Some(matches) = menu_item {
                        website_menu::smoke_menu_item(page, matches);
                    }
                    Some(point)
                });
                if let Some((x, y)) = point {
                    if keyboard_menu {
                        println!("hydra browser smoke: website-menu-key");
                        return;
                    }
                    let stage = if title.ends_with("inspector focus") {
                        "inspector-focus"
                    } else if title.ends_with("website context") || menu_item.is_some() {
                        "page-context"
                    } else {
                        "click"
                    };
                    println!("hydra browser smoke: {stage}:{x},{y}");
                    return;
                }
                gtk::glib::timeout_future(Duration::from_millis(25)).await;
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_data_accepts_only_the_named_scopes() {
        for scope in ["all", "history", "site-data", "cache", "downloads"] {
            let request =
                serde_json::from_value::<Request>(json!({"kind": "clearData", "scope": scope}));
            assert!(matches!(request, Ok(Request::ClearData { .. })), "{scope}");
        }
        assert!(serde_json::from_value::<Request>(
            json!({"kind": "clearData", "scope": "cookies"})
        )
        .is_err());
        assert!(serde_json::from_value::<Request>(json!({"kind": "clearData"})).is_err());
    }

    #[test]
    fn chooses_local_destination_for_legacy_loopback_hosts() {
        for url in ["http://localhost:8080", "http://127.1.2.3", "http://[::1]"] {
            assert_eq!(
                destination_field(&Url::parse(url).unwrap()),
                "localDestination"
            );
        }
        for url in [
            "https://example.test",
            "https://localhost.example.test",
            "http://192.168.0.1",
        ] {
            assert_eq!(
                destination_field(&Url::parse(url).unwrap()),
                "webDestination"
            );
        }
    }

    #[test]
    fn validates_addresses_and_keeps_the_owned_host_out_of_web_tabs() {
        let host = Url::parse("http://127.0.0.1:34123/").unwrap();
        assert_eq!(
            location("localhost:3000/page", &host).unwrap().as_str(),
            "http://localhost:3000/page"
        );
        assert_eq!(
            location("example.test/path", &host).unwrap().as_str(),
            "https://example.test/path"
        );
        assert_eq!(
            location("EXAMPLE.test:8443/path", &host).unwrap().as_str(),
            "https://example.test:8443/path"
        );
        for value in [
            "file:///tmp/file",
            "file:///tmp/private notes",
            "javascript:alert(1)",
            "data:text/html,private notes",
            "view-source:https://example.test/",
            "ftp://server.test/private notes",
            "mailto:user@example.test",
            "/tmp/private notes",
            "./private notes",
            "C:\\Users\\private notes",
            "https://user:pass@example.test",
            "http://127.0.0.1:34123/",
            "localhost:34123",
            "http://localhost.:34123/",
            "http://[::ffff:127.0.0.1]:34123/",
        ] {
            assert!(location(value, &host).is_err(), "{value}");
        }
    }

    #[test]
    fn searches_for_plain_text_as_one_encoded_query() {
        let host = Url::parse("http://127.0.0.1:34123/").unwrap();
        for query in [
            "hydra",
            "Tiếng Việt & Rust + Tauri",
            "site:example.test",
            "site:example.test Rust 2.0",
        ] {
            let search = location(&format!("  {query}  "), &host).unwrap();
            assert_eq!(search.origin().ascii_serialization(), "https://www.google.com");
            assert_eq!(search.path(), "/search");
            assert_eq!(
                search.query_pairs().collect::<Vec<_>>(),
                [("q".into(), query.into())]
            );
        }
        assert!(location("   ", &host).is_err());
        assert!(location(&"a".repeat(4_097), &host).is_err());
    }
}
