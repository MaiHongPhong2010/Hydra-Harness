//! Personal page commands queued outside WebView2 callbacks on the owning window.
use super::{agent::cdp, allowed, with_tabs, Browser, Page, Signals, Tabs};
use crate::{browser_address::google_search, sign_in::external_link};
use base64::Engine;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};
use tauri::{Manager, Url};
use webview2_com::{
    take_pwstr, CallDevToolsProtocolMethodCompletedHandler, ContextMenuRequestedEventHandler,
    CustomItemSelectedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2ContextMenuItem, ICoreWebView2ContextMenuTarget, ICoreWebView2Environment9,
        ICoreWebView2_11, ICoreWebView2_16, ICoreWebView2_7, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
        COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE,
        COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER,
    },
    NewWindowRequestedEventHandler, PrintToPdfCompletedHandler,
};
use windows::core::{w, Interface, BOOL, HSTRING, PCWSTR, PWSTR};
use wry::WebViewExtWindows;

#[path = "browser_page_source.rs"]
mod source_text;

#[derive(Clone)]
pub(super) struct Source {
    pub(super) url: String,
    html: Rc<str>,
}

impl Source {
    pub(super) fn render(&self, page: &Page) -> Result<(), String> {
        let core = unsafe { page.view.controller().CoreWebView2() }.map_err(|e| e.to_string())?;
        let tree = cdp(&core, "Page.getFrameTree", json!({}))?;
        let frame = &tree["frameTree"]["frame"];
        let id = frame["id"]
            .as_str()
            .filter(|_| frame["url"] == "about:blank")
            .ok_or("The Browser source tab has navigated")?;
        cdp(
            &core,
            "Page.setDocumentContent",
            json!({"frameId": id, "html": self.html.as_ref()}),
        )?;
        Ok(())
    }
}

pub(super) struct Pending {
    document: u32,
    action: Action,
}

#[derive(Clone)]
enum Action {
    Open(Url),
    Print,
    SavePdf,
    Source,
    DeveloperTools,
}

pub(super) fn developer_tools(page: &Page) -> Result<(), String> {
    // Stable WebView2 has no close API to revoke an Inspector before returning Agent control.
    if !super::shortcut::Action::DeveloperTools.allowed(true, page.agent_session.is_none()) {
        return Err("Developer tools are available only in personal Browser tabs".into());
    }
    unsafe { page.view.controller().CoreWebView2().and_then(|core| core.OpenDevToolsWindow()) }
        .map_err(|error| error.to_string())
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Navigation {
    Link,
    Image,
    Selection,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum FixtureMenu {
    Navigation(Navigation),
    DeveloperTools,
}

impl Navigation {
    fn label(self) -> PCWSTR {
        match self {
            Self::Link => w!("Open link in new tab"),
            Self::Image => w!("Open image in new tab"),
            Self::Selection => w!("Search Google for selected text"),
        }
    }

    fn replaces(self, name: &str) -> bool {
        match self {
            Self::Link => matches!(
                name,
                "openLinkInNewTab" | "openLinkInNewWindow" | "openLinkInPrivateWindow"
            ),
            Self::Image => matches!(name, "openImageInNewTab" | "openImageInNewWindow"),
            Self::Selection => {
                name.starts_with("searchWebFor") || name.starts_with("searchTheWebFor")
            }
        }
    }

    fn destination(self, value: &str, host: &Url, fixture: Option<&Url>) -> Option<Url> {
        let url = match self {
            Self::Link | Self::Image => external_link(value, host).ok()?,
            Self::Selection => {
                let query = value.trim();
                if query.is_empty() || query.len() > 4_096 {
                    return None;
                }
                google_search(query)
            }
        };
        allowed(&url, host, fixture).then_some(url)
    }

    fn capture(self, target: &ICoreWebView2ContextMenuTarget) -> windows::core::Result<String> {
        let mut value = PWSTR::null();
        // The context menu target and its allocated strings belong to this callback.
        unsafe {
            match self {
                Self::Link => {
                    let mut has_link = BOOL::default();
                    target.HasLinkUri(&mut has_link)?;
                    if has_link.as_bool() {
                        target.LinkUri(&mut value)?;
                    }
                }
                Self::Image => {
                    let mut kind = COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND::default();
                    target.Kind(&mut kind)?;
                    if kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE {
                        let mut has_source = BOOL::default();
                        target.HasSourceUri(&mut has_source)?;
                        if has_source.as_bool() {
                            target.SourceUri(&mut value)?;
                        }
                    }
                }
                Self::Selection => {
                    let mut editable = BOOL::default();
                    let mut has_selection = BOOL::default();
                    target.IsEditable(&mut editable)?;
                    target.HasSelection(&mut has_selection)?;
                    if !editable.as_bool() && has_selection.as_bool() {
                        target.SelectionText(&mut value)?;
                    }
                }
            }
        }
        Ok(take_pwstr(value))
    }
}

fn command_item(
    environment: &ICoreWebView2Environment9,
    label: PCWSTR,
    signals: &Rc<Signals>,
    document: u32,
    action: Action,
) -> windows::core::Result<ICoreWebView2ContextMenuItem> {
    // WebView2 owns the callback and calls it on the owning window's thread.
    unsafe {
        let item = environment.CreateContextMenuItem(
            label,
            None,
            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
        )?;
        let signals = Rc::downgrade(signals);
        item.add_CustomItemSelected(
            &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                if let Some(signals) = signals.upgrade() {
                    if matches!(action, Action::DeveloperTools)
                        && std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("personal-inspector") {
                        eprintln!("hydra desktop: Inspector fixture received the custom item selection");
                    }
                    *signals.page_command.borrow_mut() = Some(Pending {
                        document,
                        action: action.clone(),
                    });
                }
                Ok(())
            })),
            &mut 0,
        )?;
        Ok(item)
    }
}

