//! Hidden fixture for the real queued-shortcut guards; this does not synthesize accelerator input.
use super::{shortcut, shortcut_target, apply_shortcut, with_tabs, Browser};
use serde_json::{json, Value};
use std::cell::RefCell;
use tauri::{Manager, WebviewWindow};

thread_local! {
    static CAPTURED: RefCell<Option<(String, shortcut::Target)>> = const { RefCell::new(None) };
}

pub(super) async fn run(window: WebviewWindow, capture: bool) -> Result<Value, String> {
    if window.state::<Browser>().fixture.is_none()
        || std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() != Ok("shortcut-guards") {
        return Err("The hidden shortcut guard fixture is unavailable".into());
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    let owner = window.clone();
    window.run_on_main_thread(move || {
        let foreground = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let result = check(&owner, capture);
        let unchanged = foreground == unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let result = result.and_then(|value| {
            hidden(&owner)?;
            if !unchanged { return Err("Foreground window changed during the shortcut guard fixture".into()); }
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
