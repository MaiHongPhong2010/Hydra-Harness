//! Gesture popups retain their source's isolated profile and explicit tab selection.
use super::{Browser, Page, Signals, Tabs, inflight};
use crate::sign_in::external_link;
use serde_json::{Value, json};
use std::rc::Rc;
use tauri::{Manager, Url, WebviewWindow};
use webview2_com::{NewWindowRequestedEventHandler, take_pwstr,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_20, ICoreWebView2FrameInfo2,
        ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2NewWindowRequestedEventArgs3}};
use windows::core::{BOOL, Interface, PWSTR};
use wry::WebViewExtWindows;

struct Source {
    tab: u32,
    session: String,
    document: u32,
    revision: u32,
    origin: String,
    url: String,
}

struct Permit {
    source: Source,
    guard: inflight::Guard,
}

enum Owner {
    Agent(Rc<Permit>),
    Manual(Source),
}

struct Pending {
    owner: Owner,
    destination: Option<Url>,
}

#[derive(Default)]
pub(super) struct State {
    input: Option<Rc<Permit>>,
    pending: Option<Pending>,
}

pub(super) struct Input {
    signals: Rc<Signals>,
}

impl Drop for Input {
    fn drop(&mut self) {
        self.signals.popup.borrow_mut().input = None;
    }
}

fn source(page: &Page) -> Result<Source, String> {
    let url = page.view.url().map_err(|error| error.to_string())?;
    let origin = Url::parse(&url).map_err(|error| error.to_string())?.origin().ascii_serialization();
    if page.signals.agent_origin.borrow().as_deref() != Some(origin.as_str()) {
        return Err("Observe an authorized Browser page before opening a popup".into());
    }
    Ok(Source {
        tab: page.id,
        session: page.agent_session.clone().ok_or("Popup source is not an Agent tab")?,
        document: page.signals.document.get(),
        revision: page.signals.control_revision.get(),
        origin, url,
    })
}

pub(super) fn input(page: &Page) -> Option<Input> {
    let permit = Rc::new(Permit { source: source(page).ok()?, guard: inflight::guard(&page.signals).ok()? });
    permit.guard.check().ok()?;
    let mut state = page.signals.popup.borrow_mut();
    if state.input.is_some() { return None; }
    if state.pending.as_ref().is_some_and(|pending| match &pending.owner {
        Owner::Agent(permit) => permit.guard.check().is_err(),
        Owner::Manual(_) => true,
    }) { state.pending = None; }
    state.input = Some(permit);
    Some(Input { signals: page.signals.clone() })
}

fn unchanged(page: &Page, ticket: &Source) -> bool {
    page.id == ticket.tab && page.agent_session.as_deref() == Some(ticket.session.as_str())
        && page.signals.document.get() == ticket.document
        && page.signals.control_revision.get() == ticket.revision
        && !page.signals.loading.get() && !page.signals.dialog.is_pending()
        && page.view.url().ok().as_deref() == Some(ticket.url.as_str())
}

fn main_source(sender: &ICoreWebView2, args: &ICoreWebView2NewWindowRequestedEventArgs) -> Option<String> {
    unsafe {
        let mut main_frame = 0;
        sender.cast::<ICoreWebView2_20>().ok()?.FrameId(&mut main_frame).ok()?;
        let frame = args.cast::<ICoreWebView2NewWindowRequestedEventArgs3>().ok()?.OriginalSourceFrameInfo().ok()?;
        let mut source_frame = 0;
        frame.cast::<ICoreWebView2FrameInfo2>().ok()?.FrameId(&mut source_frame).ok()?;
        if main_frame != source_frame { return None; }
        let mut address = PWSTR::null();
        frame.Source(&mut address).ok()?;
        Some(take_pwstr(address))
    }
}

pub(super) fn install(page: &Page, window: &WebviewWindow) -> windows::core::Result<()> {
    let Some(session) = page.agent_session.clone() else { return Ok(()); };
    let signals = page.signals.clone();
    let tab = page.id;
    let host = window.state::<Browser>().host.clone();
    let core = unsafe { page.view.controller().CoreWebView2()? };
    unsafe {
        core.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
            let Some(args) = args else { return Ok(()); };
            args.SetHandled(true)?;
            let mut gesture = BOOL::default();
            args.IsUserInitiated(&mut gesture)?;
            if !gesture.as_bool() { return Ok(()); }
            let Some(sender) = sender else { return Ok(()); };
            let Some(frame_address) = main_source(&sender, &args) else { return Ok(()); };
            let mut address = PWSTR::null();
            args.Uri(&mut address)?;
            let address = take_pwstr(address);
            if address.len() > 2_048 { return Ok(()); }
            let Ok(destination) = external_link(&address, &host) else { return Ok(()); };
            let input = signals.popup.borrow().input.clone();
            let pending = if let Some(permit) = input {
                if permit.guard.check().is_err() || frame_address != permit.source.url { return Ok(()); }
                let same_origin = destination.origin().ascii_serialization() == permit.source.origin;
                Pending { owner: Owner::Agent(permit), destination: same_origin.then_some(destination) }
            } else {
                // A revoked Agent callback cannot become a user's popup during takeover.
                if !signals.paused.get() || inflight::blocks_native_menu(&signals, true) { return Ok(()); }
                let mut address = PWSTR::null();
                sender.Source(&mut address)?;
                if take_pwstr(address) != frame_address { return Ok(()); }
                let Ok(url) = Url::parse(&frame_address) else { return Ok(()); };
                Pending { owner: Owner::Manual(Source { tab, session: session.clone(),
                    document: signals.document.get(), revision: signals.control_revision.get(),
                    origin: url.origin().ascii_serialization(), url: frame_address }), destination: Some(destination) }
            };
            let mut state = signals.popup.borrow_mut();
            if state.pending.is_none() { state.pending = Some(pending); }
            Ok(())
        })), &mut 0)
    }
}