pub(super) fn install(page: &Page, owner: &tauri::WebviewWindow) -> windows::core::Result<()> {
    let core = unsafe { page.view.controller().CoreWebView2()? };
    if page.agent_session.is_some() {
        let signals = page.signals.clone();
        unsafe {
            core.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    if super::inflight::blocks_native_menu(&signals, true) {
                        args.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        }
        return Ok(());
    }
    let signals = page.signals.clone();
    let host = owner.state::<Browser>().host.clone();
    unsafe {
        core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                args.SetHandled(true)?;
                let mut gesture = BOOL::default();
                args.IsUserInitiated(&mut gesture)?;
                if !gesture.as_bool() {
                    return Ok(());
                }
                let mut url = PWSTR::null();
                args.Uri(&mut url)?;
                if let Ok(url) = external_link(&take_pwstr(url), &host) {
                    *signals.page_command.borrow_mut() = Some(Pending {
                        document: signals.document.get(),
                        action: Action::Open(url),
                    });
                }
                Ok(())
            })),
            &mut 0,
        )?;
    }
    let environment = page
        .view
        .environment()
        .cast::<ICoreWebView2Environment9>()?;
    let tab = page.id;
    let owner = owner.clone();
    let signals = page.signals.clone();
    let current_items = RefCell::new(Vec::new());
    unsafe {
        core.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
            &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let current = with_tabs(&owner, |tabs, _| {
                    if tabs.active != Some(tab)
                        || tabs
                            .bounds
                            .rect(&owner)
                            .map_err(|e| e.to_string())?
                            .is_none()
                    {
                        return Err("Select the visible Browser tab".into());
                    }
                    tabs.require_manual(tab)?;
                    Ok(())
                });
                if current.is_err() {
                    return Ok(());
                }
                let document = signals.document.get();
                let items = args.MenuItems()?;
                // WebView2 reports the selection after the request handler returns.
                drop(current_items.replace(Vec::new()));
                let navigation = [Navigation::Link, Navigation::Image, Navigation::Selection];
                let mut count = 0;
                items.Count(&mut count)?;
                for index in (0..count).rev() {
                    let mut name = PWSTR::null();
                    items.GetValueAtIndex(index)?.Name(&mut name)?;
                    let name = take_pwstr(name);
                    if matches!(name.as_str(), "print" | "viewSource")
                        || navigation.iter().any(|action| action.replaces(&name))
                    {
                        items.RemoveValueAtIndex(index)?;
                    }
                }
                let target = args.ContextMenuTarget()?;
                let browser = owner.state::<Browser>();
                let phase = std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE");
                let fixture = browser.fixture.is_some() && phase.as_deref() == Ok("page-menu");
                let inspector_fixture = browser.fixture.is_some() && phase.as_deref() == Ok("personal-inspector");
                let fixture_action = (fixture || inspector_fixture).then(|| signals.page_menu_fixture.take()).flatten();
                if fixture_action == Some(FixtureMenu::DeveloperTools)
                    && super::shortcut_guard_smoke::inspector_desktop().is_err() {
                    return Ok(());
                }
                if fixture_action.is_some() {
                    args.SetHandled(true)?;
                }
                let inspector_step = |name: &str, error: &windows::core::Error| {
                    if inspector_fixture {
                        eprintln!("hydra desktop: Inspector fixture {name} failed: {error}");
                    }
                };
                if fixture_action == Some(FixtureMenu::DeveloperTools) {
                    eprintln!("hydra desktop: Inspector fixture received the WebView2 page menu");
                }
                let mut index = 0;
                for action in navigation {
                    let value = action.capture(&target).inspect_err(|error| inspector_step("target capture", error))?;
                    let Some(url) = action
                        .destination(&value, &browser.host, browser.fixture.as_ref())
                        .filter(|url| browser.site_allowed(url))
                    else {
                        continue;
                    };
                    let item = command_item(
                        &environment,
                        action.label(),
                        &signals,
                        document,
                        Action::Open(url),
                    )?;
                    items.InsertValueAtIndex(index, &item)?;
                    current_items.borrow_mut().push(item.clone());
                    index += 1;
                    if fixture_action == Some(FixtureMenu::Navigation(action)) {
                        let mut command = 0;
                        item.CommandId(&mut command)?;
                        args.SetSelectedCommandId(command)?;
                    }
                }
                for (label, action) in [
                    (w!("Print…"), Action::Print),
                    (w!("Save as PDF…"), Action::SavePdf),
                    (w!("View page source"), Action::Source),
                    (w!("Developer tools"), Action::DeveloperTools),
                ] {
                    let selected = (matches!(action, Action::Source) && fixture && fixture_action.is_none())
                        || (matches!(action, Action::DeveloperTools) && fixture_action == Some(FixtureMenu::DeveloperTools));
                    let item = command_item(&environment, label, &signals, document, action)
                        .inspect_err(|error| inspector_step("command creation", error))?;
                    items.Count(&mut count).inspect_err(|error| inspector_step("item count", error))?;
                    items.InsertValueAtIndex(count, &item)
                        .inspect_err(|error| inspector_step("command insertion", error))?;
                    current_items.borrow_mut().push(item.clone());
                    if selected {
                        let mut command = 0;
                        item.CommandId(&mut command).inspect_err(|error| inspector_step("command ID", error))?;
                        args.SetHandled(true).inspect_err(|error| inspector_step("handled selection", error))?;
                        args.SetSelectedCommandId(command)
                            .inspect_err(|error| inspector_step("command selection", error))?;
                        if inspector_fixture {
                            eprintln!("hydra desktop: Inspector fixture submitted the selected menu item {command}");
                        }
                    }
                }
                Ok(())
            })),
            &mut 0,
        )
    }
}

