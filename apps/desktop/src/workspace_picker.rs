//! Run a workspace chooser as a native dialog owned by the requesting window.

use tauri::{async_runtime::Mutex, Manager};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

static PICKER: Mutex<()> = Mutex::const_new(());
const ACTIVE_WINDOW_REQUIRED: &str = "Workspace directory selection requires the active desktop window";

#[tauri::command]
pub async fn pick_workspace_directory(
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    let root = crate::session_windows::host_url(window.app_handle());
    if !crate::session_windows::trusted(&window, root) {
        return Err(ACTIVE_WINDOW_REQUIRED.into());
    }
    let picker = PICKER
        .try_lock()
        .map_err(|_| "A workspace directory chooser is already open")?;
    let (send, mut receive) = tauri::async_runtime::channel(1);
    let owner = window.clone();
    window
        .run_on_main_thread(move || {
            if !crate::session_windows::trusted(
                &owner,
                crate::session_windows::host_url(owner.app_handle()),
            ) {
                let _ = send.try_send(Ok(None));
                return;
            }
            #[cfg(windows)]
            let active = owner.hwnd().is_ok_and(|hwnd| {
                // WebView2 can hold keyboard focus while its owner stays in the foreground.
                hwnd.0 == unsafe { GetForegroundWindow() }
            });
            #[cfg(target_os = "macos")]
            let active = owner.is_focused().unwrap_or(false);
            if !active {
                let _ = send.try_send(Err(ACTIVE_WINDOW_REQUIRED));
                return;
            }
            // AppKit resolves the parent window when the dialog future is created.
            let dialog = rfd::AsyncFileDialog::new()
                .set_parent(&owner)
                .set_title("Select Workspace Directory")
                .set_can_create_directories(true)
                .pick_folder();
            tauri::async_runtime::spawn(async move {
                let result = dialog.await;
                drop(picker);
                let _ = send.try_send(Ok(result));
            });
        })
        .map_err(|_| "Could not open the workspace directory chooser")?;
    let result = receive
        .recv()
        .await
        .ok_or("Workspace directory selection was interrupted")??;
    if !crate::session_windows::trusted(&window, root) {
        return Ok(None);
    }
    result
        .map(|folder| {
            let path = folder.path();
            path.to_str()
                .filter(|_| path.is_absolute())
                .map(str::to_owned)
                .ok_or_else(|| "The selected workspace directory could not be read".to_owned())
        })
        .transpose()
}
