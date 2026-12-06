//! A manual selection in the visible WebView2 page, bound to its owning chat.
use super::{agent::cdp, with_tabs, Page, Tabs};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tauri::Url;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, ContextMenuRequestedEventHandler,
    CustomItemSelectedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2Environment9, ICoreWebView2_11,
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
    },
};
use windows::{
    core::{w, Interface},
    Win32::Foundation::POINT,
};
use wry::WebViewExtWindows;

#[path = "browser_annotation_ask_fixture.rs"]
pub(super) mod ask_fixture;

#[derive(Clone, Copy)]
pub(super) enum ScreenshotPolicy {
    Include,
    Ask,
    Never,
}

impl ScreenshotPolicy {
    pub(super) async fn load(host: &Url) -> Result<Self, String> {
        let endpoint = host
            .join("api/settings.describe")
            .map_err(|error| error.to_string())?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|error| error.to_string())?;
        let reply = client.post(endpoint)
            .json(&json!({"type":"client-request","rpcId":"browser-annotation","method":"settings.describe","payload":{}}))
            .send().await.and_then(reqwest::Response::error_for_status)
            .map_err(|_| "Could not read Browser annotation settings")?
            .json::<Value>().await.map_err(|_| "The Host returned invalid Browser settings")?;
        if reply["rpcId"] != "browser-annotation" || reply["result"]["ok"] != true {
            return Err("Could not read Browser annotation settings".into());
        }
        let value = reply
            .pointer("/result/value/namespaces")
            .and_then(Value::as_array)
            .and_then(|rows| rows.iter().find(|row| row["ns"] == "browser-electron"))
            .and_then(|row| row.pointer("/value/annotationScreenshots"))
            .and_then(Value::as_str);
        Ok(match value {
            Some("include") => Self::Include,
            Some("ask") => Self::Ask,
            _ => Self::Never,
        })
    }

    fn include(self, confirm: impl FnOnce() -> rfd::MessageDialogResult) -> bool {
        match self {
            Self::Include => true,
            Self::Never => false,
            Self::Ask => confirm() == rfd::MessageDialogResult::Yes,
        }
    }
}

pub(super) struct Pending {
    pub(super) tab: u32,
    pub(super) session: String,
    pub(super) ticket: String,
    context: i64,
    document: u32,
    url: String,
    policy: ScreenshotPolicy,
}

#[derive(Clone)]
pub(super) struct MenuSelection {
    tab: u32,
    document: u32,
    session: String,
    url: String,
    point: Option<[f64; 2]>,
    scale: f64,
    ticket: String,
}

impl MenuSelection {
    pub(super) fn ticket(&self) -> &str {
        &self.ticket
    }

    pub(super) fn current(&self, tabs: &Tabs) -> bool {
        tabs.bound_session() == Some(self.session.as_str())
            && tabs.active == Some(self.tab)
            && tabs.bounds.visible
            && tabs.bounds.present
            && !tabs.bounds.tab_menu_open
            && tabs.index(self.tab).is_ok_and(|index| {
                let page = &tabs.pages[index];
                page.signals.document.get() == self.document
                    && page.view.url().ok().as_deref() == Some(self.url.as_str())
                    && tabs.require_manual(self.tab).is_ok()
            })
    }

    fn capture(
        tabs: &Tabs,
        owner: &tauri::WebviewWindow,
        tab: u32,
        point: POINT,
    ) -> Result<Self, String> {
        if tabs.active != Some(tab)
            || tabs
                .bounds
                .rect(owner)
                .map_err(|error| error.to_string())?
                .is_none()
        {
            return Err("Select the visible Browser tab to annotate it".into());
        }
        tabs.require_manual(tab)?;
        let session = tabs
            .bound_session()
            .ok_or("Open a chat before annotating a website")?;
        let page = &tabs.pages[tabs.index(tab)?];
        let url = page.view.url().map_err(|error| error.to_string())?;
        let parsed = Url::parse(&url).map_err(|_| "Open a website to annotate it")?;
        if !matches!(parsed.scheme(), "http" | "https") || page.signals.loading.get() || page.signals.load_failed.get() {
            return Err("Open a finished website to annotate it".into());
        }
        let factor = css_scale(page)?;
        if point.x < 0 || point.y < 0 {
            return Err("The Browser annotation point is unavailable".into());
        }
        Ok(Self {
            tab,
            document: page.signals.document.get(),
            session: session.into(),
            url,
            point: Some([f64::from(point.x) / factor, f64::from(point.y) / factor]),
            scale: factor,
            ticket: uuid::Uuid::new_v4().simple().to_string(),
        })
    }