fn selected_personal_page<'a>(
    tabs: &'a Tabs,
    owner: &tauri::WebviewWindow,
    tab: u32,
    document: u32,
) -> Result<Option<&'a Page>, String> {
    if tabs.active != Some(tab)
        || tabs
            .bounds
            .rect(owner)
            .map_err(|error| error.to_string())?
            .is_none()
    {
        return Ok(None);
    }
    let page = &tabs.pages[tabs.index(tab)?];
    Ok((page.agent_session.is_none() && page.signals.document.get() == document).then_some(page))
}

fn show_pdf_error(owner: &tauri::WebviewWindow, detail: &str) {
    if owner.get_webview_window(owner.label()).is_none() {
        return;
    }
    let dialog = rfd::AsyncMessageDialog::new()
        .set_parent(owner)
        .set_level(rfd::MessageLevel::Error)
        .set_title("Could not save PDF")
        .set_description(detail)
        .show();
    tauri::async_runtime::spawn(dialog);
}

fn save_pdf(owner: &tauri::WebviewWindow, tab: u32, document: u32) {
    let picker = rfd::AsyncFileDialog::new()
        .set_parent(owner)
        .set_title("Save page as PDF")
        .add_filter("PDF document", &["pdf"])
        .set_file_name("page.pdf")
        .save_file();
    let owner = owner.clone();
    tauri::async_runtime::spawn(async move {
        let Some(file) = picker.await else { return };
        let window = owner.clone();
        let _ = owner.run_on_main_thread(move || {
            let result = with_tabs(&window, |tabs, _| {
                let Some(page) = selected_personal_page(tabs, &window, tab, document)? else {
                    return Err(
                        "The selected Browser page changed. Choose Save as PDF again.".into()
                    );
                };
                let callback_window = window.clone();
                let completed = PrintToPdfCompletedHandler::create(Box::new(move |status, saved| {
                    if status.is_err() || !saved {
                        show_pdf_error(
                            &callback_window,
                            "WebView2 could not write the PDF. Check the destination and any active print job.",
                        );
                    }
                    Ok(())
                }));
                let path = HSTRING::from(file.path().as_os_str());
                unsafe {
                    page.view.controller().CoreWebView2().and_then(|core| {
                        core.cast::<ICoreWebView2_7>()?
                            .PrintToPdf(PCWSTR(path.as_ptr()), None, &completed)
                    })
                }
                .map_err(|error| error.to_string())
            });
            if let Err(error) = result {
                show_pdf_error(&window, &error);
            }
        });
    });
}

