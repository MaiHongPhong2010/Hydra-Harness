//! Application of native preferences stored by the shared Hydra Host.
use crate::popout_hotkey;
#[cfg(target_os = "linux")]
use gtk::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, path::PathBuf, sync::Mutex};
#[cfg(target_os = "linux")]
use std::{env, path::Path};
use tauri::{AppHandle, Manager, State, WebviewWindow, Wry};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum CloseConfirmation {
    #[default]
    Never,
    Shortcut,
    Always,
}

impl CloseConfirmation {
    fn required(self, shortcut: bool) -> bool {
        matches!(self, Self::Always) || shortcut && matches!(self, Self::Shortcut)
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Appearance {
    Light,
    Dark,
    System,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Preferences {
    close_confirmation: CloseConfirmation,
    terminal_shell: String,
    popout_hotkey: String,
    popout_standalone: bool,
    #[serde(skip_serializing)]
    popout_trigger: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Request {
    Status,
    Configure { value: Patch },
    Appearance { preference: Option<Appearance> },
    Context { workspace_id: Option<String> },
    #[cfg(any(windows, target_os = "macos"))]
    CloseShortcut { quit: bool },
    #[cfg(target_os = "macos")]
    ZoomShortcut { action: ZoomShortcut },
    #[cfg(any(windows, target_os = "macos"))]
    OpenStartup,
    #[cfg(any(windows, target_os = "macos"))]
    OpenNotificationSettings,
}

#[cfg(target_os = "macos")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ZoomShortcut { In, Out, Reset }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Patch {
    close_confirmation: Option<CloseConfirmation>,
    terminal_shell: Option<String>,
    popout_hotkey: Option<String>,
    popout_standalone: Option<bool>,
}

pub struct NativePreferences {
    values: Mutex<Preferences>,
    configuration: tauri::async_runtime::Mutex<()>,
    prompts: Mutex<HashSet<String>>,
    #[cfg(windows)]
    window_theme: Mutex<Option<tauri::Theme>>,
}

pub fn initialize(app: &impl Manager<Wry>, origin: &str) -> Result<(), Box<dyn std::error::Error>> {
    app.add_capability(json!({
        "identifier": "hydra-native-preferences",
        "local": false,
        "remote": { "urls": [format!("{origin}/*")] },
        "webviews": ["main", "session-popout-*"],
        "permissions": ["allow-native-preferences"],
    }).to_string())?;
    app.manage(NativePreferences {
        values: Mutex::default(),
        configuration: Default::default(),
        prompts: Mutex::default(),
        #[cfg(windows)]
        window_theme: Mutex::default(),
    });
    Ok(())
}

pub fn bridge(_app: &AppHandle<Wry>, origin: &str, apply_saved_preferences: bool) -> String {
    let linux = cfg!(target_os = "linux");
    let mac = cfg!(target_os = "macos");
    #[cfg(any(windows, target_os = "macos"))]
    let native_notifications = crate::notifications::available(_app);
    #[cfg(not(any(windows, target_os = "macos")))]
    let native_notifications = false;
    #[cfg(windows)]
    let windows_wsl = _app.try_state::<crate::wsl_host::Environment>().is_some();
    #[cfg(not(windows))]
    let windows_wsl = false;
    format!(
        "if (window.top === window && location.origin === {origin:?}) {{ const applySavedPreferences = {apply_saved_preferences}, linux = {linux}, mac = {mac}, nativeNotifications = {native_notifications}, windowsWsl = {windows_wsl}; {} }}",
        include_str!("native_preferences_bridge.js"),
    )
}

async fn native_appearance(window: &WebviewWindow, preference: Option<Appearance>) -> Result<bool, String> {
    let (reply, result) = tokio::sync::oneshot::channel();
    let caller = window.clone();
    window.run_on_main_thread(move || {
        let app = caller.app_handle();
        let outcome = if crate::session_windows::trusted(&caller, crate::session_windows::host_url(app)) {
            let preference = preference.filter(|_| caller.label() == "main" || app.get_webview_window("main").is_none());
            apply_appearance(&caller, preference)
        } else {
            Err("appearance is unavailable to this window".into())
        };
        let _ = reply.send(outcome);
    }).map_err(|error| error.to_string())?;
    result.await.map_err(|_| "Native appearance query was interrupted".to_owned())?
}

#[cfg(target_os = "linux")]
fn apply_appearance(window: &WebviewWindow, preference: Option<Appearance>) -> Result<bool, String> {
    // WebKit forwards changes to GtkSettings to every website as prefers-color-scheme.
    // Install the native palette on the GTK screen without changing the system preference.
    thread_local! {
        static PALETTE: std::cell::RefCell<Option<gtk::CssProvider>> = const { std::cell::RefCell::new(None) };
    }
    let native = window.gtk_window().map_err(|error| error.to_string())?;
    let screen = gtk::prelude::WidgetExt::screen(&native).ok_or("GTK screen is unavailable")?;
    PALETTE.with(|palette| {
        if let Some(preference) = preference {
            let next = match preference {
                Appearance::System => None,
                Appearance::Light | Appearance::Dark => {
                    let variant = matches!(preference, Appearance::Dark).then_some("dark");
                    Some(gtk::CssProvider::named("Adwaita", variant).ok_or("GTK palette is unavailable")?)
                }
            };
            if let Some(previous) = palette.replace(next) {
                gtk::StyleContext::remove_provider_for_screen(&screen, &previous);
            }
            if let Some(provider) = palette.borrow().as_ref() {
                gtk::StyleContext::add_provider_for_screen(&screen, provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            }
        }
        if palette.borrow().is_none() {
            return Ok(gtk::Settings::default().ok_or("GTK appearance is unavailable")?
                .is_gtk_application_prefer_dark_theme());
        }
        let context = native.style_context();
        let brightness = |name| context.lookup_color(name)
            .map(|color| color.red() + color.green() + color.blue())
            .ok_or("GTK theme color is unavailable");
        Ok(brightness("theme_bg_color")? < brightness("theme_fg_color")?)
    })
}

#[cfg(any(windows, target_os = "macos"))]
fn apply_appearance(window: &WebviewWindow, preference: Option<Appearance>) -> Result<bool, String> {
    if let Some(preference) = preference {
        let theme = match preference {
            Appearance::Light => Some(tauri::Theme::Light),
            Appearance::Dark => Some(tauri::Theme::Dark),
            Appearance::System => None,
        };
        let app = window.app_handle();
        #[cfg(target_os = "macos")]
        app.set_theme(theme);
        #[cfg(windows)]
        {
            *app.state::<NativePreferences>().window_theme.lock()
                .map_err(|_| "Windows appearance is unavailable")? = theme;
            // Each new popup also needs the override for its native menu at creation.
            let mut first_error = None;
            for window in app.webview_windows().into_values() {
                if let Err(error) = window.set_theme(theme) {
                    first_error.get_or_insert(error);
                }
            }
            if let Some(error) = first_error {
                return Err(error.to_string());
            }
        }
    }
    window.theme().map(|theme| theme == tauri::Theme::Dark).map_err(|error| error.to_string())
}

#[cfg(windows)]
pub(crate) fn window_theme(app: &AppHandle<Wry>) -> Option<tauri::Theme> {
    app.state::<NativePreferences>().window_theme.lock().ok().and_then(|theme| *theme)
}

#[tauri::command]
pub async fn native_preferences(window: WebviewWindow, state: State<'_, NativePreferences>, request: Request) -> Result<Value, String> {
    if !crate::session_windows::trusted(&window, crate::session_windows::host_url(window.app_handle())) {
        return Err("native preferences are unavailable to this window".into());
    }
    #[cfg(windows)]
    let windows_wsl = window.try_state::<crate::wsl_host::Environment>().is_some();
    #[cfg(not(windows))]
    let windows_wsl = false;
    match request {
        Request::Appearance { preference } => Ok(json!(native_appearance(&window, preference).await?)),
        Request::Status => {
            let startup = crate::startup::status();
            let shells = if windows_wsl { Vec::new() } else { crate::terminal::available_shells() };
            let shells = shells.into_iter().filter_map(|path| {
                let value = path.to_str()?;
                let label = path.file_name()?.to_str()?;
                Some(json!({ "label": label, "value": value }))
            }).collect::<Vec<_>>();
            let values = state.values.lock().map_err(|_| "native preferences are unavailable")?;
            let notifications = crate::notifications::available(window.app_handle());
            Ok(json!({
                "shells": shells,
                "startup": startup,
                "notifications": notifications,
                "popoutTrigger": values.popout_trigger,
                "preferences": *values,
            }))
        }
        #[cfg(any(windows, target_os = "macos"))]
        Request::OpenNotificationSettings => {
            crate::notifications::open_settings(&window).await?;
            Ok(Value::Null)
        }
        Request::Context { workspace_id } => {
            popout_hotkey::set_project(&window, workspace_id)?;
            Ok(Value::Null)
        }
        Request::Configure { value } => {
            let _configuration = state.configuration.lock().await;
            let mut next = state.values.lock().map_err(|_| "native preferences are unavailable")?.clone();
            if let Some(shell) = value.terminal_shell {
                if windows_wsl {
                    return Err("WSL Terminal uses the distro user's shell".into());
                }
                if !shell.is_empty() && !crate::terminal::available_shells()
                    .iter().any(|path| path.to_str() == Some(shell.as_str()))
                {
                    return Err("Selected shell is unavailable".into());
                }
                next.terminal_shell = shell;
            }
            if let Some(policy) = value.close_confirmation {
                next.close_confirmation = policy;
            }
            if let Some(standalone) = value.popout_standalone {
                next.popout_standalone = standalone;
            }
            if let Some(shortcut) = value.popout_hotkey {
                next.popout_trigger = popout_hotkey::replace(window.app_handle(), &shortcut).await?;
                next.popout_hotkey = shortcut;
            }
            let response = json!(next);
            *state.values.lock().map_err(|_| "native preferences are unavailable")? = next;
            Ok(response)
        }
        #[cfg(any(windows, target_os = "macos"))]
        Request::OpenStartup => {
            tauri::async_runtime::spawn_blocking(crate::startup::open_settings)
                .await.map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        #[cfg(target_os = "macos")]
        Request::ZoomShortcut { action } => {
            let owner = window.clone();
            window.run_on_main_thread(move || {
                if crate::session_windows::trusted(&owner, crate::session_windows::host_url(owner.app_handle()))
                    && owner.is_focused().unwrap_or(false)
                {
                    let action = match action {
                        ZoomShortcut::In => "zoom-in",
                        ZoomShortcut::Out => "zoom-out",
                        ZoomShortcut::Reset => "zoom-reset",
                    };
                    crate::chrome::apply_zoom(&owner, action);
                }
            }).map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
        #[cfg(any(windows, target_os = "macos"))]
        Request::CloseShortcut { quit } => {
            let owner = window.clone();
            window.run_on_main_thread(move || {
                if crate::session_windows::trusted(&owner, crate::session_windows::host_url(owner.app_handle()))
                    && owner.is_focused().unwrap_or(false)
                {
                    let action = if quit { "quit" } else { "close-window" };
                    crate::chrome::apply_close_action(&owner, action, true);
                }
            }).map_err(|error| error.to_string())?;
            Ok(Value::Null)
        }
    }
}

pub fn standalone_chat(app: &AppHandle<Wry>) -> bool {
    app.state::<NativePreferences>().values.lock().is_ok_and(|values| values.popout_standalone)
}

pub fn terminal_shell(window: &WebviewWindow) -> Result<Option<PathBuf>, String> {
    let state = window.state::<NativePreferences>();
    let values = state.values.lock().map_err(|_| "native preferences are unavailable")?;
    Ok((!values.terminal_shell.is_empty()).then(|| PathBuf::from(&values.terminal_shell)))
}

/// Returns whether the native close must wait for the dialog.
pub fn confirm_close(window: &WebviewWindow, shortcut: bool) -> bool {
    let state = window.state::<NativePreferences>();
    let Ok(values) = state.values.lock() else { return true };
    if !values.close_confirmation.required(shortcut) {
        return false;
    }
    drop(values);
    let Ok(mut prompts) = state.prompts.lock() else { return true };
    if !prompts.insert(window.label().to_owned()) {
        return true;
    }
    drop(prompts);
    if let Err(error) = show_close(window) {
        clear_prompt(window, window.label());
        eprintln!("hydra desktop: close confirmation unavailable: {error}");
    }
    true
}

const CLOSE_TITLE: &str = "Close Hydra window?";
const CLOSE_QUESTION: &str = "Close this window?";
const CLOSE_DETAIL: &str = "Check any unsaved editor drafts before closing.";

#[cfg(target_os = "linux")]
fn show_close(window: &WebviewWindow) -> tauri::Result<()> {
    let parent = window.gtk_window()?;
    let dialog = gtk::MessageDialog::builder()
        .transient_for(&parent)
        .modal(true)
        .destroy_with_parent(true)
        .message_type(gtk::MessageType::Question)
        .title(CLOSE_TITLE)
        .text(CLOSE_QUESTION)
        .secondary_text(CLOSE_DETAIL)
        .build();
    let cancel = dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Close", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    cancel.grab_focus();
    let window = window.clone();
    gtk::glib::MainContext::default().spawn_local(async move {
        let response = dialog.run_future().await;
        // Release the modal grab while another window may still be asking to close.
        dialog.hide();
        dialog.close();
        finish_close(&window, response == gtk::ResponseType::Accept);
    });
    Ok(())
}

#[cfg(windows)]
fn show_close(window: &WebviewWindow) -> tauri::Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL,
    };
    let parent = window.hwnd()?.0 as isize;
    let owner = window.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<_>>();
        let title = wide(CLOSE_TITLE);
        let message = wide(&format!("{CLOSE_QUESTION}\n\n{CLOSE_DETAIL}"));
        // The owner stays alive while its modal dialog is pending.
        let response = unsafe {
            MessageBoxW(parent as _, message.as_ptr(), title.as_ptr(),
                MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING)
        };
        finish_close(&owner, response == IDOK);
    });
    Ok(())
}

#[cfg(target_os = "macos")]
fn show_close(window: &WebviewWindow) -> tauri::Result<()> {
    let owner = window.clone();
    window.run_on_main_thread(move || {
        let dialog = rfd::AsyncMessageDialog::new()
            .set_title(CLOSE_TITLE)
            .set_description(format!("{CLOSE_QUESTION}\n\n{CLOSE_DETAIL}"))
            .set_level(rfd::MessageLevel::Warning)
            .set_parent(&owner)
            .set_buttons(rfd::MessageButtons::OkCancelCustom("Cancel".into(), "Close".into()))
            .show();
        tauri::async_runtime::spawn(async move {
            let accepted = matches!(dialog.await, rfd::MessageDialogResult::Custom(label) if label == "Close");
            finish_close(&owner, accepted);
        });
    })
}

fn finish_close(window: &WebviewWindow, accepted: bool) {
    if accepted {
        match window.destroy() {
            Ok(()) => return,
            Err(error) => eprintln!("hydra desktop: close failed: {error}"),
        }
    }
    clear_prompt(window, window.label());
}

pub fn clear_prompt(app: &impl Manager<Wry>, label: &str) {
    if let Ok(mut prompts) = app.state::<NativePreferences>().prompts.lock() {
        prompts.remove(label);
    }
}

/// Exercises the GTK dialog and the remaining popout through the explicit General smoke mode.
#[cfg(target_os = "linux")]
pub fn smoke_close(
    window: WebviewWindow,
    address: std::net::SocketAddrV4,
    session_id: String,
    main_pid: u32,
) {
    if env::var("HYDRA_DESKTOP_GENERAL_QUIT").as_deref() == Ok("1") {
        smoke_quit(window, address, session_id, main_pid);
        return;
    }
    let app = window.app_handle().clone();
    gtk::glib::MainContext::default().spawn_local(async move {
        let outcome: Result<(), Box<dyn std::error::Error>> = async {
            let alive = |pid: u32| Path::new("/proc").join(pid.to_string()).exists();
            let (popout, first_pid) = smoke_popout(&app, &session_id).await?;
            if main_pid == first_pid || !alive(main_pid) || !alive(first_pid) {
                return Err("the windows do not have separate live PTYs".into());
            }
            let dialog = || gtk::Window::list_toplevels().into_iter()
                .filter_map(|widget| widget.downcast::<gtk::MessageDialog>().ok())
                .find(|dialog| dialog.title().as_deref() == Some("Close Hydra window?") && dialog.is_visible());
            popout.close()?;
            smoke_wait("popout close confirmation", dialog).await?.response(gtk::ResponseType::Accept);
            smoke_wait("first popout and PTY shutdown", || {
                (app.get_webview_window(popout.label()).is_none() && !alive(first_pid)).then_some(())
            }).await?;
            if !alive(main_pid) {
                return Err("closing the popout terminated the main-window PTY".into());
            }
            crate::session_windows::open(&app, &session_id)?;
            let (popout, second_pid) = smoke_popout(&app, &session_id).await?;
            if second_pid == main_pid || second_pid == first_pid {
                return Err("reopening the popout reused another PTY".into());
            }
            window.close()?;
            let prompt = smoke_wait("native close dialog", dialog).await?;
            let cancel = prompt.widget_for_response(gtk::ResponseType::Cancel).ok_or("missing Cancel button")?;
            if !prompt.is_modal() || prompt.default_widget().as_ref() != Some(&cancel) {
                return Err("close confirmation must be modal with Cancel as its default".into());
            }
            prompt.response(gtk::ResponseType::Cancel);
            smoke_wait("dismissed close dialog", || dialog().is_none().then_some(())).await?;
            if app.get_webview_window(window.label()).is_none() || !alive(main_pid) || !alive(second_pid) {
                return Err("cancelling started window destruction".into());
            }
            window.close()?;
            smoke_wait("second native close dialog", dialog).await?.response(gtk::ResponseType::Accept);
            smoke_wait("main window and PTY shutdown", || {
                (app.get_webview_window(window.label()).is_none() && !alive(main_pid)).then_some(())
            }).await?;
            if app.get_webview_window(popout.label()).is_none() || !alive(second_pid) {
                return Err("closing the main window terminated the popout or its PTY".into());
            }
            crate::check_http(address)?;
            Ok(())
        }.await;
        match outcome {
            Ok(()) => {
                println!("hydra desktop rust: General settings, native close and independent popout Files and terminals passed");
                app.exit(0);
            }
            Err(error) => {
                eprintln!("hydra desktop rust: General close smoke failed: {error}");
                app.exit(1);
            }
        }
    });
}

#[cfg(target_os = "linux")]
fn smoke_quit(window: WebviewWindow, address: std::net::SocketAddrV4, session_id: String, main_pid: u32) {
    let app = window.app_handle().clone();
    gtk::glib::MainContext::default().spawn_local(async move {
        let outcome: Result<(), Box<dyn std::error::Error>> = async {
            let (popout, popout_pid) = smoke_popout(&app, &session_id).await?;
            let main_native = window.gtk_window()?.upcast::<gtk::Window>();
            let popout_native = popout.gtk_window()?.upcast::<gtk::Window>();
            let alive = |pid: u32| Path::new("/proc").join(pid.to_string()).exists();
            if main_pid == popout_pid || !alive(main_pid) || !alive(popout_pid) {
                return Err("Quit needs two live PTY owners".into());
            }
            window.set_title("Hydra Quit Main")?;
            popout.set_title("Hydra Quit Popout")?;
            if env::var("GDK_BACKEND").as_deref() == Ok("wayland") {
                popout.set_fullscreen(true)?;
                smoke_wait("fullscreen popout", || popout.is_fullscreen().ok().filter(|value| *value)).await?;
            }
            let focus_popout = || async {
                popout_native.present();
                smoke_wait("focused quit popout", || popout.is_focused().ok().filter(|value| *value)).await
            };
            let dialog = |owner: &gtk::Window| {
                gtk::Window::list_toplevels().into_iter()
                    .filter_map(|widget| widget.downcast::<gtk::MessageDialog>().ok())
                    .find(|dialog| dialog.title().as_deref() == Some("Close Hydra window?")
                        && dialog.transient_for().as_ref() == Some(owner))
            };
            let visible_dialog = |owner: &gtk::Window| dialog(owner).filter(|prompt| prompt.is_visible());
            let cancel = |prompt: gtk::MessageDialog| -> Result<(), String> {
                let button = prompt.widget_for_response(gtk::ResponseType::Cancel).ok_or("missing Cancel button")?;
                if !prompt.is_modal() || prompt.default_widget().as_ref() != Some(&button) {
                    return Err("Quit must default to Cancel for each window".into());
                }
                prompt.response(gtk::ResponseType::Cancel);
                Ok(())
            };
            let both_live = || {
                if app.get_webview_window(window.label()).is_none() || app.get_webview_window(popout.label()).is_none()
                    || !alive(main_pid) || !alive(popout_pid)
                {
                    return Err("cancelling Quit changed a window or terminal".into());
                }
                crate::check_http(address)?;
                Ok::<(), Box<dyn std::error::Error>>(())
            };
            let preferences = app.state::<NativePreferences>();
            if !matches!(preferences.values.lock().map_err(|_| "native preferences unavailable")?.close_confirmation, CloseConfirmation::Always) {
                return Err("Quit fixture did not adopt the saved Always policy".into());
            }

            println!("hydra quit smoke: resources:{address},{main_pid},{popout_pid}");
            focus_popout().await?;
            crate::chrome::smoke_menu(&popout, "quit", "menu-cancel", 0);
            let main = smoke_wait("main-window Quit dialog", || visible_dialog(&main_native)).await?;
            let child = smoke_wait("popout Quit dialog", || visible_dialog(&popout_native)).await?;
            cancel(child)?;
            cancel(main)?;
            smoke_wait("cancelled Quit dialogs", || (dialog(&main_native).is_none() && dialog(&popout_native).is_none()).then_some(())).await?;
            both_live()?;

            preferences.values.lock().map_err(|_| "native preferences unavailable")?.close_confirmation = CloseConfirmation::Shortcut;
            focus_popout().await?;
            println!("hydra quit smoke: close-key");
            let child = smoke_wait("shortcut Close dialog", || visible_dialog(&popout_native)).await?;
            if dialog(&main_native).is_some() {
                return Err("Ctrl+W requested a close in another window".into());
            }
            cancel(child)?;
            smoke_wait("cancelled shortcut Close", || dialog(&popout_native).is_none().then_some(())).await?;
            both_live()?;

            focus_popout().await?;
            println!("hydra quit smoke: quit-key");
            let main = smoke_wait("main-window Ctrl+Q dialog", || visible_dialog(&main_native)).await?;
            let child = smoke_wait("popout Ctrl+Q dialog", || visible_dialog(&popout_native)).await?;
            cancel(child)?;
            main.response(gtk::ResponseType::Accept);
            smoke_wait("accepted main-window teardown", ||
                (app.get_webview_window(window.label()).is_none() && !alive(main_pid)).then_some(())).await?;
            if app.get_webview_window(popout.label()).is_none() || !alive(popout_pid) {
                return Err("Quit destroyed the window that cancelled".into());
            }
            crate::check_http(address)?;
            focus_popout().await?;
            crate::chrome::smoke_menu(&popout, "quit", "menu-quit", 0);
            Ok(())
        }.await;
        if let Err(error) = outcome {
            eprintln!("hydra desktop: Quit smoke failed: {error}");
            app.exit(1);
        }
    });
}

#[cfg(target_os = "linux")]
async fn smoke_popout(app: &AppHandle<Wry>, session_id: &str) -> Result<(WebviewWindow, u32), Box<dyn std::error::Error>> {
    let (window, url) = smoke_wait("popout settings, Full view and PTY", || {
        app.webview_windows().into_values()
            .filter(|child| child.label().starts_with("session-popout-"))
            .find_map(|child| {
                let url = child.url().ok()?;
                let same_session = url.query_pairs().any(|(key, value)| key == "session" && value == session_id);
                let completed = url.query_pairs().any(|(key, _)| key == "general-popout");
                (same_session && completed).then_some((child, url))
            })
    }).await.map_err(|error| {
        let pages: Vec<_> = app.webview_windows().into_values()
            .filter(|child| child.label().starts_with("session-popout-"))
            .map(|child| (child.label().to_owned(), child.url().map(|url| url.to_string())))
            .collect();
        format!("{error} for {session_id}: {pages:?}")
    })?;
    let marker = url.query_pairs().find_map(|(key, value)| (key == "general-popout").then_some(value))
        .ok_or("missing popout result")?;
    if marker != "ready" {
        return Err(marker.into_owned().into());
    }
    let pid = url.query_pairs().find_map(|(key, value)|
        (key == "terminal-pid").then(|| value.parse::<u32>().ok()).flatten()).ok_or("missing popout PID")?;
    Ok((window, pid))
}

#[cfg(target_os = "linux")]
async fn smoke_wait<T>(label: &str, mut probe: impl FnMut() -> Option<T>) -> Result<T, String> {
    for _ in 0..300 {
        if let Some(value) = probe() {
            return Ok(value);
        }
        gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
    }
    Err(format!("{label} did not become ready"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_policy_distinguishes_shortcuts_from_window_manager_requests() {
        for (policy, menu, title_bar) in [
            (CloseConfirmation::Never, false, false),
            (CloseConfirmation::Shortcut, true, false),
            (CloseConfirmation::Always, true, true),
        ] {
            assert_eq!(policy.required(true), menu);
            assert_eq!(policy.required(false), title_bar);
        }
    }
}
