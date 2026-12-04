//! User-selected vault entries fill the visible personal tab's main document.
use super::{agent::cdp, vault, with_tabs, Page, Tabs};
use serde_json::{json, Value};
use std::{cell::Cell, rc::Rc};
use tauri::{Url, WebviewWindow};
use webview2_com::{
    ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2ContextMenuRequestedEventArgs, ICoreWebView2Environment9, ICoreWebView2_11,
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU,
    },
};
use windows::{
    core::{Interface, BOOL, HSTRING},
    Win32::Foundation::POINT,
};
use wry::WebViewExtWindows;

#[derive(Clone)]
struct Selection {
    tab: u32,
    document: u32,
    url: String,
    origin: String,
    session: Option<String>,
    point: [f64; 2],
    scale: f64,
}

impl Selection {
    fn capture(tabs: &Tabs, owner: &WebviewWindow, tab: u32, point: POINT) -> Result<Self, String> {
        if tabs.active != Some(tab)
            || tabs
                .bounds
                .rect(owner)
                .map_err(|error| error.to_string())?
                .is_none()
        {
            return Err("Select a visible personal Browser tab to fill it".into());
        }
        let page = &tabs.pages[tabs.index(tab)?];
        if page.agent_session.is_some() || page.signals.loading.get() {
            return Err("Saved autofill is available in finished personal tabs".into());
        }
        let url = page.view.url().map_err(|error| error.to_string())?;
        let parsed = Url::parse(&url).map_err(|_| "Open a website to fill it")?;
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err("Open an HTTP or HTTPS website to fill it".into());
        }
        let mut zoom = 1.0;
        let mut scale = 1.0;
        unsafe {
            page.view
                .controller()
                .ZoomFactor(&mut zoom)
                .map_err(|error| error.to_string())?;
            page.view
                .controller()
                .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller3>()
                .map_err(|error| error.to_string())?
                .RasterizationScale(&mut scale)
                .map_err(|error| error.to_string())?;
        }
        let scale = zoom * scale;
        if !scale.is_finite() || scale <= 0.0 || point.x < 0 || point.y < 0 {
            return Err("The Browser form point is unavailable".into());
        }
        Ok(Self {
            tab,
            document: page.signals.document.get(),
            origin: parsed.origin().ascii_serialization(),
            url,
            session: tabs.bound_session().map(str::to_owned),
            point: [f64::from(point.x) / scale, f64::from(point.y) / scale],
            scale,
        })
    }

    fn current(&self, tabs: &Tabs, owner: &WebviewWindow) -> bool {
        if tabs.active != Some(self.tab)
            || tabs.bound_session() != self.session.as_deref()
            || tabs.bounds.rect(owner).ok().flatten().is_none()
        {
            return false;
        }
        tabs.pages.iter().any(|page| {
            let mut zoom = 0.0;
            let mut scale = 0.0;
            let unchanged_scale = unsafe {
                page.view.controller().ZoomFactor(&mut zoom).is_ok()
                    && page.view.controller().cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller3>()
                        .is_ok_and(|controller| controller.RasterizationScale(&mut scale).is_ok())
                    && (zoom * scale - self.scale).abs() <= 0.001
            };
            page.id == self.tab
                && page.agent_session.is_none()
                && !page.signals.loading.get()
                && page.signals.document.get() == self.document
                && page.view.url().ok().as_deref() == Some(self.url.as_str())
                && unchanged_scale
        })
    }

    fn fill(&self, owner: &WebviewWindow, key: &str, contact: bool) -> Result<(), String> {
        with_tabs(owner, |tabs, _| {
            if self.current(tabs, owner) {
                Ok(())
            } else {
                Err("The Browser form selection has expired".into())
            }
        })?;
        if contact && !confirm_contact(owner, &self.origin)? {
            return Ok(());
        }
        with_tabs(owner, |tabs, browser| {
            if !self.current(tabs, owner) {
                return Err("The Browser form selection has expired".into());
            }
            if !super::sites::allowed(
                &browser.profile,
                &Url::parse(&self.url).map_err(|error| error.to_string())?,
            )
            .map_err(|error| error.to_string())?
            {
                return Err("This website is blocked in Browser settings".into());
            }
            let page = &tabs.pages[tabs.index(self.tab)?];
            let webview = unsafe { page.view.controller().CoreWebView2() }
                .map_err(|error| error.to_string())?;
            let tree = cdp(&webview, "Page.getFrameTree", json!({}))?;
            let frame = tree
                .pointer("/frameTree/frame/id")
                .and_then(Value::as_str)
                .ok_or("The Browser document has closed")?;
            let world = cdp(
                &webview,
                "Page.createIsolatedWorld",
                json!({"frameId":frame,"worldName":"Hydra user autofill"}),
            )?;
            let context = world["executionContextId"]
                .as_i64()
                .ok_or("The Browser document has closed")?;
            if !self.current(tabs, owner) {
                return Err("The Browser form selection has expired".into());
            }
            let mut command = vault::resolve_fill(&browser.profile, key, &self.origin, contact)
                .map_err(|error| error.to_string())?;
            command["x"] = json!(self.point[0]);
            command["y"] = json!(self.point[1]);
            // The isolated context is destroyed by navigation. Only the field count returns.
            let result = cdp(
                &webview,
                "Runtime.evaluate",
                json!({"contextId":context,"returnByValue":true,
                "expression":format!("{}({})", include_str!("browser_autofill_page.js"), command)}),
            )?;
            if result.get("exceptionDetails").is_some() {
                return Err("The Browser form could not be filled".into());
            }
            Ok(())
        })
    }
}