pub(super) fn drain(
    tabs: &mut Tabs,
    owner: &tauri::WebviewWindow,
    browser: &Browser,
) -> Result<(), String> {
    let pending = tabs.pages.iter().find_map(|page| {
        page.signals
            .page_command
            .borrow_mut()
            .take()
            .map(|command| (page.id, command))
    });
    let Some((tab, command)) = pending else {
        return Ok(());
    };
    let Some(page) = selected_personal_page(tabs, owner, tab, command.document)? else {
        return Ok(());
    };
    match command.action {
        Action::DeveloperTools => {
            developer_tools(page)?;
            if browser.fixture.is_some() && std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("personal-inspector") {
                eprintln!("hydra desktop: Inspector fixture opened DevTools from the WebView2 menu");
            }
        }
        Action::Open(url) => {
            if allowed(&url, &browser.host, browser.fixture.as_ref()) && browser.site_allowed(&url)
            {
                tabs.add(owner, browser, Some(url), None)?;
            }
        }
        Action::Print => unsafe {
            page.view
                .controller()
                .CoreWebView2()
                .and_then(|core| {
                    core.cast::<ICoreWebView2_16>()?
                        .ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER)
                })
                .map_err(|e| e.to_string())?;
        },
        Action::SavePdf => save_pdf(owner, tab, command.document),
        Action::Source => {
            let url = page.view.url().map_err(|e| e.to_string())?;
            let mut resource = browser.address(&url)?;
            resource.set_fragment(None);
            let core =
                unsafe { page.view.controller().CoreWebView2() }.map_err(|e| e.to_string())?;
            cdp(&core, "Page.enable", json!({}))?;
            let tree = cdp(&core, "Page.getFrameTree", json!({}))?;
            let frame = tree
                .pointer("/frameTree/frame/id")
                .and_then(serde_json::Value::as_str)
                .ok_or("The Browser document has closed")?;
            let reply = cdp(
                &core,
                "Page.getResourceContent",
                json!({"frameId":frame,"url":resource.as_str()}),
            )?;
            let content = reply["content"]
                .as_str()
                .ok_or("The loaded page source is unavailable")?;
            if content.len() > 12 * 1024 * 1024 {
                return Err("Page source exceeds 8 MiB".into());
            }
            let content = if reply["base64Encoded"] == true {
                String::from_utf8(
                    base64::engine::general_purpose::STANDARD
                        .decode(content)
                        .map_err(|e| e.to_string())?,
                )
                .map_err(|_| "The loaded page source is not text")?
            } else {
                content.into()
            };
            if content.len() > 8 * 1024 * 1024 {
                return Err("Page source exceeds 8 MiB".into());
            }
            if page.signals.document.get() != command.document {
                return Err("The Browser document changed while reading its source".into());
            }
            let source = Source {
                url: format!("view-source:{url}"),
                html: source_text::html(&url, &content).into(),
            };
            tabs.add_source(owner, browser, source)?;
        }
    }
    tabs.sync_visibility(owner).map_err(|e| e.to_string())
}

impl Tabs {
    pub(super) fn add_source(
        &mut self,
        owner: &tauri::WebviewWindow,
        browser: &Browser,
        source: Source,
    ) -> Result<u32, String> {
        let id = self.add_page(owner, browser, None, None, false, false)?;
        let page = &self.pages[self.index(id)?];
        if let Err(error) = source.render(page) {
            self.pages.retain(|page| page.id != id);
            return Err(error);
        }
        *page.signals.source.borrow_mut() = Some(source);
        self.active = Some(id);
        Ok(id)
    }
}