    pub(super) fn start(
        self,
        tabs: &mut Tabs,
        owner: &tauri::WebviewWindow,
        policy: ScreenshotPolicy,
    ) -> Result<String, String> {
        if tabs.bound_session() != Some(self.session.as_str())
            || tabs.active != Some(self.tab)
            || tabs
                .bounds
                .rect(owner)
                .map_err(|error| error.to_string())?
                .is_none()
        {
            return Err("The Browser annotation selection has expired".into());
        }
        tabs.require_manual(self.tab)?;
        let index = tabs.index(self.tab)?;
        let page = &tabs.pages[index];
        if page.signals.document.get() != self.document
            || page.view.url().ok().as_deref() != Some(self.url.as_str())
        {
            return Err("The Browser annotation document has changed".into());
        }
        if self.point.is_some() && (css_scale(page)? - self.scale).abs() > 0.001 {
            return Err("The Browser annotation viewport has changed".into());
        }
        tabs.clear_annotation();
        let page = &tabs.pages[index];
        if self.point.is_none() {
            page.view.focus().map_err(|error| error.to_string())?;
        }
        let pending = Pending::start_at(page, &self.session, policy, self.point)?;
        let ticket = pending.ticket.clone();
        tabs.annotation = Some(pending);
        Ok(ticket)
    }
}

fn css_scale(page: &Page) -> Result<f64, String> {
    let mut zoom = 1.0;
    let mut scale = 1.0;
    let controller = page.view.controller();
    unsafe {
        controller.ZoomFactor(&mut zoom).map_err(|error| error.to_string())?;
        controller
            .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller3>()
            .map_err(|error| error.to_string())?
            .RasterizationScale(&mut scale)
            .map_err(|error| error.to_string())?;
    }
    let factor = scale * zoom;
    if !factor.is_finite() || factor <= 0.0 {
        return Err("The Browser annotation point is unavailable".into());
    }
    Ok(factor)
}

pub(super) fn install_menu(page: &Page, owner: &tauri::WebviewWindow) -> windows::core::Result<()> {
    let browser = controller(page).map_err(|error| {
        windows::core::Error::new(windows::core::HRESULT(0x80004005_u32 as i32), error)
    })?;
    let environment = page
        .view
        .environment()
        .cast::<ICoreWebView2Environment9>()?;
    let owner = owner.clone();
    let tab = page.id;
    unsafe {
        browser.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
            &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut point = POINT::default();
                args.Location(&mut point)?;
                let source = with_tabs(&owner, |tabs, browser| {
                    let source = MenuSelection::capture(tabs, &owner, tab, point)?;
                    let fixture = browser.fixture.is_some()
                        && std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("quick-annotation");
                    Ok((source, fixture))
                });
                let Ok((source, fixture)) = source else { return Ok(()) };
                let fixture_command = fixture.then(|| usize::from(
                    Url::parse(&source.url).is_ok_and(|url| {
                        url.query_pairs().any(|(key, value)| key == "annotation-menu" && value == "picker")
                    }),
                ));
                let items = args.MenuItems()?;
                let mut count = 0;
                items.Count(&mut count)?;
                for (offset, (label, selection)) in [
                    (w!("Quick annotate"), source.clone()),
                    (w!("Annotate"), MenuSelection { point: None, ..source }),
                ].into_iter().enumerate() {
                    let item = environment.CreateContextMenuItem(label, None, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND)?;
                    let target = owner.clone();
                    item.add_CustomItemSelected(
                        &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                            let result = with_tabs(&target, |tabs, _| {
                                if !selection.current(tabs) {
                                    return Err("The Browser context selection has expired".into());
                                }
                                tabs.menu_annotation = Some(selection.clone());
                                Ok(())
                            });
                            if result.is_ok() {
                                let script = format!("window.dispatchEvent(new CustomEvent('hydra:quick-annotation',{{detail:{}}}))", json!(selection.ticket));
                                if let Err(error) = target.eval(&script) {
                                    eprintln!("Browser context annotation: {error}");
                                }
                            }
                            Ok(())
                        })),
                        &mut 0,
                    )?;
                    items.InsertValueAtIndex(count + offset as u32, &item)?;
                    if fixture_command == Some(offset) {
                        if count == 0 {
                            return Err(windows::core::Error::new(
                                windows::core::HRESULT(0x80004005_u32 as i32),
                                "The native fixture context menu has no standard commands",
                            ));
                        }
                        let mut command = 0;
                        item.CommandId(&mut command)?;
                        args.SetHandled(true)?;
                        args.SetSelectedCommandId(command)?;
                    }
                }
                Ok(())
            })),
            &mut 0,
        )
    }
}

