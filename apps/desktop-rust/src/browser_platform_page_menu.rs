//! Personal page commands queued outside WebView2 callbacks on the owning window.
use super::{agent::cdp, with_tabs, Browser, Page, Tabs};
use base64::Engine;
use serde_json::json;
use tauri::Manager;
use webview2_com::{
    take_pwstr, ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment9, ICoreWebView2_11, ICoreWebView2_16,
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND, COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER,
    },
    NewWindowRequestedEventHandler,
};
use windows::core::{w, Interface, BOOL, PWSTR};
use wry::WebViewExtWindows;

#[path = "browser_page_source.rs"]
mod source_text;

#[derive(Clone)]
pub(super) struct Source {
    pub(super) url: String,
    pub(super) html: String,
}

pub(super) struct Pending {
    document: u32,
    action: Action,
}

enum Action {
    Open(String),
    Print,
    Source,
}

pub(super) fn install(page: &Page, owner: &tauri::WebviewWindow) -> windows::core::Result<()> {
    if page.agent_session.is_some() {
        return Ok(());
    }
    let core = unsafe { page.view.controller().CoreWebView2()? };
    let signals = page.signals.clone();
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
                *signals.page_command.borrow_mut() = Some(Pending {
                    document: signals.document.get(),
                    action: Action::Open(take_pwstr(url)),
                });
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
                let mut count = 0;
                items.Count(&mut count)?;
                for index in (0..count).rev() {
                    let mut name = PWSTR::null();
                    items.GetValueAtIndex(index)?.Name(&mut name)?;
                    if matches!(take_pwstr(name).as_str(), "print" | "viewSource") {
                        items.RemoveValueAtIndex(index)?;
                    }
                }
                for (label, source) in [(w!("Print…"), false), (w!("View page source"), true)] {
                    let item = environment.CreateContextMenuItem(
                        label,
                        None,
                        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                    )?;
                    let selected = signals.clone();
                    item.add_CustomItemSelected(
                        &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                            *selected.page_command.borrow_mut() = Some(Pending {
                                document,
                                action: if source {
                                    Action::Source
                                } else {
                                    Action::Print
                                },
                            });
                            Ok(())
                        })),
                        &mut 0,
                    )?;
                    items.Count(&mut count)?;
                    items.InsertValueAtIndex(count, &item)?;
                    if source
                        && std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref()
                            == Ok("page-menu")
                    {
                        let fixture = owner.state::<Browser>().fixture.is_some();
                        if fixture {
                            let mut command = 0;
                            item.CommandId(&mut command)?;
                            args.SetHandled(true)?;
                            args.SetSelectedCommandId(command)?;
                        }
                    }
                }
                Ok(())
            })),
            &mut 0,
        )
    }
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
    let index = tabs.index(tab)?;
    let page = &tabs.pages[index];
    if tabs.active != Some(tab)
        || tabs
            .bounds
            .rect(owner)
            .map_err(|e| e.to_string())?
            .is_none()
        || page.agent_session.is_some()
        || page.signals.document.get() != command.document
    {
        return Ok(());
    }
    match command.action {
        Action::Open(url) => {
            if let Ok(url) = browser.address(&url) {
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
        Action::Source => {
            let url = page.view.url().map_err(|e| e.to_string())?;
            let mut resource = browser.address(&url)?;
            resource.set_fragment(None);
            let core =
                unsafe { page.view.controller().CoreWebView2() }.map_err(|e| e.to_string())?;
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
                html: source_text::html(&url, &content),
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
        let id = self.add(owner, browser, None, None)?;
        let page = &self.pages[self.index(id)?];
        *page.signals.source.borrow_mut() = Some(source.clone());
        page.view
            .load_html(&source.html)
            .map_err(|e| e.to_string())?;
        Ok(id)
    }
}

pub(super) fn fixture(
    page: &Page,
    click: bool,
    host_click: bool,
    host: &tauri::Url,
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
