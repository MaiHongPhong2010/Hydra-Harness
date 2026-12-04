//! One-use Windows website consent, independent of Agent Browsing approval.
use super::{sites, Browser, Signals};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};
use tauri::{Url, WebviewWindow};
use webview2_com::{
    take_pwstr, FrameChildFrameCreatedEventHandler, FrameCreatedEventHandler,
    FramePermissionRequestedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Deferral, ICoreWebView2Frame, ICoreWebView2Frame3, ICoreWebView2Frame7,
        ICoreWebView2PermissionRequestedEventArgs, ICoreWebView2PermissionRequestedEventArgs3,
        ICoreWebView2_4, COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
        COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS, COREWEBVIEW2_PERMISSION_STATE_ALLOW,
        COREWEBVIEW2_PERMISSION_STATE_DENY,
    },
    PermissionRequestedEventHandler,
};
use windows::core::{Interface, BOOL, PWSTR};
use wry::{WebView, WebViewExtWindows};

type Choice = (String, Box<dyn FnOnce()>);
thread_local! {
    static CHOICES: RefCell<HashMap<String, Choice>> = RefCell::default();
    static BUSY: RefCell<HashSet<String>> = RefCell::default();
}
static REVISION: AtomicU32 = AtomicU32::new(1);

struct Decision {
    args: ICoreWebView2PermissionRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    owner: String,
}

impl Drop for Decision {
    fn drop(&mut self) {
        BUSY.with_borrow_mut(|busy| busy.remove(&self.owner));
        if let Err(error) = unsafe { self.deferral.Complete() } {
            eprintln!("hydra desktop: could not complete Browser website consent: {error}");
        }
    }
}

pub(super) fn cancel(owner: &str) {
    // Drop outside the registry borrow because a decision releases its owner lock.
    let removed = CHOICES.with_borrow_mut(|choices| {
        let ids = choices
            .iter()
            .filter(|(_, (label, _))| label == owner)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| choices.remove(&id))
            .collect::<Vec<_>>()
    });
    drop(removed);
}

pub(super) fn changed() {
    REVISION.fetch_add(1, Ordering::Relaxed);
}

fn defer(owner: &WebviewWindow, action: Box<dyn FnOnce()>) -> Result<(), String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    CHOICES.with_borrow_mut(|choices| choices.insert(id.clone(), (owner.label().into(), action)));
    let queued = id.clone();
    let owner = owner.clone();
    // A separate post prevents run_on_main_thread from opening modal UI inside a WebView2 callback.
    let dispatch = std::thread::Builder::new()
        .name("browser-website-consent".into())
        .spawn(move || {
            if let Err(error) = owner.run_on_main_thread(move || {
                let choice = CHOICES.with_borrow_mut(|choices| choices.remove(&queued));
                if let Some((_, action)) = choice {
                    action();
                }
            }) {
                eprintln!("hydra desktop: could not dispatch Browser website consent: {error}");
            }
        });
    if let Err(error) = dispatch {
        let removed = CHOICES.with_borrow_mut(|choices| choices.remove(&id));
        drop(removed);
        return Err(error.to_string());
    }
    Ok(())
}

fn kind(value: COREWEBVIEW2_PERMISSION_KIND) -> Option<sites::Permission> {
    match value {
        COREWEBVIEW2_PERMISSION_KIND_CAMERA => Some(sites::Permission::Camera),
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Some(sites::Permission::Microphone),
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => Some(sites::Permission::Location),
        COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => Some(sites::Permission::Notifications),
        _ => None,
    }
}

fn deny_frame(frame: &ICoreWebView2Frame, signals: Rc<Signals>) -> windows::core::Result<()> {
    unsafe {
        frame
            .cast::<ICoreWebView2Frame3>()?
            .add_PermissionRequested(
                &FramePermissionRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                        args.SetHandled(true)?;
                        args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()?
                            .SetSavesInProfile(false)?;
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        frame.cast::<ICoreWebView2Frame7>()?.add_FrameCreated(
            &FrameChildFrameCreatedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    if let Err(error) = args
                        .Frame()
                        .and_then(|frame| deny_frame(&frame, Rc::clone(&signals)))
                    {
                        signals.permission_frames_ok.set(false);
                        return Err(error);
                    }
                }
                Ok(())
            })),
            &mut 0,
        )
    }
}

fn current(
    owner: &WebviewWindow,
    tab: u32,
    document: u32,
    signals: &Signals,
    revision: u32,
) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    revision == REVISION.load(Ordering::Relaxed)
        && document == signals.document.get()
        && signals.permission_frames_ok.get()
        && owner
            .hwnd()
            .is_ok_and(|window| window.0 == unsafe { GetForegroundWindow() })
        && super::manual_download_owner(owner, tab, document)
}

fn confirm(owner: &WebviewWindow, origin: &str, permission: sites::Permission) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO,
    };
    let Ok(parent) = owner.hwnd() else {
        return false;
    };
    let title = "Allow website permission?"
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    let message = format!(
        "{origin} wants to use your {}.\n\nAllow this request once?",
        permission.label()
    )
    .encode_utf16()
    .chain([0])
    .collect::<Vec<_>>();
    unsafe {
        MessageBoxW(
            parent.0,
            message.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) == IDYES
    }
}