pub(super) fn fixture_context_menu(page: &Page, zoom: bool) -> Result<(), String> {
    let browser = controller(page)?;
    unsafe {
        page.view
            .controller()
            .SetZoomFactor(if zoom { 1.5 } else { 1.0 })
    }
    .map_err(|error| error.to_string())?;
    for event in ["mousePressed", "mouseReleased"] {
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|status, _| status));
        let args = json!({"type":event,"x":26,"y":25,"button":"right","buttons":if event=="mousePressed"{2}else{0},"clickCount":1});
        unsafe {
            browser.CallDevToolsProtocolMethod(
                &windows::core::HSTRING::from("Input.dispatchMouseEvent"),
                &windows::core::HSTRING::from(args.to_string()),
                &handler,
            )
        }
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct Viewport {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Viewport {
    fn matches(&self, viewport: &Value) -> bool {
        [
            ("pageX", self.x),
            ("pageY", self.y),
            ("clientWidth", self.width),
            ("clientHeight", self.height),
        ]
        .into_iter()
        .all(|(key, value)| {
            viewport[key]
                .as_f64()
                .is_some_and(|current| (current - value).abs() <= 1.0)
        })
    }
}

fn controller(page: &Page) -> Result<ICoreWebView2, String> {
    // The caller owns the WebView2 controller's UI thread.
    unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())
}

