//! Native menus for the Rust desktop window.
use std::{collections::HashMap, sync::Mutex};

use tauri::{
    menu::{Menu, MenuBuilder, MenuEvent, MenuItemBuilder, SubmenuBuilder},
    AppHandle, Manager, WebviewWindow, Window, Wry,
};

#[derive(Default)]
pub struct WindowZoom(Mutex<HashMap<String, i8>>);

fn zoom_step(step: i8, action: &str) -> Option<i8> {
    match action {
        "zoom-in" => Some(step.saturating_add(1).min(5)),
        "zoom-out" => Some(step.saturating_sub(1).max(-5)),
        "zoom-reset" => Some(0),
        _ => None,
    }
}

pub fn menu<M: Manager<Wry>>(app: &M) -> tauri::Result<Menu<Wry>> {
    let new_chat = MenuItemBuilder::with_id("new-chat", "New Chat")
        .accelerator("CmdOrCtrl+N")
        .build(app)?;
    let sidebar = MenuItemBuilder::with_id("toggle-sidebar", "Toggle Sidebar")
        .accelerator("CmdOrCtrl+B")
        .build(app)?;
    let bottom_panel = MenuItemBuilder::with_id("toggle-bottom-panel", "Toggle Bottom Panel")
        .accelerator("CmdOrCtrl+J")
        .build(app)?;
    let fullscreen = MenuItemBuilder::with_id("toggle-fullscreen", "Toggle Full Screen")
        .accelerator("F11")
        .build(app)?;
    let reload = MenuItemBuilder::with_id("reload", "Reload")
        .accelerator("CmdOrCtrl+R")
        .build(app)?;
    let (zoom_in_text, zoom_out_text, reset_text) = if cfg!(windows) {
        ("Zoom In\tCtrl+=", "Zoom Out\tCtrl+-", "Actual Size\tCtrl+0")
    } else {
        ("Zoom In", "Zoom Out", "Actual Size")
    };
    let zoom_in = MenuItemBuilder::with_id("zoom-in", zoom_in_text);
    let zoom_out = MenuItemBuilder::with_id("zoom-out", zoom_out_text);
    let zoom_reset = MenuItemBuilder::with_id("zoom-reset", reset_text);
    #[cfg(not(windows))]
    let (zoom_in, zoom_out, zoom_reset) = (
        zoom_in.accelerator("CmdOrCtrl+="),
        zoom_out.accelerator("CmdOrCtrl+-"),
        zoom_reset.accelerator("CmdOrCtrl+0"),
    );
    let zoom_in = zoom_in.build(app)?;
    let zoom_out = zoom_out.build(app)?;
    let zoom_reset = zoom_reset.build(app)?;
    let close = MenuItemBuilder::with_id("close-window", "Close Window");
    let quit = MenuItemBuilder::with_id("quit", "Quit Hydra");
    // On Windows and macOS the WebView identifies keyboard activation separately from menu clicks.
    #[cfg(target_os = "linux")]
    let (close, quit) = (close.accelerator("CmdOrCtrl+W"), quit.accelerator("CmdOrCtrl+Q"));
    let close = close.build(app)?;
    let quit = quit.build(app)?;
    let open_folder = MenuItemBuilder::with_id("open-folder", "Open Folder…")
        .accelerator("CmdOrCtrl+O")
        .build(app)?;
    let settings = MenuItemBuilder::with_id("settings", "Settin&gs…")
        .accelerator("CmdOrCtrl+,")
        .build(app)?;
    let terminal = MenuItemBuilder::with_id("open-terminal", "Open &Terminal").build(app)?;
    let file = SubmenuBuilder::with_id(app, "file", "&File")
        .items(&[&new_chat, &open_folder, &close])
        .separator()
        .item(&quit)
        .build()?;
    let edit = SubmenuBuilder::with_id(app, "edit", "&Edit");
    #[cfg(target_os = "linux")]
    let edit = edit.items(&[
        &MenuItemBuilder::with_id("undo", "&Undo").build(app)?,
        &MenuItemBuilder::with_id("redo", "&Redo").build(app)?,
        &MenuItemBuilder::with_id("cut", "Cu&t").build(app)?,
        &MenuItemBuilder::with_id("copy", "&Copy").build(app)?,
        &MenuItemBuilder::with_id("paste", "&Paste").build(app)?,
        &MenuItemBuilder::with_id("delete", "&Delete").build(app)?,
        &MenuItemBuilder::with_id("select-all", "Select &All").build(app)?,
    ]).separator();
    #[cfg(any(windows, target_os = "macos"))]
    let edit = edit
        .undo_with_text("&Undo")
        .redo_with_text("&Redo")
        .cut_with_text("Cu&t")
        .copy_with_text("&Copy")
        .paste_with_text("&Paste");
    #[cfg(target_os = "macos")]
    let edit = edit.item(&tauri::menu::PredefinedMenuItem::delete(app, Some("&Delete"))?);
    #[cfg(windows)]
    let edit = edit.item(&MenuItemBuilder::with_id("delete", "&Delete").build(app)?);
    #[cfg(any(windows, target_os = "macos"))]
    let edit = edit.select_all_with_text("Select &All").separator();
    let edit = edit.item(&settings).build()?;
    let view = SubmenuBuilder::with_id(app, "view", "&View").items(&[&sidebar, &bottom_panel, &terminal]);
    #[cfg(target_os = "linux")]
    let view = view.item(&MenuItemBuilder::with_id("open-files", "Open &Files").build(app)?);
    #[cfg(any(windows, target_os = "macos"))]
    let view = view.item(&MenuItemBuilder::with_id("open-files", "Open Files")
        .accelerator("Ctrl+P").build(app)?);
    #[cfg(any(windows, target_os = "linux"))]
    let view = view.item(&MenuItemBuilder::with_id("open-browser", "&Browser").build(app)?);
    let view = view.separator().items(&[&reload, &zoom_in, &zoom_out, &zoom_reset, &fullscreen]).build()?;
    MenuBuilder::new(app).items(&[&file, &edit, &view]).build()
}

