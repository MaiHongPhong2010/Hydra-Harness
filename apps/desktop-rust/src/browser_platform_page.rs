//! Native per-tab page controls and bounded Chromium-rendered favicon images.
use super::{Browser, Page, Signals};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{cell::{Cell, RefCell}, collections::HashSet, hash::BuildHasher, rc::Rc};
use tauri::Url;
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, FaviconChangedEventHandler, FindStartCompletedHandler,
    GetFaviconCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment15, ICoreWebView2_15, ICoreWebView2_28, ICoreWebView2_8,
        COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG,
    },
};
use windows::core::{w, HSTRING, Interface, PCWSTR, BOOL};
use wry::{WebView, WebViewExtWindows};
use tauri::Manager;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Zoom { In, Out, Reset }

pub(super) fn zoom(view: &WebView, action: Zoom) -> windows::core::Result<()> {
    unsafe {
        let controller = view.controller();
        let mut current = 1.0;
        controller.ZoomFactor(&mut current)?;
        let percent = (current * 100.0).round() as i32;
        let next = match action {
            Zoom::In => percent.saturating_add(10).clamp(30, 300),
            Zoom::Out => percent.saturating_sub(10).clamp(30, 300),
            Zoom::Reset => 100,
        };
        controller.SetZoomFactor(f64::from(next) / 100.0)
    }
}

pub(super) fn mute(view: &WebView, muted: bool) -> windows::core::Result<()> {
    unsafe { view.controller().CoreWebView2()?.cast::<ICoreWebView2_8>()?.SetIsMuted(muted) }
}

fn document_address(url: &Url) -> &str {
    url.as_str().split_once('#').map_or(url.as_str(), |(address, _)| address)
}

#[derive(Default)]
pub(super) struct FormRequests {
    addresses: RefCell<HashSet<u64>>,
    has_unrecorded_request: Cell<bool>,
}

impl FormRequests {
    pub(super) fn record(&self, url: &Url) {
        const MAX_ENTRIES: usize = 128;
        let mut addresses = self.addresses.borrow_mut();
        let address = addresses.hasher().hash_one(document_address(url));
        if addresses.len() < MAX_ENTRIES {
            addresses.insert(address);
        } else if !addresses.contains(&address) {
            self.has_unrecorded_request.set(true);
        }
    }

    fn may_repeat_submission(&self, url: &Url) -> bool {
        let addresses = self.addresses.borrow();
        self.has_unrecorded_request.get() || addresses.contains(&addresses.hasher().hash_one(document_address(url)))
    }
}

pub(super) fn reload(window: &tauri::WebviewWindow, browser: &Browser, page: &Page, bypass_cache: bool) -> Result<(), Box<dyn std::error::Error>> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDOK, MB_DEFBUTTON2, MB_ICONQUESTION, MB_OKCANCEL};
    let url = browser.address(&page.view.url()?)?;
    let document = page.signals.document.get();
    let control = page.signals.control_revision.get();
    let hard_reload = if bypass_cache {
        let core = unsafe { page.view.controller().CoreWebView2()? };
        let tree = super::agent::cdp_wait(&core, "Page.getFrameTree", json!({}), None, Some(1024 * 1024))?;
        let frame = &tree["frameTree"]["frame"];
        let current = Url::parse(frame["url"].as_str().ok_or("The Browser document is unavailable")?)?;
        let loader = frame["loaderId"].as_str().filter(|id| !id.is_empty()).ok_or("The Browser document is unavailable")?;
        if document_address(&current) != document_address(&url) { return Err("The Browser document changed".into()); }
        Some((core, HSTRING::from(json!({"ignoreCache":true,"loaderId":loader}).to_string())))
    } else {
        None
    };
    let check = || {
        if page.signals.document.get() != document || page.signals.control_revision.get() != control
            || page.view.url().ok().as_deref() != Some(url.as_str()) || !browser.destination_allowed(&url)
            || window.get_webview_window(window.label()).is_none() {
            return Err("The Browser reload target changed");
        }
        Ok(())
    };
    check()?;
    // WebView2's programmatic Reload and older CDP runtimes skip the browser's form warning.
    if page.signals.form_requests.may_repeat_submission(&url) {
        let answer = unsafe {
            MessageBoxW(window.hwnd()?.0 as _, w!("Reloading may submit this form again. Continue?").as_ptr(),
                w!("Resubmit the form?").as_ptr(), MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2)
        };
        if answer != IDOK { return Ok(()); }
        check()?;
    }
    if let Some((core, params)) = hard_reload {
        let complete = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|status, _| {
            if let Err(error) = status { eprintln!("hydra desktop: Browser cache-bypassing reload failed: {error}"); }
            Ok(())
        }));
        unsafe { core.CallDevToolsProtocolMethod(w!("Page.reload"), &params, &complete)?; }
    } else {
        page.view.reload()?;
    }
    Ok(())
}