fn evaluate(browser: &ICoreWebView2, context: i64, expression: &str) -> Result<Value, String> {
    let result = cdp(
        browser,
        "Runtime.evaluate",
        json!({
            "contextId": context, "expression": expression, "returnByValue": true,
        }),
    )?;
    if result.get("exceptionDetails").is_some() {
        return Err("The Browser annotation picker is unavailable".into());
    }
    Ok(result
        .pointer("/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

impl Pending {
    pub(super) fn start(
        page: &Page,
        session: &str,
        policy: ScreenshotPolicy,
    ) -> Result<Self, String> {
        Self::start_at(page, session, policy, None)
    }

    fn start_at(
        page: &Page,
        session: &str,
        policy: ScreenshotPolicy,
        point: Option<[f64; 2]>,
    ) -> Result<Self, String> {
        let document = page.signals.document.get();
        let url = page.view.url().map_err(|error| error.to_string())?;
        let parsed = Url::parse(&url).map_err(|_| "Open a website to annotate it")?;
        if !matches!(parsed.scheme(), "http" | "https")
            || url.len() > 2_048
            || page.signals.loading.get()
            || page.signals.load_failed.get()
        {
            return Err("Open a finished website to annotate it".into());
        }
        let browser = controller(page)?;
        let frame = cdp(&browser, "Page.getFrameTree", json!({}))?;
        let frame = frame
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .ok_or("The Browser document has closed")?;
        let world = cdp(
            &browser,
            "Page.createIsolatedWorld",
            json!({
                "frameId": frame, "worldName": "Hydra Annotation",
            }),
        )?;
        let context = world["executionContextId"]
            .as_i64()
            .ok_or("The Browser document has closed")?;
        let ticket = uuid::Uuid::new_v4().simple().to_string();
        let script = format!(
            r#"(() => {{
            globalThis.hydraCancelAnnotation?.();
            const entry = {{ ticket: {ticket}, ready: false, selection: null }};
            globalThis.hydraAnnotation = entry;
            Promise.resolve(({picker})(entry.ticket, {point})).then(selection => {{
                if (globalThis.hydraAnnotation !== entry) return;
                entry.selection = selection;
                entry.ready = true;
            }});
            return true;
        }})()"#,
            ticket = json!(ticket),
            point = json!(point),
            picker = include_str!("browser_annotation_picker.js")
        );
        let pending = Self {
            tab: page.id,
            context,
            document,
            url,
            ticket,
            session: session.into(),
            policy,
        };
        if !pending.current(page) {
            return Err("The Browser document changed".into());
        }
        evaluate(&browser, context, &script)?;
        if !pending.current(page) {
            pending.cancel(page);
            return Err("The Browser document changed".into());
        }
        Ok(pending)
    }

    pub(super) fn current(&self, page: &Page) -> bool {
        page.id == self.tab
            && page.signals.document.get() == self.document
            && page.view.url().ok().as_deref() == Some(&self.url)
    }

    pub(super) fn cancel(&self, page: &Page) {
        if !self.current(page) {
            return;
        }
        if let Ok(browser) = controller(page) {
            let script = format!(
                r#"(() => {{
                if (globalThis.hydraAnnotation?.ticket !== {ticket}) return;
                globalThis.hydraCancelAnnotation?.({ticket});
                delete globalThis.hydraAnnotation;
            }})()"#,
                ticket = json!(self.ticket)
            );
            let _ = evaluate(&browser, self.context, &script);
        }
    }

    pub(super) fn poll(&self, page: &Page, owner: &tauri::WebviewWindow) -> Result<Value, String> {
        self.poll_with_confirmation(page, || {
            rfd::MessageDialog::new()
                .set_title("Browser annotation")
                .set_description("Attach a screenshot of the selected part of this page?")
                .set_buttons(rfd::MessageButtons::YesNoCancel)
                .set_parent(owner)
                .show()
        })
    }

    fn poll_with_confirmation(
        &self,
        page: &Page,
        confirm: impl FnOnce() -> rfd::MessageDialogResult,
    ) -> Result<Value, String> {
        if !self.current(page) {
            return Ok(json!({"pending":false}));
        }
        let browser = controller(page)?;
        let selected = format!(
            "globalThis.hydraAnnotation?.ticket === {} && (globalThis.hydraAnnotation.selection?.current?.() ?? true)",
            json!(self.ticket),
        );
        let value = evaluate(
            &browser, self.context, &format!("({selected}) ? globalThis.hydraAnnotation : null"),
        )?;
        let current = || {
            self.current(page)
                && matches!(evaluate(&browser, self.context, &selected), Ok(Value::Bool(true)))
        };
        if value.is_null() || !self.current(page) {
            return Ok(json!({"pending":false}));
        }
        if value["ready"] != true {
            return Ok(json!({"pending":true}));
        }
        let mut selection = value["selection"].clone();
        if selection.is_null() {
            return Ok(json!({"pending":false}));
        }
        let mut url = Url::parse(&self.url).map_err(|error| error.to_string())?;
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_query(None);
        url.set_fragment(None);
        selection["url"] = json!(url.as_str());
        selection["sessionId"] = json!(self.session);
        let viewport = selection
            .as_object_mut()
            .and_then(|selection| selection.remove("viewport"))
            .and_then(|viewport| serde_json::from_value::<Viewport>(viewport).ok());
        let rectangle = serde_json::from_value::<Rect>(selection["rect"].clone()).ok();
        let screenshot = rectangle
            .zip(viewport)
            .and_then(|(rect, viewport)| {
                capture(&browser, rect, &viewport, || self.current(page) && self.policy.include(confirm) && current())
                    .ok().flatten()
            });
        if let Some(screenshot) = screenshot {
            selection["screenshot"] = screenshot;
        }
        if !current() {
            return Ok(json!({"pending":false}));
        }
        Ok(json!({"pending":false,"annotation":selection}))
    }
}