#[cfg(windows)]
pub(crate) fn windows_titlebar_bridge(app: &AppHandle<Wry>, origin: &str) -> tauri::Result<String> {
    app.add_capability(serde_json::json!({
        "identifier": "hydra-main-window-chrome",
        "local": false,
        "remote": { "urls": [format!("{origin}/*")] },
        "webviews": ["main"],
        "permissions": ["allow-main-window-chrome"],
    }).to_string())?;
    Ok(format!(r#"(() => {{
        if (window !== window.top || location.origin !== {origin:?}) return;
        const dispatch = request => window.__TAURI_INTERNALS__.invoke('main_window_chrome', {{ request }});
        Object.defineProperty(window, 'hydraWindowChrome', {{ value: Object.freeze({{
            ready: () => dispatch({{ kind: 'ready' }}),
            action: kind => dispatch({{ kind }}),
            menu: (menu, x, y) => dispatch({{ kind: 'menu', menu, x, y }}),
        }}) }});
    }})();"#))
}

#[cfg(windows)]
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum MainWindowChrome {
    Ready,
    Drag,
    Minimize,
    ToggleMaximize,
    Close,
    Menu { menu: WindowsMenu, x: i32, y: i32 },
}

#[cfg(windows)]
#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WindowsMenu { File, Edit, View }