pub(super) fn state(view: &WebView, signals: &Signals) -> windows::core::Result<Value> {
    unsafe {
        let controller = view.controller();
        let browser = controller.CoreWebView2()?;
        let audio = browser.cast::<ICoreWebView2_8>()?;
        let mut zoom = 1.0;
        let mut muted = BOOL::default();
        let mut playing = BOOL::default();
        controller.ZoomFactor(&mut zoom)?;
        audio.IsMuted(&mut muted)?;
        audio.IsDocumentPlayingAudio(&mut playing)?;
        let query = signals.find_query.borrow();
        let find = if query.is_empty() { Value::Null } else {
            if let Some(code) = signals.find_failure.get() { windows::core::HRESULT(code).ok()?; }
            let native = browser.cast::<ICoreWebView2_28>()?.Find()?;
            let mut count = 0;
            let mut index = -1;
            if signals.find_ready.get() {
                native.MatchCount(&mut count)?;
                native.ActiveMatchIndex(&mut index)?;
            }
            json!({"query":*query,"count":count.max(0),
                "index":(count > 0 && index >= 0).then_some(index),"limited":false})
        };
        Ok(json!({"zoomPercent":(zoom*100.0).round() as i32,"muted":muted.as_bool(),
            "playingAudio":playing.as_bool(),"find":find}))
    }
}

pub(super) fn find(view: &WebView, signals: Rc<Signals>, query: String) -> Result<(), Box<dyn std::error::Error>> {
    if query.chars().count() > 256 || query.contains('\0') {
        return Err("Find text must contain at most 256 characters and no null characters".into());
    }
    if *signals.find_query.borrow() == query { return Ok(()); }
    unsafe {
        let native = view.controller().CoreWebView2()?.cast::<ICoreWebView2_28>()?.Find()?;
        native.Stop()?;
        signals.find_ready.set(false);
        signals.find_failure.set(None);
        let serial = signals.find_serial.get().wrapping_add(1);
        signals.find_serial.set(serial);
        *signals.find_query.borrow_mut() = query.clone();
        if query.is_empty() { return Ok(()); }
        let options = view.environment().cast::<ICoreWebView2Environment15>()?.CreateFindOptions()?;
        let text: Vec<u16> = query.encode_utf16().chain(Some(0)).collect();
        options.SetFindTerm(PCWSTR(text.as_ptr()))?;
        options.SetIsCaseSensitive(false)?;
        options.SetShouldHighlightAllMatches(true)?;
        options.SetSuppressDefaultFindDialog(true)?;
        native.Start(&options, &FindStartCompletedHandler::create(Box::new(move |result| {
            if signals.find_serial.get() == serial {
                signals.find_ready.set(result.is_ok());
                signals.find_failure.set(result.err().map(|error| error.code().0));
            }
            Ok(())
        })))?;
    }
    Ok(())
}

pub(super) fn step(view: &WebView, backwards: bool) -> windows::core::Result<()> {
    unsafe {
        let find = view.controller().CoreWebView2()?.cast::<ICoreWebView2_28>()?.Find()?;
        if backwards { find.FindPrevious() } else { find.FindNext() }
    }
}

pub(super) fn shortcuts(view: &WebView, window: tauri::WebviewWindow, tab: u32) -> windows::core::Result<()> {
    use webview2_com::{AcceleratorKeyPressedEventHandler, Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
        COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    }};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN,
    };
    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    unsafe {
        view.controller().add_AcceleratorKeyPressed(&AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()); };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            let mut key = 0;
            let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            args.PhysicalKeyStatus(&mut status)?;
            let down = |key| GetKeyState(i32::from(key)) < 0;
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN { return Ok(()); }
            let Some(action)=super::shortcut::action(key,down(VK_CONTROL),down(VK_SHIFT),down(VK_MENU),down(VK_LWIN)||down(VK_RWIN)) else {return Ok(());};
            args.SetHandled(true)?;
            if status.WasKeyDown.as_bool() && !action.repeatable() {return Ok(());}
            let Some(target)=super::shortcut_target(&label,tab) else {return Ok(());};
            let app = app.clone();
            let label = label.clone();
            // WebView2 prohibits reentrant COM calls from synchronous accelerator callbacks.
            tauri::async_runtime::spawn(async move {
                let owner = app.clone();
                let _ = app.run_on_main_thread(move || {
                    let Some(window) = owner.get_webview_window(&label) else { return; };
                    let result = super::apply_shortcut(&window,target,action);
                    if let Err(error) = result { eprintln!("hydra desktop: Browser shortcut rejected: {error}"); }
                });
            });
            Ok(())
        })), &mut 0)
    }
}

pub(super) fn attach(view: &WebView, signals: Rc<Signals>) -> windows::core::Result<()> {
    unsafe {
        let browser = view.controller().CoreWebView2()?.cast::<ICoreWebView2_15>()?;
        browser.add_FaviconChanged(&FaviconChangedEventHandler::create(Box::new(move |source, _| {
            let Some(source) = source else { return Ok(()); };
            let document = signals.document.get();
            let serial = signals.favicon_serial.get().wrapping_add(1);
            signals.favicon_serial.set(serial);
            let signals = Rc::clone(&signals);
            source.cast::<ICoreWebView2_15>()?.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG,
                &GetFaviconCompletedHandler::create(Box::new(move |result, stream| {
                    if result.is_err() || document != signals.document.get() || serial != signals.favicon_serial.get() { return Ok(()); }
                    let mut image = None;
                    if let Some(stream) = stream {
                        let mut bytes = vec![0u8; 65_537];
                        let mut size = 0;
                        stream.Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut size)).ok()?;
                        bytes.truncate(size as usize);
                        if bytes.len() <= 65_536 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                            image = Some(format!("data:image/png;base64,{}", STANDARD.encode(bytes)));
                        }
                    }
                    *signals.favicon.borrow_mut() = image;
                    Ok(())
                })))
        })), &mut 0)
    }
}
