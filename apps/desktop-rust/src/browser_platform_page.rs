//! Native per-tab page controls and bounded Chromium-rendered favicon images.
use super::Signals;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::rc::Rc;
use webview2_com::{
    FaviconChangedEventHandler, FindStartCompletedHandler, GetFaviconCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment15, ICoreWebView2_15, ICoreWebView2_28, ICoreWebView2_8,
        COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG,
    },
};
use windows::core::{Interface, PCWSTR, BOOL};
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
        COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
    }};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_OEM_PLUS, VK_OEM_MINUS,
    };
    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    unsafe {
        view.controller().add_AcceleratorKeyPressed(&AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()); };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            let mut key = 0;
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            let down = |key| GetKeyState(i32::from(key)) < 0;
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN || !down(VK_CONTROL)
                || down(VK_MENU) || down(VK_LWIN) || down(VK_RWIN) { return Ok(()); }
            let action = match key as u16 {
                key if key == u16::from(b'F') && !down(VK_SHIFT) => "find",
                VK_OEM_PLUS => "in",
                VK_OEM_MINUS if !down(VK_SHIFT) => "out",
                key if key == u16::from(b'0') && !down(VK_SHIFT) => "reset",
                _ => return Ok(()),
            };
            args.SetHandled(true)?;
            let app = app.clone();
            let label = label.clone();
            // WebView2 prohibits reentrant COM calls from synchronous accelerator callbacks.
            tauri::async_runtime::spawn(async move {
                let owner = app.clone();
                let _ = app.run_on_main_thread(move || {
                    let Some(window) = owner.get_webview_window(&label) else { return; };
                    let result = super::with_tabs(&window, |tabs, _| {
                        if tabs.active != Some(tab) || tabs.bounds.rect(&window).map_err(|error| error.to_string())?.is_none() {
                            return Err("The Browser shortcut tab is no longer visible".into());
                        }
                        tabs.require_manual(tab)?;
                        if action == "find" {
                            window.eval("window.dispatchEvent(new Event('hydra:find-page'))").map_err(|error| error.to_string())?;
                            window.with_webview(|shell| { let _ = shell.controller().MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC); })
                                .map_err(|error| error.to_string())?;
                        } else {
                            let action = match action { "in" => Zoom::In, "out" => Zoom::Out, _ => Zoom::Reset };
                            zoom(tabs.view(tab)?, action).map_err(|error| error.to_string())?;
                        }
                        Ok(())
                    });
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