#[cfg(windows)]
#[tauri::command]
pub(crate) fn main_window_chrome(window: WebviewWindow, request: MainWindowChrome) -> Result<(), String> {
    if window.label() != "main" || !crate::session_windows::trusted(
        &window, crate::session_windows::host_url(window.app_handle()),
    ) {
        return Err("Window controls are unavailable to this page".into());
    }
    let result = match request {
        // Keep the system frame available until the installed frontend mounts its controls.
        MainWindowChrome::Ready => window.set_decorations(false).and_then(|()| window.hide_menu()),
        MainWindowChrome::Drag => window.start_dragging(),
        MainWindowChrome::Minimize => window.minimize(),
        MainWindowChrome::ToggleMaximize => window.is_maximized().and_then(|maximized| {
            if maximized { window.unmaximize() } else { window.maximize() }
        }),
        MainWindowChrome::Close => window.close(),
        MainWindowChrome::Menu { menu, x, y } => {
            let size = window.inner_size().map_err(|error| error.to_string())?;
            if x < 0 || y < 0 || x as u32 >= size.width || y as u32 >= size.height {
                return Err("Menu anchor is outside the window".into());
            }
            let id = match menu {
                WindowsMenu::File => "file",
                WindowsMenu::Edit => "edit",
                WindowsMenu::View => "view",
            };
            let Some(tauri::menu::MenuItemKind::Submenu(submenu)) = window.menu().and_then(|menu| menu.get(id)) else {
                return Err("Window menu is unavailable".into());
            };
            window.popup_menu_at(&submenu, tauri::PhysicalPosition::new(x, y))
        }
    };
    result.map_err(|error| error.to_string())
}

pub(crate) fn verify_edit_menu(app: &AppHandle<Wry>) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::menu::MenuItemKind;
    let Some(MenuItemKind::Submenu(edit)) = app.menu().and_then(|menu| menu.get("edit")) else {
        return Err("native Edit menu is missing".into());
    };
    let mut labels = Vec::new();
    for item in edit.items()? {
        let label = match item {
            MenuItemKind::MenuItem(item) => item.text()?,
            MenuItemKind::Predefined(item) => item.text()?,
            _ => return Err("unexpected item in the native Edit menu".into()),
        };
        if !label.is_empty() {
            labels.push(label.split('\t').next().unwrap_or_default().replace('&', ""));
        }
    }
    let expected = include_str!("../tests/edit-menu.expected.txt").trim_end();
    let actual = labels.join("|");
    if actual != expected {
        return Err(format!("native Edit menu differed from the reference: {actual}").into());
    }
    println!("hydra desktop rust: native Edit menu matches the Electron actions");
    Ok(())
}

pub fn handle_view_action(app: &AppHandle<Wry>, event: MenuEvent) {
    let Some(window) = app
        .webview_windows()
        .into_values()
        .find(|window| window.is_focused().unwrap_or(false))
    else {
        return;
    };
    let action = event.id().as_ref();
    if apply_close_action(&window, action, false) {
        return;
    }
    #[cfg(target_os = "linux")]
    if execute_editing_command(&window, action) {
        return;
    }
    #[cfg(windows)]
    if action == "delete" {
        // shortcut: WebView2 handles Delete until the native menu library supplies this Windows action.
        if let Err(error) = window.eval(include_str!("delete_selection.js")) {
            eprintln!("hydra desktop: delete failed: {error}");
        }
        return;
    }
    if apply_window_action(&window, action) {
        return;
    }
    if action == "open-folder" {
        if let Err(error) = window.eval("window.dispatchEvent(new Event('hydra:open-workspace-folder'))") {
            eprintln!("hydra desktop: open folder failed: {error}");
        }
        return;
    }
    if action == "reload" {
        if let Err(error) = window.reload() {
            eprintln!("hydra desktop: reload failed: {error}");
        }
        return;
    }
    apply_zoom(&window, action);
}

pub(crate) fn apply_close_action(window: &WebviewWindow, action: &str, shortcut: bool) -> bool {
    match action {
        "close-window" => request_close(window, shortcut),
        "quit" => request_quit(window.app_handle(), shortcut),
        _ => return false,
    }
    true
}

pub(crate) fn request_quit(app: &AppHandle<Wry>, shortcut: bool) {
    let windows = app.webview_windows();
    if windows.is_empty() {
        app.exit(0);
    }
    for window in windows.into_values() {
        request_close(&window, shortcut);
    }
}