fn remove(tabs: &mut Tabs, child: u32) {
    if let Some(index) = tabs.pages.iter().position(|page| page.id == child) { tabs.pages.remove(index); }
}

fn open(
    tabs: &mut Tabs, window: &WebviewWindow, browser: &Browser, ticket: &Source,
    destination: Url, manual: bool, guard: Option<&inflight::Guard>,
) -> Result<Option<u32>, String> {
    let current = |tabs: &Tabs| {
        tabs.session.as_deref() == Some(ticket.session.as_str())
            && tabs.pages.iter().find(|page| page.id == ticket.tab).is_some_and(|page| {
                unchanged(page, ticket) && page.signals.paused.get() == manual
                    && (!manual || tabs.active == Some(ticket.tab)
                        && !inflight::blocks_native_menu(&page.signals, true))
            })
    };
    if let Some(guard) = guard { guard.check()?; }
    if !current(tabs) || !browser.destination_allowed(&destination) { return Ok(None); }
    if manual && tabs.bounds.rect(window).map_err(|error| error.to_string())?.is_none() { return Ok(None); }
    let bounds = tabs.pages.iter().find(|page| page.id == ticket.tab).unwrap().view.bounds().map_err(|error| error.to_string())?;
    // Blank creation cannot navigate or replace the selected tab while native callbacks pump.
    let child = tabs.add_page(window, browser, None, Some(&ticket.session), false, manual)?;
    let result = (|| {
        if let Some(guard) = guard { guard.check()?; }
        if !current(tabs) || !browser.destination_allowed(&destination) { return Ok(false); }
        let page = tabs.pages.iter().find(|page| page.id == child).ok_or("Popup tab closed during creation")?;
        page.view.set_bounds(bounds).map_err(|error| error.to_string())?;
        if !current(tabs) { return Ok(false); }
        if let Some(guard) = guard { guard.check()?; }
        *page.signals.agent_origin.borrow_mut() = Some(destination.origin().ascii_serialization());
        page.view.load_url(destination.as_str()).map_err(|error| error.to_string())?;
        if let Some(guard) = guard { guard.check()?; }
        if !current(tabs) { return Ok(false); }
        Ok(true)
    })();
    match result {
        Ok(true) => {
            if manual { tabs.active = Some(child); }
            Ok(Some(child))
        }
        Ok(false) => { remove(tabs, child); Ok(None) }
        Err(error) => { remove(tabs, child); Err(error) }
    }
}

pub(super) fn drain_agent(
    tabs: &mut Tabs, window: &WebviewWindow, browser: &Browser, session: &str, tab: u32, mut result: Value,
) -> Result<Value, String> {
    let pending = tabs.pages.iter().find(|page| page.id == tab)
        .and_then(|page| page.signals.popup.borrow_mut().pending.take());
    let Some(Pending { owner: Owner::Agent(permit), destination }) = pending else { return Ok(result); };
    if permit.guard.check().is_err() { return Ok(result); }
    if permit.source.session != session || result["success"] != true { return Ok(result); }
    let message = if let Some(destination) = destination {
        match open(tabs, window, browser, &permit.source, destination, false, Some(&permit.guard))? {
            Some(id) => format!("Opened background popup tab {id}. The assigned tab is unchanged."),
            None => "Popup stayed blocked because its source or site permission changed.".into(),
        }
    } else { "Popup stayed blocked. Open its destination explicitly with browser_open_tab.".into() };
    result["message"] = Value::String(format!("{} {message}", result["message"].as_str().unwrap_or("Page action completed.")));
    Ok(result)
}

pub(super) fn drain_manual(tabs: &mut Tabs, window: &WebviewWindow, browser: &Browser) -> Result<(), String> {
    let pending = tabs.pages.iter().find_map(|page| {
        let mut state = page.signals.popup.borrow_mut();
        match state.pending.as_ref().map(|pending| &pending.owner) {
            Some(Owner::Manual(_)) => state.pending.take(),
            Some(Owner::Agent(permit)) if permit.guard.check().is_err() => { state.pending = None; None },
            _ => None,
        }
    });
    if let Some(Pending { owner: Owner::Manual(ticket), destination: Some(destination) }) = pending {
        open(tabs, window, browser, &ticket, destination, true, None)?;
        tabs.sync_visibility(window).map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub(super) fn smoke(tabs: &mut Tabs, window: &WebviewWindow, browser: &Browser, tab: u32) -> Result<Value, String> {
    if std::env::var("HYDRA_DESKTOP_BROWSER_POPUP_FIXTURE").as_deref() != Ok("1") {
        return Err("Popup input is available only in its hidden Browser fixture".into());
    }
    let fixture = browser.fixture.as_ref().ok_or("Popup input requires its isolated loopback fixture")?;
    let page = &tabs.pages[tabs.index(tab)?];
    let url = Url::parse(&page.view.url().map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
    if tabs.active != Some(tab) || page.agent_session.is_none() || !page.signals.paused.get()
        || url.origin() != fixture.origin() || url.path() != "/agent" {
        return Err("Select the taken-over popup fixture page".into());
    }
    let before = tabs.pages.iter().map(|page| page.id).collect::<Vec<_>>();
    super::agent::popup_smoke_input(page, window)?;
    drain_manual(tabs, window, browser)?;
    let child = tabs.pages.iter().find(|page| !before.contains(&page.id)).ok_or("The paused user popup did not open")?;
    Ok(json!({"child":child.id}))
}
