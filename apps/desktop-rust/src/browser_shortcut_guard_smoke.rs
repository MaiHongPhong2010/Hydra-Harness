//! Hidden fixture for the real queued-shortcut guards; this does not synthesize accelerator input.
use super::{shortcut, shortcut_target, apply_shortcut, with_tabs, Browser};
use serde_json::{json, Value};
use std::cell::RefCell;
use tauri::{Manager, WebviewWindow};

thread_local! {
    static CAPTURED: RefCell<Option<(String, shortcut::Target)>> = const { RefCell::new(None) };
}

pub(super) async fn run(window: WebviewWindow, capture: bool, inspector: bool) -> Result<Value, String> {
    let phase = if inspector { "personal-inspector" } else { "shortcut-guards" };
    if window.state::<Browser>().fixture.is_none() || (inspector && capture)
        || std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() != Ok(phase) {
        return Err("The hidden shortcut guard fixture is unavailable".into());
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    let owner = window.clone();
    window.run_on_main_thread(move || {
        let foreground = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let result = if inspector { inspect(&owner) } else { check(&owner, capture) };
        let unchanged = foreground == unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let result = result.and_then(|value| {
            if inspector {
                inspector_desktop()?;
            } else {
                hidden(&owner)?;
                if !unchanged { return Err("Foreground window changed during the shortcut guard fixture".into()); }
            }
            Ok(value)
        });
        let _ = send.send(result);
    }).map_err(|error|error.to_string())?;
    receive.await.map_err(|_| "The shortcut guard fixture window closed".to_owned())?
}

fn hidden(window: &WebviewWindow) -> Result<(), String> {
    crate::session_windows::verify_hidden_browser_windows(window.app_handle())?;
    if window.is_visible().map_err(|error|error.to_string())? || window.is_focused().map_err(|error|error.to_string())? {
        return Err("The shortcut guard fixture requires a hidden, unfocused window".into());
    }
    if !crate::session_windows::trusted(window, &window.state::<Browser>().host) {
        return Err("The shortcut guard fixture window is unavailable".into());
    }
    Ok(())
}

pub(super) fn inspector_desktop() -> Result<(), String> {
    use windows_sys::Win32::System::{
        StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_IO, UOI_NAME},
        Threading::GetCurrentThreadId,
    };
    let error = || "The Inspector fixture requires its private non-input Windows desktop".to_owned();
    let expected = std::env::var("HYDRA_TEST_PERSONAL_INSPECTOR_DESKTOP").map_err(|_| error())?;
    if !expected.starts_with("HydraInspector-") {
        return Err(error());
    }
    let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    let mut name = [0u16; 128];
    let mut receiving_input = 1i32;
    let mut needed = 0;
    let valid = !desktop.is_null() && unsafe {
        GetUserObjectInformationW(desktop, UOI_NAME, name.as_mut_ptr().cast(),
            std::mem::size_of_val(&name) as u32, &mut needed) != 0
            && GetUserObjectInformationW(desktop, UOI_IO, (&mut receiving_input as *mut i32).cast(),
                std::mem::size_of_val(&receiving_input) as u32, &mut needed) != 0
    };
    let length = name.iter().position(|unit| *unit == 0).ok_or_else(error)?;
    if !valid || receiving_input != 0 || name[..length].iter().copied().ne(expected.encode_utf16()) {
        return Err(error());
    }
    Ok(())
}

fn inspect(window: &WebviewWindow) -> Result<Value, String> {
    inspector_desktop()?;
    let (tab, agent, paused) = with_tabs(window, |tabs, browser| {
        let tab = tabs.active.ok_or("Select the fixture Browser tab")?;
        let page = &tabs.pages[tabs.index(tab)?];
        let url = tauri::Url::parse(&page.view.url().map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        if browser.fixture.as_ref().map(|fixture| fixture.origin()) != Some(url.origin()) {
            return Err("The Inspector shortcut requires its fixture origin".into());
        }
        Ok((tab, page.agent_session.is_some(), page.signals.paused.get()))
    })?;
    let target = shortcut_target(window.label(), tab).ok_or("The Inspector shortcut source is unavailable")?;
    let action = shortcut::action(0x7b, false, false, false, false)
        .ok_or("F12 did not resolve to a Browser shortcut")?;
    let opened = match apply_shortcut(window, target, action) {
        Ok(()) if !agent => true,
        Err(reason) if agent && reason == "The Browser shortcut tab, document or conversation changed" => false,
        Err(reason) => return Err(reason),
        Ok(()) => return Err("An Agent tab accepted the Inspector shortcut".into()),
    };
    Ok(json!({"tab":tab,"agent":agent,"paused":paused,"opened":opened,"rejected":!opened,"physicalInput":false}))
}

fn check(window: &WebviewWindow, capture: bool) -> Result<Value, String> {
    hidden(window)?;
    if capture {
        let tab = with_tabs(window, |tabs, browser| {
            let tab = tabs.active.ok_or("Select the fixture Browser tab")?;
            tabs.require_manual(tab)?;
            let url = tauri::Url::parse(&tabs.view(tab)?.url().map_err(|error|error.to_string())?).map_err(|error|error.to_string())?;
            if browser.fixture.as_ref().map(|fixture|fixture.origin()) != Some(url.origin()) {
                return Err("The shortcut guard capture requires its fixture origin".into());
            }
            Ok(tab)
        })?;
        let target = shortcut_target(window.label(), tab).ok_or("The Browser shortcut source is unavailable")?;
        let result = json!({"window":window.label(),"tab":target.tab,"document":target.document,"session":target.session.as_deref(),
            "unownedWindowRejected":shortcut_target("unowned-shortcut-fixture-window",tab).is_none(),"physicalInput":false});
        CAPTURED.with_borrow_mut(|pending|*pending=Some((window.label().to_owned(),target)));
        return Ok(result);
    }
    let (label, target) = CAPTURED.with_borrow_mut(Option::take).ok_or("Capture a shortcut source before replay")?;
    if label != window.label() { return Err("The queued shortcut belongs to another window".into()); }
    match apply_shortcut(window, target, shortcut::Action::Close) {
        Err(reason) => Ok(json!({"window":window.label(),"rejected":true,"reason":reason,"physicalInput":false})),
        Ok(()) => Err("The queued shortcut unexpectedly changed the Browser after its source changed".into()),
    }
}