fn request_close(window: &WebviewWindow, shortcut: bool) {
    if shortcut && crate::native_preferences::confirm_close(window, true) {
        return;
    }
    if let Err(error) = window.close() {
        eprintln!("hydra desktop: close failed: {error}");
    }
}

#[cfg(windows)]
fn is_windows_alt_f4(
    kind: webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_KEY_EVENT_KIND,
    key: u32,
    alt: bool,
) -> bool {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F4;
    kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN && key == u32::from(VK_F4) && alt
}

#[cfg(windows)]
fn windows_zoom_key(
    kind: webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_KEY_EVENT_KIND,
    key: u32,
    control: bool,
    shift: bool,
    alt: bool,
    windows_key: bool,
) -> Option<&'static str> {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_ADD, VK_NUMPAD0, VK_OEM_MINUS, VK_OEM_PLUS, VK_SUBTRACT,
    };

    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN || !control || alt || windows_key {
        return None;
    }
    match u16::try_from(key).ok()? {
        VK_OEM_PLUS | VK_ADD => Some("zoom-in"),
        VK_OEM_MINUS | VK_SUBTRACT if !shift => Some("zoom-out"),
        key if !shift && (key == u16::from(b'0') || key == VK_NUMPAD0) => Some("zoom-reset"),
        _ => None,
    }
}

/// Handles application zoom and Alt+F4 before WebView2 acts on the shortcut.
#[cfg(windows)]
pub(crate) fn install_windows_shortcuts(window: &WebviewWindow) -> tauri::Result<()> {
    use webview2_com::{
        AcceleratorKeyPressedEventHandler,
        Microsoft::Web::WebView2::Win32::{COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_PHYSICAL_KEY_STATUS},
    };

    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_LWIN, VK_RWIN, VK_SHIFT,
    };

    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    window.with_webview(move |webview| {
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            let mut key = 0;
            let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            // WebView2 passes key state on the controller's UI thread.
            let (close, zoom) = unsafe {
                args.KeyEventKind(&mut kind)?;
                args.VirtualKey(&mut key)?;
                args.PhysicalKeyStatus(&mut status)?;
                let alt = status.IsMenuKeyDown.as_bool();
                let close = is_windows_alt_f4(kind, key, alt);
                let key_down = |key| GetKeyState(i32::from(key)) < 0;
                let zoom = windows_zoom_key(
                    kind, key, key_down(VK_CONTROL), key_down(VK_SHIFT), alt,
                    key_down(VK_LWIN) || key_down(VK_RWIN),
                );
                if !close && zoom.is_none() {
                    return Ok(());
                }
                args.SetHandled(true)?;
                (close, zoom)
            };
            if !close || !status.WasKeyDown.as_bool() {
                let app = app.clone();
                let label = label.clone();
                // WebView2 must return from the synchronous key event before COM calls.
                tauri::async_runtime::spawn(async move {
                    let owner = app.clone();
                    if let Err(error) = app.run_on_main_thread(move || {
                        let Some(window) = owner.get_webview_window(&label) else { return };
                        if !crate::session_windows::trusted(&window, crate::session_windows::host_url(&owner)) {
                            return;
                        }
                        if let Some(action) = zoom {
                            apply_zoom(&window, action);
                        } else {
                            request_close(&window, true);
                        }
                    }) {
                        eprintln!("hydra desktop: Windows shortcut dispatch failed: {error}");
                    }
                });
            }
            Ok(())
        }));
        // The controller owns the callback for the life of its WebView.
        if let Err(error) = unsafe { webview.controller().add_AcceleratorKeyPressed(&handler, &mut 0) } {
            eprintln!("hydra desktop: could not install Windows shortcuts: {error}");
        }
    })
}