pub(super) fn fixture(
    page: &Page,
    click: bool,
    host_click: bool,
    menu: Option<&str>,
    host: &Url,
) -> Result<serde_json::Value, String> {
    let core = unsafe { page.view.controller().CoreWebView2() }.map_err(|e| e.to_string())?;
    if page.signals.source.borrow().is_some() {
        let response = cdp(
            &core,
            "Runtime.evaluate",
            json!({"expression":"({text:document.querySelector('pre')?.textContent,bridge:!!(window.__TAURI_INTERNALS__||window.hydraBrowser),opener:window.opener!==null,origin:location.origin})","returnByValue":true}),
        )?;
        return Ok(response
            .pointer("/result/value")
            .cloned()
            .unwrap_or_default());
    }
    if let Some(menu) = menu {
        let (action, y) = match menu {
            "link" => (FixtureMenu::Navigation(Navigation::Link), 25),
            "image" => (FixtureMenu::Navigation(Navigation::Image), 118),
            "developerTools" if page.agent_session.is_none()
                && std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("personal-inspector") => {
                super::shortcut_guard_smoke::inspector_desktop()?;
                (FixtureMenu::DeveloperTools, 25)
            }
            _ => return Err("Unsupported Browser context menu fixture".into()),
        };
        page.signals.page_menu_fixture.set(Some(action));
        for (kind, buttons) in [("mousePressed", 2), ("mouseReleased", 0)] {
            let handler =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|status, _| status));
            let params = json!({
                "type":kind, "x":26, "y":y, "button":"right", "buttons":buttons, "clickCount":1
            });
            // Dispatch without waiting on the native menu callback while Tabs is borrowed.
            unsafe {
                core.CallDevToolsProtocolMethod(
                    &HSTRING::from("Input.dispatchMouseEvent"),
                    &HSTRING::from(params.to_string()),
                    &handler,
                )
            }
            .map_err(|error| error.to_string())?;
        }
        return Ok(serde_json::Value::Null);
    }
    if click {
        if host_click {
            cdp(
                &core,
                "Runtime.evaluate",
                json!({"expression":format!("document.querySelector('a').href={}", json!(host.as_str()))}),
            )?;
        }
        for kind in ["mousePressed", "mouseReleased"] {
            cdp(
                &core,
                "Input.dispatchMouseEvent",
                json!({"type":kind,"x":40,"y":20,"button":"left","clickCount":1}),
            )?;
        }
    } else {
        cdp(
            &core,
            "Runtime.evaluate",
            json!({"expression":format!("window.open({}); window.open('javascript:alert(1)')", json!(host.as_str()))}),
        )?;
    }
    Ok(serde_json::Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_and_image_commands_open_only_allowed_http_destinations() {
        let host = Url::parse("http://127.0.0.1:23231").unwrap();
        let fixture = Url::parse("http://127.0.0.1:23232").unwrap();
        for action in [Navigation::Link, Navigation::Image] {
            let address = "http://127.0.0.1:23232/Ti%E1%BA%BFng?q=a&n=b#top";
            assert_eq!(
                action
                    .destination(address, &host, Some(&fixture))
                    .unwrap()
                    .as_str(),
                address
            );
            for blocked in [
                "",
                "ordinary text",
                "javascript:alert(1)",
                "data:image/png;base64,x",
                "file:///private.png",
                "http://localhost:23231/link",
                "http://example.test:23231/link",
                "https://user:password@example.test/link",
            ] {
                assert!(
                    action.destination(blocked, &host, None).is_none(),
                    "{blocked}"
                );
            }
            assert!(action
                .destination("https://example.test", &host, Some(&fixture))
                .is_none());
        }
    }

    #[test]
    fn selected_text_is_encoded_as_a_google_query() {
        let host = Url::parse("http://127.0.0.1:23231").unwrap();
        let selection = "  Tiếng Việt & café? <tag>
Rust  ";
        let target = Navigation::Selection
            .destination(selection, &host, None)
            .unwrap();
        assert_eq!(
            target.origin().ascii_serialization(),
            "https://www.google.com"
        );
        assert_eq!(target.path(), "/search");
        assert_eq!(
            target.query_pairs().collect::<Vec<_>>(),
            [("q".into(), selection.trim().into())]
        );
        assert!(Navigation::Selection
            .destination("   ", &host, None)
            .is_none());
        assert!(Navigation::Selection
            .destination(&"x".repeat(4_097), &host, None)
            .is_none());
        assert!(Navigation::Selection
            .destination(selection, &host, Some(&host))
            .is_none());
    }

    #[test]
    fn menu_replacement_preserves_native_copy_and_save_items() {
        let actions = [Navigation::Link, Navigation::Image, Navigation::Selection];
        for name in [
            "openLinkInNewWindow",
            "openImageInNewTab",
            "searchTheWebForExample",
        ] {
            assert!(actions.iter().any(|action| action.replaces(name)));
        }
        for name in ["copy", "copyLink", "copyImage", "saveImageAs", "saveLinkAs"] {
            assert!(!actions.iter().any(|action| action.replaces(name)));
        }
    }
}