fn confirm_contact(owner: &WebviewWindow, origin: &str) -> Result<bool, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO,
    };
    let title = "Fill contact information?\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let message = format!("Fill saved contact information on {origin}?\nOnly fields with standard autocomplete labels will be filled.\0")
        .encode_utf16().collect::<Vec<_>>();
    let parent = owner.hwnd().map_err(|error| error.to_string())?;
    // The second button defaults to No, including Enter without a deliberate choice.
    Ok(unsafe {
        MessageBoxW(
            parent.0,
            message.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        )
    } == IDYES)
}

fn label(value: &str, contact: bool) -> String {
    let label = value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect::<String>();
    if label.is_empty() {
        if contact {
            "Saved contact".into()
        } else {
            "Saved login".into()
        }
    } else {
        label
    }
}

unsafe fn append(
    owner: &WebviewWindow,
    tab: u32,
    environment: &ICoreWebView2Environment9,
    args: &ICoreWebView2ContextMenuRequestedEventArgs,
    generation: Rc<Cell<u64>>,
) -> windows::core::Result<()> {
    let version = generation.get().wrapping_add(1);
    generation.set(version);
    let target = args.ContextMenuTarget()?;
    let mut main = BOOL::default();
    let mut editable = BOOL::default();
    target.IsRequestedForMainFrame(&mut main)?;
    target.IsEditable(&mut editable)?;
    if !main.as_bool() || !editable.as_bool() {
        return Ok(());
    }
    let mut point = POINT::default();
    args.Location(&mut point)?;
    let source = with_tabs(owner, |tabs, browser| {
        let source = Selection::capture(tabs, owner, tab, point)?;
        let entries =
            vault::menu(&browser.profile, &source.origin).map_err(|error| error.to_string())?;
        Ok((source, entries))
    });
    let Ok((source, entries)) = source else {
        return Ok(());
    };
    let items = args.MenuItems()?;
    for contact in [false, true] {
        let menu = environment.CreateContextMenuItem(
            &HSTRING::from(if contact {
                "Autofill contact"
            } else {
                "Autofill login"
            }),
            None,
            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU,
        )?;
        let children = menu.Children()?;
        let matching = entries
            .iter()
            .filter(|entry| entry.2 == contact)
            .collect::<Vec<_>>();
        if matching.is_empty() {
            let item = environment.CreateContextMenuItem(
                &HSTRING::from(if contact {
                    "No saved contacts"
                } else {
                    "No saved login for this site"
                }),
                None,
                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
            )?;
            item.SetIsEnabled(false)?;
            children.InsertValueAtIndex(0, &item)?;
        }
        for (index, (key, name, _)) in matching.into_iter().enumerate() {
            let item = environment.CreateContextMenuItem(
                &HSTRING::from(label(name, contact)),
                None,
                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
            )?;
            let owner = owner.clone();
            let source = source.clone();
            let key = key.clone();
            let generation = Rc::clone(&generation);
            item.add_CustomItemSelected(
                &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                    if generation.get() != version {
                        return Ok(());
                    }
                    generation.set(version.wrapping_add(1));
                    if source.fill(&owner, &key, contact).is_err() {
                        eprintln!("Browser saved autofill could not complete");
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            children.InsertValueAtIndex(index as u32, &item)?;
        }
        let mut count = 0;
        items.Count(&mut count)?;
        items.InsertValueAtIndex(count, &menu)?;
    }
    Ok(())
}

pub(super) fn install_menu(page: &Page, owner: &WebviewWindow) -> windows::core::Result<()> {
    let browser = unsafe { page.view.controller().CoreWebView2()? };
    let environment = page
        .view
        .environment()
        .cast::<ICoreWebView2Environment9>()?;
    let owner = owner.clone();
    let tab = page.id;
    let generation = Rc::new(Cell::new(0));
    unsafe {
        browser
            .cast::<ICoreWebView2_11>()?
            .add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        append(&owner, tab, &environment, &args, Rc::clone(&generation))?;
                    }
                    Ok(())
                })),
                &mut 0,
            )
    }
}