fn apply_window_action(window: &WebviewWindow, action: &str) -> bool {
    let result = match action {
        "new-chat" | "toggle-sidebar" | "toggle-bottom-panel" => window.eval(format!(
            "window.dispatchEvent(new CustomEvent('hydra:desktop-action', {{ detail: {action:?} }}))"
        )),
        "settings" => window.eval("window.dispatchEvent(new Event('hydra:open-settings'))"),
        "open-terminal" | "open-browser" | "open-files" => window.eval(format!(
            "window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', {{ detail: {:?} }}))",
            &action["open-".len()..]
        )),
        "toggle-fullscreen" => window.is_fullscreen().and_then(|current| window.set_fullscreen(!current)),
        _ => return false,
    };
    if let Err(error) = result {
        eprintln!("hydra desktop: {action} failed: {error}");
    }
    true
}

#[cfg(target_os = "linux")]
fn execute_editing_command(window: &WebviewWindow, action: &str) -> bool {
    use webkit2gtk::WebViewExt;
    let command = match action {
        "undo" => "Undo",
        "redo" => "Redo",
        "cut" => "Cut",
        "copy" => "Copy",
        "paste" => "Paste",
        "delete" => "Delete",
        "select-all" => "SelectAll",
        _ => return false,
    };
    let owner = window.clone();
    if let Err(error) = window.with_webview(move |shell| {
        let focused = owner.gtk_window().ok()
            .and_then(|native| crate::browser::focused_page(&owner, &native))
            .unwrap_or_else(|| shell.inner());
        focused.execute_editing_command(command);
    }) {
        eprintln!("hydra desktop: {action} failed: {error}");
    }
    true
}

pub(crate) fn apply_zoom(window: &WebviewWindow, action: &str) {
    let zoom = window.state::<WindowZoom>();
    let Ok(mut steps) = zoom.0.lock() else {
        return;
    };
    let current = steps.entry(window.label().to_owned()).or_default();
    if let Some(next) = zoom_step(*current, action) {
        match window.set_zoom(1.2_f64.powi(i32::from(next))) {
            Ok(()) => *current = next,
            Err(error) => eprintln!("hydra desktop: zoom failed: {error}"),
        }
    }
}