pub(super) fn attach(
    view: &WebView,
    owner: WebviewWindow,
    browser: &Browser,
    tab: u32,
    signals: Rc<Signals>,
    agent: bool,
) -> Result<(), String> {
    let profile = browser.profile.clone();
    let host = browser.host.clone();
    let fixture = browser.fixture.clone();
    let frames = Rc::clone(&signals);
    let webview = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    signals.permission_frames_ok.set(true);
    unsafe {
        webview
            .cast::<ICoreWebView2_4>()
            .map_err(|error| error.to_string())?
            .add_FrameCreated(
                &FrameCreatedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        if let Err(error) = args
                            .Frame()
                            .and_then(|frame| deny_frame(&frame, Rc::clone(&frames)))
                        {
                            frames.permission_frames_ok.set(false);
                            return Err(error);
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )
            .map_err(|error| error.to_string())?;
        webview
            .add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()?
                        .SetSavesInProfile(false)?;
                    let mut requested = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut requested)?;
                    let Some(permission) = kind(requested) else {
                        return Ok(());
                    };
                    let mut gesture = BOOL::default();
                    args.IsUserInitiated(&mut gesture)?;
                    if agent || !gesture.as_bool() {
                        return Ok(());
                    }
                    let Some(sender) = sender else {
                        return Ok(());
                    };
                    let mut source = PWSTR::null();
                    sender.Source(&mut source)?;
                    let Ok(top) = Url::parse(&take_pwstr(source)) else {
                        return Ok(());
                    };
                    args.Uri(&mut source)?;
                    let Ok(request) = Url::parse(&take_pwstr(source)) else {
                        return Ok(());
                    };
                    if request.origin() != top.origin()
                        || !super::allowed(&top, &host, fixture.as_ref())
                        || !sites::can_request(&profile, &top, permission).unwrap_or(false)
                    {
                        return Ok(());
                    }
                    let document = signals.document.get();
                    let revision = REVISION.load(Ordering::Relaxed);
                    if !current(&owner, tab, document, &signals, revision) {
                        return Ok(());
                    }
                    if !BUSY.with_borrow_mut(|busy| busy.insert(owner.label().into())) {
                        return Ok(());
                    }
                    let deferral = match args.GetDeferral() {
                        Ok(value) => value,
                        Err(error) => {
                            BUSY.with_borrow_mut(|busy| busy.remove(owner.label()));
                            return Err(error);
                        }
                    };
                    let decision = Decision {
                        args,
                        deferral,
                        owner: owner.label().into(),
                    };
                    let choice_owner = owner.clone();
                    let signals = Rc::clone(&signals);
                    let profile = profile.clone();
                    let action = Box::new(move || {
                        let owner = choice_owner;
                        if !current(&owner, tab, document, &signals, revision) {
                            return;
                        }
                        let accepted =
                            confirm(&owner, &top.origin().ascii_serialization(), permission);
                        if accepted
                            && current(&owner, tab, document, &signals, revision)
                            && sites::can_request(&profile, &top, permission).unwrap_or(false)
                        {
                            if unsafe {
                                decision.args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW)
                            }
                            .is_ok()
                            {
                                signals.permission_used.set(true);
                            }
                        }
                        drop(decision);
                    });
                    if let Err(error) = defer(&owner, action) {
                        eprintln!("hydra desktop: Browser website consent was cancelled: {error}");
                    }
                    Ok(())
                })),
                &mut 0,
            )
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub(super) fn fixture_click(
    page: &super::Page,
    owner: &WebviewWindow,
    allow: Option<bool>,
    frame: bool,
    synthetic: bool,
) -> Result<(), String> {
    use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
    use windows::core::HSTRING;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetLastActivePopup, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        PostMessageW, SetForegroundWindow, GW_OWNER, IDNO, IDYES, WM_COMMAND,
    };
    let parent = owner.hwnd().map_err(|error| error.to_string())?.0 as usize;
    unsafe {
        SetForegroundWindow(parent as _);
    }
    if let Some(allow) = allow {
        std::thread::spawn(move || {
            let parent = parent as windows_sys::Win32::Foundation::HWND;
            for _ in 0..200 {
                let dialog = unsafe { GetLastActivePopup(parent) };
                let mut process = 0;
                let mut text = [0u16; 160];
                let length =
                    unsafe { GetWindowTextW(dialog, text.as_mut_ptr(), text.len() as i32) };
                unsafe {
                    GetWindowThreadProcessId(dialog, &mut process);
                }
                if dialog != parent
                    && process == std::process::id()
                    && unsafe { GetWindow(dialog, GW_OWNER) } == parent
                    && unsafe { IsWindowVisible(dialog) } != 0
                    && String::from_utf16_lossy(&text[..length.max(0) as usize])
                        == "Allow website permission?"
                {
                    unsafe {
                        PostMessageW(
                            dialog,
                            WM_COMMAND,
                            if allow { IDYES } else { IDNO } as usize,
                            0,
                        );
                    }
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        });
    }
    if synthetic {
        return page
            .view
            .evaluate_script("document.getElementById('permission').click()")
            .map_err(|error| error.to_string());
    }
    let browser =
        unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    for event in ["mousePressed", "mouseReleased"] {
        let args = serde_json::json!({"type":event,"x":25,"y":if frame { 100 } else { 25 },"button":"left",
            "buttons":if event=="mousePressed"{1}else{0},"clickCount":1});
        unsafe {
            browser.CallDevToolsProtocolMethod(
                &HSTRING::from("Input.dispatchMouseEvent"),
                &HSTRING::from(args.to_string()),
                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|status, _| status)),
            )
        }
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ, COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE,
        COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS,
    };

    #[test]
    fn grants_are_limited_to_the_four_personal_site_settings() {
        for permission in [
            COREWEBVIEW2_PERMISSION_KIND_CAMERA,
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
        ] {
            assert!(kind(permission).is_some());
        }
        for permission in [
            COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ,
            COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE,
            COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS,
            COREWEBVIEW2_PERMISSION_KIND(i32::MAX),
        ] {
            assert!(kind(permission).is_none());
        }
    }
}