fn capture(
    browser: &ICoreWebView2,
    rect: Rect,
    selected: &Viewport,
    include: impl FnOnce() -> bool,
) -> Result<Option<Value>, String> {
    let layout = cdp(browser, "Page.getLayoutMetrics", json!({}))?;
    let viewport = &layout["cssVisualViewport"];
    let Some(x) = viewport["pageX"].as_f64() else {
        return Ok(None);
    };
    let Some(y) = viewport["pageY"].as_f64() else {
        return Ok(None);
    };
    let width = f64::from(rect.width);
    let height = f64::from(rect.height);
    if !selected.matches(viewport)
        || width < 1.0
        || height < 1.0
        || f64::from(rect.x) + width > viewport["clientWidth"].as_f64().unwrap_or(0.0).ceil()
        || f64::from(rect.y) + height > viewport["clientHeight"].as_f64().unwrap_or(0.0).ceil()
    {
        return Ok(None);
    }
    if !include() {
        return Ok(None);
    }
    let screenshot = cdp(
        browser,
        "Page.captureScreenshot",
        json!({
            "format":"png", "captureBeyondViewport":false,
            "clip":{"x":x + f64::from(rect.x),"y":y + f64::from(rect.y),
                    "width":width,"height":height,"scale":(1000.0 / width.max(height)).min(1.0)}
        }),
    )?;
    let layout = cdp(browser, "Page.getLayoutMetrics", json!({}))?;
    if !selected.matches(&layout["cssVisualViewport"]) {
        return Ok(None);
    }
    Ok(screenshot["data"]
        .as_str()
        .filter(|image| !image.is_empty() && image.len() <= 4_666_668)
        .map(|data| json!({"mediaType":"image/png","data":data})))
}

pub(super) fn fixture_gesture(page: &Page, region: bool) -> Result<(), String> {
    let browser = controller(page)?;
    let (left, top) = (26, 25);
    let (right, bottom) = if region { (144, 74) } else { (left, top) };
    for (event, x, y) in [
        ("mousePressed", left, top),
        ("mouseMoved", right, bottom),
        ("mouseReleased", right, bottom),
    ] {
        let pressed = event != "mouseReleased";
        let args = json!({
            "type":event, "x":x, "y":y, "buttons":u8::from(pressed),
            "button":if event == "mouseMoved" {"none"} else {"left"}, "clickCount":1,
        });
        cdp(&browser, "Input.dispatchMouseEvent", args)?;
    }
    Ok(())
}

#[cfg(test)]
mod ask_tests {
    use super::ScreenshotPolicy;
    use rfd::MessageDialogResult;

    #[test]
    fn annotation_ask_only_includes_an_explicit_yes() {
        assert!(ScreenshotPolicy::Ask.include(|| MessageDialogResult::Yes));
        for decision in [MessageDialogResult::No, MessageDialogResult::Cancel] {
            assert!(!ScreenshotPolicy::Ask.include(|| decision));
        }
    }

    #[test]
    fn annotation_fixed_preferences_do_not_request_confirmation() {
        assert!(ScreenshotPolicy::Include.include(|| panic!("Include must not prompt")));
        assert!(!ScreenshotPolicy::Never.include(|| panic!("Never must not prompt")));
    }
}