pub(crate) fn smoke_geometry(window: &WebviewWindow, geometry: &str) {
    let Ok(values) = geometry.split(',').map(str::parse::<f64>).collect::<Result<Vec<_>, _>>() else {
        return;
    };
    let &[width, height, zoom] = values.as_slice() else {
        return;
    };
    if (1000.0..=1920.0).contains(&width)
        && (700.0..=1080.0).contains(&height)
        && (0.67..=2.0).contains(&zoom)
    {
        if let Err(error) = window.set_size(tauri::LogicalSize::new(width, height))
            .and_then(|()| window.set_zoom(zoom))
        {
            eprintln!("hydra desktop: failed to set smoke geometry: {error}");
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn smoke_click(window: &WebviewWindow, point: &str) {
    use gtk::prelude::*;
    let Some((x, y)) = point.split_once(',') else { return };
    let (Ok(x), Ok(y)) = (x.parse::<i32>(), y.parse::<i32>()) else { return };
    let owner = window.clone();
    let _ = window.with_webview(move |shell| {
        if let Some((x, y)) = owner.gtk_window().ok()
            .and_then(|native| shell.inner().translate_coordinates(&native, x, y))
        {
            println!("hydra zoom smoke: click:{x},{y}");
        }
    });
}

#[cfg(target_os = "linux")]
pub(crate) fn smoke_menu(window: &WebviewWindow, mode: &str, stage: &str, index: usize) {
    use gtk::prelude::*;
    let Ok(native) = window.gtk_window() else { return };
    let Ok(container) = window.default_vbox() else { return };
    let Some(bar) = container.children().into_iter().find_map(|child| child.downcast::<gtk::MenuBar>().ok()) else { return };
    let Some(item) = bar.children().into_iter().nth(index) else { return };
    let bounds = item.allocation();
    if let Some((x, y)) = item.translate_coordinates(&native, bounds.width() / 2, bounds.height() / 2) {
        println!("hydra {mode} smoke: {stage}:{x},{y}");
    }
}

#[cfg(target_os = "linux")]
pub fn install_shortcuts(window: &WebviewWindow) -> tauri::Result<()> {
    use gtk::{
        gdk::{keys::constants, ModifierType},
        glib::Propagation,
        prelude::*,
    };
    let webview = window.clone();
    window.run_on_main_thread(move || {
        let Ok(gtk_window) = webview.gtk_window() else { return };
        gtk_window.connect_key_press_event(move |native, event| {
            let modifiers = event.state();
            let reserved = ModifierType::MOD1_MASK | ModifierType::MOD4_MASK
                | ModifierType::META_MASK | ModifierType::SUPER_MASK;
            if !modifiers.intersects(reserved) {
                let control = modifiers.contains(ModifierType::CONTROL_MASK);
                let shift = modifiers.contains(ModifierType::SHIFT_MASK);
                if control && !shift && crate::browser::tab_menu_open(&webview) {
                    let choice = match event.keyval() {
                        constants::t => Some("new"),
                        constants::r => Some("reload"),
                        constants::w => Some("close"),
                        _ => None,
                    };
                    if let Some(choice) = choice {
                        let _ = webview.eval(format!(
                            "window.dispatchEvent(new CustomEvent('hydra:browser-tab-menu-shortcut', {{ detail: {choice:?} }}))"
                        ));
                        return Propagation::Stop;
                    }
                }
                use crate::browser::Shortcut;
                let browser = match (control, shift, event.keyval()) {
                    (true, false, constants::l) => Some(Shortcut::Address),
                    (true, false, constants::t) => Some(Shortcut::New),
                    (true, false, constants::w) => Some(Shortcut::Close),
                    (false, false, constants::F12) => Some(Shortcut::Inspector),
                    (_, _, constants::F5) | (true, _, constants::r | constants::R) => {
                        Some(Shortcut::Reload { bypass_cache: shift })
                    }
                    (true, false, constants::Tab) => Some(Shortcut::Cycle { backwards: false }),
                    (true, true, constants::Tab | constants::ISO_Left_Tab) => {
                        Some(Shortcut::Cycle { backwards: true })
                    }
                    (true, false, key) => key.to_unicode()
                        .and_then(|digit| digit.to_digit(10))
                        .filter(|digit| *digit != 0)
                        .map(|digit| Shortcut::Select(digit as usize - 1)),
                    _ => None,
                };
                if browser.is_some_and(|action| crate::browser::shortcut(&webview, native, action)) {
                    return Propagation::Stop;
                }
                let action = match (control, shift, event.keyval()) {
                    (true, false, constants::n) => Some("new-chat"),
                    (true, false, constants::b) => Some("toggle-sidebar"),
                    (true, false, constants::j) => Some("toggle-bottom-panel"),
                    (true, false, constants::q) => Some("quit"),
                    (true, false, constants::w) => Some("close-window"),
                    (true, false, constants::comma) => Some("settings"),
                    (true, false, constants::grave) => Some("open-terminal"),
                    (true, false, constants::p) => Some("open-files"),
                    (true, false, constants::t) => Some("open-browser"),
                    (true, true, constants::B | constants::b) => Some("open-browser"),
                    (false, false, constants::F11) => Some("toggle-fullscreen"),
                    _ => None,
                };
                if action.is_some_and(|action| apply_close_action(&webview, action, true) || apply_window_action(&webview, action)) {
                    return Propagation::Stop;
                }
            }
            if modifiers.contains(ModifierType::CONTROL_MASK) && !modifiers.intersects(reserved) {
                use crate::browser::PageZoomAction;
                let action = match event.keyval() {
                    constants::equal | constants::plus | constants::KP_Add => Some(PageZoomAction::In),
                    constants::minus | constants::KP_Subtract => Some(PageZoomAction::Out),
                    constants::_0 | constants::KP_0 => Some(PageZoomAction::Reset),
                    _ => None,
                };
                if action
                    .is_some_and(|action| crate::browser::zoom_focused_page(&webview, native, action))
                {
                    return Propagation::Stop;
                }
            }
            if modifiers.contains(ModifierType::CONTROL_MASK) && !modifiers.intersects(reserved | ModifierType::SHIFT_MASK)
                && matches!(event.keyval(), constants::d | constants::f) && crate::browser::visible_page(&webview)
            {
                let script = if event.keyval() == constants::f {
                    "window.dispatchEvent(new Event('hydra:find-page'))"
                } else {
                    "window.dispatchEvent(new Event('hydra:bookmark-page'))"
                };
                let _ = webview.eval(script);
                return Propagation::Stop;
            }
            if modifiers.contains(ModifierType::CONTROL_MASK) && !modifiers.intersects(reserved)
                && matches!(event.keyval(), constants::plus | constants::KP_Add)
            {
                apply_zoom(&webview, "zoom-in");
                return Propagation::Stop;
            }
            Propagation::Proceed
        });
    })
}

pub fn forget_zoom(window: &Window<Wry>) {
    if let Ok(mut steps) = window.state::<WindowZoom>().0.lock() {
        steps.remove(window.label());
    }
}

#[cfg(test)]
mod tests {
    use super::zoom_step;

    #[test]
    fn clamps_zoom_without_changing_unrelated_actions() {
        assert_eq!(zoom_step(5, "zoom-in"), Some(5));
        assert_eq!(zoom_step(-5, "zoom-out"), Some(-5));
        assert_eq!(zoom_step(-2, "zoom-in"), Some(-1));
        assert_eq!(zoom_step(2, "zoom-out"), Some(1));
        assert_eq!(zoom_step(3, "zoom-reset"), Some(0));
        assert_eq!(zoom_step(0, "reload"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_zoom_matches_the_legacy_modifier_rules() {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP,
        };
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            VK_ADD, VK_NUMPAD0, VK_OEM_MINUS, VK_OEM_PLUS,
        };

        let down = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
        let zoom = |key, shift, alt| super::windows_zoom_key(down, u32::from(key), true, shift, alt, false);
        assert_eq!(zoom(VK_OEM_PLUS, false, false), Some("zoom-in"));
        assert_eq!(zoom(VK_OEM_PLUS, true, false), Some("zoom-in"));
        assert_eq!(zoom(VK_ADD, false, false), Some("zoom-in"));
        assert_eq!(zoom(VK_OEM_MINUS, false, false), Some("zoom-out"));
        assert_eq!(zoom(VK_NUMPAD0, false, false), Some("zoom-reset"));
        assert_eq!(zoom(VK_OEM_PLUS, false, true), None);
        assert_eq!(zoom(VK_OEM_MINUS, true, false), None);
        assert_eq!(zoom(u16::from(b'0'), true, false), None);
        let key = u32::from(VK_OEM_PLUS);
        assert_eq!(super::windows_zoom_key(down, key, false, false, false, false), None);
        assert_eq!(super::windows_zoom_key(down, key, true, false, false, true), None);
        assert_eq!(super::windows_zoom_key(COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP, key, true, false, false, false), None);
    }

    #[cfg(windows)]
    #[test]
    fn only_alt_f4_press_starts_a_windows_close_shortcut() {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP,
        };
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_F4, VK_F5};

        let down = COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
        let f4 = u32::from(VK_F4);
        assert!(super::is_windows_alt_f4(down, f4, true));
        assert!(!super::is_windows_alt_f4(down, f4, false));
        assert!(!super::is_windows_alt_f4(down, u32::from(VK_F5), true));
        assert!(!super::is_windows_alt_f4(COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP, f4, true));
        assert!(!super::is_windows_alt_f4(COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, f4, false));
    }
}
