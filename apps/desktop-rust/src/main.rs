//! Preview desktop shell. Use `--smoke` to verify Host lifecycle without a window.
#![cfg_attr(
    all(windows, feature = "desktop", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(all(feature = "desktop", target_os = "linux"))]
mod browser;
#[cfg(feature = "desktop")]
mod browser_address;
#[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
mod browser_cef_surface;
#[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
mod browser_cef_regex;
#[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
mod browser_cef_history;
#[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
mod cef_process;
#[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
mod cef_session;
#[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
#[path = "../../desktop/native/src/cef_worker_supervisor.rs"]
mod cef_worker_supervisor;
#[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
#[path = "../../desktop/native/src/cef_worker_temp.rs"]
mod cef_worker_temp;
#[cfg(all(feature = "desktop", windows))]
mod browser_pipe;
#[cfg(all(feature = "desktop", windows))]
mod shared_texture;
#[cfg(all(feature = "desktop", windows))]
mod shared_texture_webview;
#[cfg(all(feature = "desktop", any(windows, target_os = "macos")))]
mod browser_platform;
#[cfg(feature = "desktop")]
mod chrome;
#[cfg(all(feature = "desktop", any(windows, test)))]
mod environment;
#[cfg(all(feature = "desktop", windows))]
mod environment_ipc;
#[cfg(feature = "desktop")]
use hydra_desktop_rust::files;
#[cfg(feature = "desktop")]
mod files_ipc;
mod host;
#[cfg(all(feature = "desktop", target_os = "macos"))]
mod macos_quit;
#[cfg(feature = "desktop")]
mod native_preferences;
#[cfg(all(feature = "desktop", any(windows, target_os = "linux", target_os = "macos")))]
mod notification_request;
#[cfg(all(feature = "desktop", any(windows, target_os = "linux", target_os = "macos")))]
#[cfg_attr(target_os = "macos", path = "notifications_macos.rs")]
#[cfg_attr(windows, path = "notifications_windows.rs")]
mod notifications;
#[cfg(feature = "desktop")]
mod popout_hotkey;
#[cfg(any(feature = "desktop", all(feature = "terminal", test)))]
mod terminal;
#[cfg(feature = "desktop")]
mod terminal_ipc;
#[cfg(feature = "desktop")]
mod session_windows;
#[cfg(feature = "desktop")]
mod sign_in;
#[cfg(feature = "desktop")]
mod startup;
#[cfg(all(feature = "desktop", windows))]
mod windows_identity;
#[cfg(all(feature = "desktop", windows))]
mod wsl_host;
#[cfg(all(feature = "desktop", any(windows, test)))]
mod wsl_share;
#[cfg(all(feature = "desktop", any(windows, target_os = "macos")))]
mod workspace_picker;

use std::{
    env, io,
    io::{BufRead, BufReader, Write},
    net::{SocketAddrV4, TcpStream},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

fn cli_entry() -> PathBuf {
    env::var_os("HYDRA_DESKTOP_CLI_ENTRY")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../cli/lib/bin.js"))
}

fn node_executable() -> PathBuf {
    env::var_os("HYDRA_DESKTOP_NODE").unwrap_or_else(|| "node".into()).into()
}

#[cfg(all(feature = "desktop", target_os = "linux"))]
fn guard_wayland_menu() {
    let wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
        && env::var_os("GDK_BACKEND").as_deref() != Some(std::ffi::OsStr::new("x11"));
    let appmenu = env::var_os("GTK_MODULES").is_some_and(|modules| {
        env::split_paths(&modules).any(|path| matches!(path.file_name().and_then(std::ffi::OsStr::to_str),
            Some("appmenu-gtk-module" | "libappmenu-gtk-module.so")))
    });
    if wayland && appmenu {
        // GTK can recurse through the exported menu's CSS nodes on Wayland.
        env::set_var("UBUNTU_MENUPROXY", "0");
    }
}

/// Verify that the announced Host is serving the real Web entrypoint.
fn check_http(address: SocketAddrV4) -> io::Result<()> {
    let mut stream = TcpStream::connect_timeout(&address.into(), Duration::from_secs(5))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )?;
    let mut status = String::new();
    BufReader::new(stream).read_line(&mut status)?;
    if status.split_whitespace().nth(1) == Some("200") {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Hydra Host Web entry did not return HTTP 200: {}",
            status.trim()
        )))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowSmoke { Load, Session, Terminal, Files, Fork, General, Appearance, Notifications, Hotkeys, Zoom, NativePicker, Browser, SharedTexture }

#[cfg(feature = "desktop")]
fn open_window(
    address: SocketAddrV4,
    smoke: Option<WindowSmoke>,
    node_cli: Option<(PathBuf, PathBuf)>,
    native_home: Option<PathBuf>,
    #[cfg(windows)] wsl: Option<wsl_host::Environment>,
    #[cfg(windows)] environment: Option<std::sync::Arc<environment::Store>>,
    #[cfg(windows)] browser_port: Option<browser_pipe::Port>,
) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::{
        webview::PageLoadEvent,
        Manager, WebviewUrl, WebviewWindowBuilder,
    };

    let url: tauri::Url = format!("http://{address}/").parse()?;
    let allowed_origin = url.origin();
    let expected_page = url.clone();
    let origin = url.origin().ascii_serialization();
    let launch_dir = {
        #[cfg(windows)]
        let wsl_home = wsl.as_ref().map(|environment| environment.home.clone());
        #[cfg(not(windows))]
        let wsl_home = None;
        wsl_home.map_or_else(env::current_dir, Ok)?
    };
    let terminal_fixture = (smoke == Some(WindowSmoke::Terminal))
        .then(|| env::var("HYDRA_DESKTOP_TERMINAL_FIXTURE").ok())
        .flatten();
    let terminal_shell_smoke = smoke == Some(WindowSmoke::Terminal) && terminal_fixture.is_none();
    let hotkey_fixture = (smoke == Some(WindowSmoke::Hotkeys))
        .then(|| env::var("HYDRA_DESKTOP_HOTKEY_FIXTURE").ok())
        .flatten();
    let hotkey_registration_smoke = smoke == Some(WindowSmoke::Hotkeys) && hotkey_fixture.is_none();
    let smoke_popout = smoke == Some(WindowSmoke::Session);
    let workspace_pointer_backend = terminal_fixture.as_ref()
        .and_then(|_| env::var("HYDRA_DESKTOP_WORKSPACE_POINTER").ok())
        .filter(|backend| matches!(backend.as_str(), "x11" | "wayland"));
    let workspace_pointer_smoke = workspace_pointer_backend.is_some();
    let file_mouse_smoke = if smoke == Some(WindowSmoke::Files) {
        env::var("HYDRA_DESKTOP_FILES_PHYSICAL").ok()
            .filter(|backend| matches!(backend.as_str(), "x11" | "wayland"))
    } else {
        None
    };
    let visible_fixture = (terminal_fixture.is_some() || hotkey_fixture.is_some()
        || matches!(smoke, Some(WindowSmoke::Files | WindowSmoke::General | WindowSmoke::Appearance | WindowSmoke::Notifications
            | WindowSmoke::Zoom | WindowSmoke::NativePicker | WindowSmoke::Browser)))
        && !(smoke == Some(WindowSmoke::Browser)
            && env::var("HYDRA_DESKTOP_BROWSER_SMOKE_HIDDEN").as_deref() == Ok("1"));
    let smoke_timeout = if smoke == Some(WindowSmoke::Fork) { 120 } else if visible_fixture || smoke == Some(WindowSmoke::SharedTexture) { 60 } else { 30 };
    let window_parity = if cfg!(target_os = "linux") {
        env::var("HYDRA_DESKTOP_WINDOW_PARITY").unwrap_or_default()
    } else {
        "native-zoom".to_owned()
    };
    let native_zoom_smoke = smoke == Some(WindowSmoke::Zoom) && window_parity == "native-zoom";
    let menu_smoke = smoke == Some(WindowSmoke::Zoom) && window_parity == "menus";
    let (smoke_marker, smoke_script, smoke_success) = match (smoke, terminal_fixture) {
        (Some(WindowSmoke::Fork), _) => {
            let script = match env::var_os("HYDRA_DESKTOP_FORK_SMOKE_SCRIPT") {
                None => include_str!("fork_workspace_smoke.js").to_owned(),
                Some(path) => {
                    #[cfg(not(feature = "rust-host"))]
                    {
                        let _ = path;
                        return Err(io::Error::new(io::ErrorKind::Unsupported,
                            "the Fork smoke script override requires rust-host").into());
                    }
                    #[cfg(feature = "rust-host")]
                    {
                        let path = PathBuf::from(path);
                        if !path.is_absolute() || path.file_name().is_none() {
                            return Err(io::Error::new(io::ErrorKind::InvalidInput,
                                "the Fork smoke script must be an absolute file path").into());
                        }
                        let parent = path.parent().expect("absolute file has a parent");
                        let snapshot = files::WorkspaceFiles::open(parent.to_path_buf())?
                            .snapshot(&path, 256 * 1024)?
                            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the Fork smoke script is missing"))?;
                        String::from_utf8(snapshot.bytes).map_err(|_| io::Error::new(
                            io::ErrorKind::InvalidData, "the Fork smoke script must be UTF-8"))?
                    }
                }
            };
            ("fork-smoke", format!("{script}({}, {});",
                serde_json::to_string(&env::var("HYDRA_DESKTOP_FORK_FIXTURE")?)?, cfg!(windows),
            ), "native fork selected an independent checkout in Files, Terminal and Review")
        }
        (Some(WindowSmoke::Files), _) => ("files-smoke", format!(
                "{}({}, {}, {}, {}, {});",
                include_str!("files_workspace_smoke.js"),
                serde_json::to_string(&env::var("HYDRA_DESKTOP_FILES_FIXTURE")?)?,
                include_str!("../tests/snapshots/files-operations.expected.json"),
                file_mouse_smoke.is_some(),
                env::var("HYDRA_DESKTOP_FILES_REAL_SYSTEM").as_deref() == Ok("1"),
                cfg!(target_os = "linux"),
            ), "workspace file operations match the Electron snapshot"),
        (Some(WindowSmoke::Terminal), Some(root)) => {
            let reopening = env::var("HYDRA_DESKTOP_WORKSPACE_REOPEN").as_deref() == Ok("reopen");
            let workspace_only = env::var("HYDRA_DESKTOP_WORKSPACE_ONLY").as_deref() == Ok("1");
            let success = if reopening {
                if workspace_only { "workspace, session and global instructions survived restart" }
                else { "workspace and task root survived restart" }
            } else if workspace_only {
                "selected, switched and created workspaces while keeping Settings global"
            } else {
                "terminal workspaces match the Electron snapshot"
            };
            let script = if workspace_only { format!("{}({}, {:?}, {reopening});",
                include_str!("workspace_smoke.js"), serde_json::to_string(&root)?, std::path::MAIN_SEPARATOR_STR,
            ) } else { format!(
                "{}({}, {}, {reopening}, {workspace_pointer_smoke});",
                include_str!("terminal_workspace_smoke.js"),
                serde_json::to_string(&root)?,
                include_str!("../tests/snapshots/terminal-workspaces.expected.json"),
            ) };
            ("terminal-smoke", script, success)
        }
        (Some(WindowSmoke::Terminal), None) => ("terminal-smoke", format!("{}({}, {}, {});",
            include_str!("terminal_smoke.js"), cfg!(windows), cfg!(any(windows, target_os = "macos")),
            include_str!("../tests/snapshots/terminal-lifecycle.expected.json")),
            "native terminal shell selection, restart and startup preferences WebView checks passed"),
        (Some(WindowSmoke::General), _) => {
            let reopening = env::var("HYDRA_DESKTOP_GENERAL_REOPEN").as_deref() == Ok("reopen");
            ("general-smoke", format!("{}({}, {reopening});",
                include_str!("general_settings_smoke.js"),
                serde_json::to_string(&env::var("HYDRA_DESKTOP_GENERAL_FIXTURE")?)?,
            ), "General settings survived restart")
        }
        (Some(WindowSmoke::Appearance), _) => {
            let reopening = env::var("HYDRA_DESKTOP_APPEARANCE_PHASE").as_deref() == Ok("reopen");
            ("appearance-smoke", format!("{}({reopening}, false);", include_str!("appearance_smoke.js")),
                if reopening { "saved Appearance restored in the native window and WebView" }
                else { "Appearance applied to the native window, WebView and session pop-out" })
        }
        (Some(WindowSmoke::Notifications), _) => ("notifications-smoke", include_str!("notifications_smoke.js").to_owned(), ""),
        (Some(WindowSmoke::Hotkeys), _) => {
            let reopening = env::var("HYDRA_DESKTOP_HOTKEY_REOPEN").as_deref() == Ok("reopen");
            let trigger = if hotkey_registration_smoke {
                if cfg!(target_os = "macos") { "Alt+Shift+Command+F8" } else { "Ctrl+Alt+Shift+F8" }.to_owned()
            } else {
                env::var("HYDRA_DESKTOP_HOTKEY_TRIGGER")?
            };
            ("hotkeys-smoke", format!("{}({}, {}, {reopening});",
                include_str!("hotkeys_smoke.js"),
                serde_json::to_string(&hotkey_fixture)?,
                serde_json::to_string(&trigger)?,
            ), if hotkey_registration_smoke { "native global shortcut registration and release passed" }
                else { "hotkey preferences survived restart" })
        }
        (Some(WindowSmoke::Zoom), _) => ("zoom-smoke", format!("{}({}, {}, {});",
            include_str!("zoom_smoke.js"),
            serde_json::to_string(include_str!("../tests/snapshots/zoom-shortcuts.expected.md"))?,
            serde_json::to_string(&window_parity)?,
            cfg!(target_os = "linux"),
        ), if menu_smoke { "native Edit and View menu actions passed" }
            else if native_zoom_smoke { "native window zoom and reset match the Electron snapshot" }
            else { "native zoom and Review layout match the Electron snapshot" }),
        (Some(WindowSmoke::NativePicker), _) => ("picker-smoke", format!("{}({});",
            include_str!("native_picker_smoke.js"),
            serde_json::to_string(&env::var("HYDRA_DESKTOP_PICKER_FIXTURE")?)?,
        ), "native directory picker selected a workspace and handled cancellation"),
        #[cfg(target_os = "linux")]
        (Some(WindowSmoke::Browser), _) => {
            let reopening = env::var("HYDRA_DESKTOP_BROWSER_REOPEN").as_deref() == Ok("1");
            let audio = env::var("HYDRA_DESKTOP_BROWSER_AUDIO").as_deref() == Ok("1");
            let tab_menu = env::var("HYDRA_DESKTOP_BROWSER_TAB_MENU").as_deref() == Ok("1");
            let success = if tab_menu { "native Browser tab and website menus targeted the expected tabs" }
                else if reopening { "native Browser cookie survived restart" }
                else { "native Browser navigated, switched and closed isolated tabs" };
            ("browser-smoke", format!("{}({}, {reopening}, {audio}, {tab_menu});",
                include_str!("browser_smoke.js"),
                serde_json::to_string(&env::var("HYDRA_DESKTOP_BROWSER_FIXTURE")?)?,
            ), success)
        }
        #[cfg(any(windows, target_os = "macos"))]
        (Some(WindowSmoke::Browser), _) => ("browser-platform-smoke", format!("{}({}, {}, {}, {}, {}, {});",
            if env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("cef-agent") {
                include_str!("browser_cef_smoke.js")
            } else {
                include_str!("browser_platform_smoke.js")
            },
            serde_json::to_string(browser_platform::fixture_url()?.as_str())?,
            serde_json::to_string(&env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").unwrap_or_default())?,
            node_cli.is_none(),
            env::var("HYDRA_DESKTOP_BROWSER_SMOKE_HIDDEN").as_deref() == Ok("1"),
            serde_json::to_string(&env::var("HYDRA_DESKTOP_BROWSER_FIXTURE_WORKSPACE").ok())?,
            cfg!(target_os = "macos"),
        ), "native Browser pane navigated isolated tabs"),
        #[cfg(windows)]
        (Some(WindowSmoke::SharedTexture), _) => ("texture-smoke", include_str!("shared_texture_smoke.js").to_owned(), ""),
        _ => ("", String::new(), ""),
    };
    let context = tauri::generate_context!();
    #[cfg(windows)]
    if let Err(error) = windows_identity::set_process_identity(&context.config().identifier) {
        eprintln!("hydra desktop: Windows could not set the application identity: {error}");
    }
    let app = tauri::Builder::default()
        .manage(chrome::WindowZoom::default())
        .menu(chrome::menu)
        .on_menu_event(chrome::handle_view_action)
        .invoke_handler(tauri::generate_handler![
            terminal_ipc::terminal_start, terminal_ipc::terminal_read, terminal_ipc::terminal_write,
            terminal_ipc::terminal_resize, terminal_ipc::terminal_stop, terminal_ipc::terminal_list,
            files_ipc::files_operation,
            #[cfg(windows)]
            shared_texture::shared_texture_event,
            native_preferences::native_preferences,
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            notifications::native_notify,
            #[cfg(target_os = "linux")]
            browser::native_browser,
            #[cfg(any(windows, target_os = "macos"))]
            browser_platform::native_browser,
            session_windows::open_session_window,
            sign_in::open_system_link,
            #[cfg(any(windows, target_os = "macos"))]
            workspace_picker::pick_workspace_directory,
            #[cfg(windows)]
            environment_ipc::desktop_environment,
            #[cfg(windows)]
            chrome::main_window_chrome,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if let Some(webview) = window.get_webview_window(window.label()) {
                    if native_preferences::confirm_close(&webview, false) {
                        api.prevent_close();
                    }
                }
            }
            if matches!(event, tauri::WindowEvent::Destroyed) {
                #[cfg(windows)]
                if window.label() == "main" {
                    shared_texture::disconnect();
                }
                native_preferences::clear_prompt(window, window.label());
                popout_hotkey::close_window(window.app_handle(), window.label());
                #[cfg(target_os = "linux")]
                browser::forget_window(window.label());
                #[cfg(any(windows, target_os = "macos"))]
                browser_platform::forget_window(window.label());
                chrome::forget_zoom(window);
                terminal_ipc::close_window(window, window.label());
            }
        })
        .setup(move |app| {
            #[cfg(windows)]
            if let Some(wsl) = wsl {
                app.manage(wsl);
            }
            #[cfg(windows)]
            if let Some(environment) = environment {
                environment_ipc::initialize(app, &origin, environment)?;
            }
            terminal_ipc::initialize(app, origin.clone(), launch_dir)?;
            files_ipc::initialize(app, &origin, node_cli)?;
            native_preferences::initialize(app, &origin)?;
            #[cfg(target_os = "macos")]
            if let Err(error) = macos_quit::install(app.handle(), smoke == Some(WindowSmoke::Load)) {
                if smoke == Some(WindowSmoke::Load) {
                    return Err(error.into());
                }
                eprintln!("hydra desktop: {error}");
            }
            session_windows::initialize(app, &url, smoke == Some(WindowSmoke::General),
                smoke == Some(WindowSmoke::Browser), smoke == Some(WindowSmoke::Appearance),
                smoke == Some(WindowSmoke::Session),
                native_home.clone())?;
            popout_hotkey::initialize(app.handle());
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            notifications::initialize(app.handle())?;
            #[cfg(target_os = "linux")]
            browser::initialize(app.handle(), &origin, smoke == Some(WindowSmoke::Browser)
                && env::var("HYDRA_DESKTOP_BROWSER_REOPEN").as_deref() == Ok("1"), native_home.as_deref())?;
            #[cfg(any(windows, target_os = "macos"))]
            if (cfg!(windows) && (smoke.is_none() || (native_home.is_some() && smoke == Some(WindowSmoke::Fork))))
                || smoke == Some(WindowSmoke::Browser)
            {
                browser_platform::initialize(app.handle(), &url, cfg!(target_os = "macos")
                    || (smoke == Some(WindowSmoke::Browser) && env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() == Ok("cef-agent")),
                    native_home.as_deref())?;
            }
            #[cfg(windows)]
            let texture_bridge = native_home.is_some() && browser_port.is_some();
            #[cfg(windows)]
            if let Some(port) = browser_port {
                if texture_bridge {
                    shared_texture::initialize(app, &origin, port.replies.clone(), smoke == Some(WindowSmoke::SharedTexture))?;
                }
                browser_platform::control::install(app.handle(), port);
            }
            terminal_ipc::open_window(app, "main")?;
            let popup_app = app.handle().clone();
            let popup_root = url.clone();
            let session_bridge = session_windows::bridge(app.handle(), &url);
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .devtools(false)
                .initialization_script(terminal_ipc::bridge(&origin))
                .initialization_script(session_bridge)
                .visible(smoke.is_none() || visible_fixture)
                .title("Hydra Harness")
                .inner_size(1200.0, 800.0)
                .on_navigation(move |destination| {
                    let allowed = destination.origin() == allowed_origin;
                    #[cfg(windows)]
                    if allowed && texture_bridge {
                        shared_texture::disconnect();
                    }
                    allowed
                })
                .on_new_window(move |url, features| {
                    session_windows::route(&popup_app, &popup_root, url, features, smoke_popout)
                });
            builder = session_windows::use_webview_profile(app, builder);
            #[cfg(windows)]
            if texture_bridge {
                builder = builder.initialization_script(shared_texture::bridge(&origin));
            }
            #[cfg(windows)]
            if native_home.is_some() {
                builder = builder.initialization_script(chrome::windows_titlebar_bridge(app.handle(), &origin)?);
            }
            #[cfg(any(windows, target_os = "macos"))]
            if smoke == Some(WindowSmoke::Browser) {
                builder = builder.incognito(true);
                #[cfg(windows)]
                {
                    builder = builder.data_directory(browser_platform::fixture_home(native_home.as_deref())?.join("shell-fixture"));
                }
            }
            if menu_smoke && env::var("GDK_BACKEND").as_deref() == Ok("wayland") {
                builder = builder.fullscreen(true);
            }
            #[cfg(target_os = "linux")]
            if let Some(backend) = file_mouse_smoke.as_deref() {
                builder = builder.fullscreen(backend == "wayland")
                    .on_document_title_changed(files_ipc::files_smoke_event);
            }
            #[cfg(target_os = "linux")]
            if smoke == Some(WindowSmoke::Browser) {
                builder = builder.fullscreen(env::var("GDK_BACKEND").as_deref() == Ok("wayland"))
                    .on_document_title_changed(browser::smoke_title);
            }
            #[cfg(target_os = "linux")]
            if workspace_pointer_smoke {
                builder = builder.fullscreen(workspace_pointer_backend.as_deref() == Some("wayland"))
                    .on_document_title_changed(|window, title| {
                        use gtk::prelude::*;
                        let Some(points) = title.strip_prefix("hydra workspace click ") else { return };
                        let Some((x, y)) = points.split_once(',') else { return };
                        let (Ok(x), Ok(y)) = (x.parse::<i32>(), y.parse::<i32>()) else { return };
                        let owner = window.clone();
                        let _ = window.with_webview(move |webview| {
                            let point = owner.gtk_window().ok()
                                .and_then(|native| webview.inner().translate_coordinates(&native, x, y));
                            if let Some((x, y)) = point {
                                println!("hydra terminal-window smoke: click:{x},{y}");
                            }
                        });
                    });
            }
            if matches!(smoke, Some(WindowSmoke::Hotkeys | WindowSmoke::Zoom | WindowSmoke::NativePicker)) {
                builder = builder.on_document_title_changed(move |window, title| {
                    if smoke == Some(WindowSmoke::Zoom) {
                        if native_zoom_smoke {
                            if let Some(action) = title.strip_prefix("hydra native zoom ")
                                .filter(|action| matches!(*action, "zoom-in" | "zoom-out" | "zoom-reset"))
                            {
                                chrome::apply_zoom(&window, action);
                                return;
                            }
                        }
                        if let Some(geometry) = title.strip_prefix("hydra zoom geometry ") {
                            chrome::smoke_geometry(&window, geometry);
                            return;
                        }
                        #[cfg(target_os = "linux")]
                        if let Some(point) = title.strip_prefix("hydra zoom click ") {
                            chrome::smoke_click(&window, point);
                            return;
                        }
                    }
                    let mode = match smoke {
                        Some(WindowSmoke::Hotkeys) => "hotkeys",
                        Some(WindowSmoke::Zoom) => "zoom",
                        _ => "picker",
                    };
                    if let Some(stage) = title.strip_prefix(&format!("hydra {mode} smoke: ")) {
                        if stage.len() < 20 && stage.bytes().all(|byte|
                            byte.is_ascii_alphanumeric() || b"+=-".contains(&byte))
                        {
                            #[cfg(target_os = "linux")]
                            if mode == "zoom" && stage.starts_with("Menu") {
                                let index = if matches!(stage, "MenuBrowser" | "MenuFiles" | "MenuTerminal" | "MenuRightTerminal") {
                                    2
                                } else {
                                    1
                                };
                                chrome::smoke_menu(&window, mode, stage, index);
                                return;
                            }
                            println!("hydra {mode} smoke: {stage}");
                        }
                    }
                });
            }
            let apply_saved_preferences = !terminal_shell_smoke && !hotkey_registration_smoke
                && !(cfg!(target_os = "macos") && smoke == Some(WindowSmoke::Load));
            builder = builder.initialization_script(native_preferences::bridge(app.handle(), &origin, apply_saved_preferences))
                .initialization_script(files_ipc::bridge(&origin));
            #[cfg(target_os = "linux")]
            {
                builder = builder.initialization_script(browser::bridge(&origin));
            }
            #[cfg(any(windows, target_os = "macos"))]
            {
                builder = builder.initialization_script(browser_platform::bridge(app.handle(), &origin));
            }
            if smoke.is_some() {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(smoke_timeout));
                    eprintln!("hydra desktop rust: WebView smoke timed out");
                    handle.exit(1);
                });
                builder = builder.on_page_load(move |window, payload| {
                    if !smoke_script.is_empty() && payload.event() == PageLoadEvent::Finished
                        && payload.url().origin() == expected_page.origin()
                        && payload.url().path() == "/"
                    {
                        let result = payload.url().query_pairs()
                            .find_map(|(name, value)| (name == smoke_marker).then_some(value));
                        match result.as_deref() {
                            Some("ok") => {
                                if smoke == Some(WindowSmoke::Fork) {
                                    if let Some((_, proof)) = payload.url().query_pairs().find(|(name, _)| name == "proof") {
                                        println!("hydra fork smoke proof: {proof}");
                                    }
                                }
                                #[cfg(target_os = "linux")]
                                if smoke == Some(WindowSmoke::Hotkeys)
                                    && payload.url().query_pairs().any(|(name, _)| name == "opened")
                                {
                                    session_windows::verify_hotkey_smoke(window.app_handle(), payload.url());
                                    return;
                                }
                                println!("hydra desktop rust: {smoke_success}");
                                window.app_handle().exit(0);
                                return;
                            }
                            Some("error") => {
                                if smoke == Some(WindowSmoke::Fork) {
                                    if let Some((_, proof)) = payload.url().query_pairs().find(|(name, _)| name == "proof") {
                                        println!("hydra fork smoke proof: {proof}");
                                    }
                                }
                                let detail = payload.url().query_pairs()
                                    .find_map(|(name, value)| (name == "detail").then_some(value))
                                    .unwrap_or_default();
                                eprintln!("hydra desktop rust: WebView smoke failed {detail}");
                                window.app_handle().exit(1);
                                return;
                            }
                            Some("fixture") => {
                                if window.eval(&smoke_script).is_err() {
                                    window.app_handle().exit(1);
                                }
                                return;
                            }
                            #[cfg(target_os = "linux")]
                            Some("native-close") if smoke == Some(WindowSmoke::General) => {
                                let read = |name| payload.url().query_pairs().find_map(|(key, value)|
                                    (key == name).then(|| value.into_owned()));
                                if let (Some(id), Some(pid)) = (read("session"), read("terminal-pid").and_then(|pid| pid.parse::<u32>().ok())) {
                                    native_preferences::smoke_close(window.clone(), address, id, pid);
                                } else {
                                    window.app_handle().exit(1);
                                }
                                return;
                            }
                            #[cfg(target_os = "linux")]
                            Some("activate") if smoke == Some(WindowSmoke::Notifications) => {
                                if let Some((_, id)) = payload.url().query_pairs().find(|(key, _)| key == "session") {
                                    notifications::smoke_activation(window.app_handle().clone(), id.into_owned());
                                } else {
                                    window.app_handle().exit(1);
                                }
                                return;
                            }
                            _ => {}
                        }
                    }
                    if payload.event() == PageLoadEvent::Finished && payload.url() == &expected_page
                    {
                        if !smoke_script.is_empty() {
                            if window.eval(&smoke_script).is_err() {
                                window.app_handle().exit(1);
                            }
                        } else if smoke_popout {
                            if let Err(error) = window.eval("window.hydraOpenSessionWindow('session-desktop-popout-fixture')") {
                                eprintln!("hydra desktop rust: cannot request session smoke window: {error}");
                                window.app_handle().exit(1);
                            }
                        } else {
                            println!("hydra desktop rust: WebView finished loading {expected_page}");
                            #[cfg(target_os = "macos")]
                            macos_quit::smoke_quit(window.app_handle());
                            #[cfg(not(target_os = "macos"))]
                            window.app_handle().exit(0);
                        }
                    }
                });
            }
            if smoke == Some(WindowSmoke::Load) {
                chrome::verify_edit_menu(app.handle())?;
            }
            let _window = builder.build()?;
            #[cfg(target_os = "linux")]
            chrome::install_shortcuts(&_window)?;
            #[cfg(windows)]
            chrome::install_windows_shortcuts(&_window)?;
            Ok(())
        })
        .build(context)?;
    // Tauri's run() exits the process directly. Returning keeps Host RAII active.
    #[cfg(windows)]
    let watch_wsl = app.try_state::<wsl_host::Environment>().map(|_| {
        let handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            while handle.state::<wsl_host::Environment>().is_running() {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            eprintln!("hydra desktop rust: the WSL Host exited");
            handle.exit(1);
        })
    });
    let code = app.run_return(|_app, _event| {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        if matches!(_event, tauri::RunEvent::Exit) {
            #[cfg(windows)]
            shared_texture::disconnect();
            #[cfg(any(windows, target_os = "macos"))]
            browser_platform::close_all();
            notifications::close_all(_app);
        }
    });
    #[cfg(windows)]
    if let Some(watch) = watch_wsl {
        watch.abort();
    }
    #[cfg(target_os = "macos")]
    macos_quit::clear();
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("desktop event loop exited with {code}")).into())
    }
}

#[cfg(all(feature = "desktop", windows))]
fn run_environment(
    node: PathBuf,
    cli: PathBuf,
    explicit: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let cli = cli.canonicalize()?;
    let home = environment::hydra_home(env::var_os("HYDRA_HOME").as_deref(), env::home_dir)?;
    let store = std::sync::Arc::new(environment::Store::open(&home)?);
    let choice = explicit.map_or_else(|| store.boot_choice(), Ok)?;
    let (mut host, address, wsl, browser) = match environment::distro(&choice)? {
        Some(distro) => {
            let (host, address, wsl, port) = wsl_host::launch(std::ffi::OsStr::new(distro))
                .map_err(|error| io::Error::other(format!(
                    "Could not start WSL distribution {distro}: {error}. Use hydra desktop --native to recover the desktop settings."
                )))?;
            (host, address, Some(wsl), Some(port))
        }
        None => {
            let (host, address, port) = host::Host::launch_with_browser(&node, &cli)?;
            (host, address, None, Some(port))
        }
    };
    store.started(&choice)?;
    open_window(address, None, Some((node, cli)), None, wsl, Some(store.clone()), browser)?;
    let status = host.stop()?;
    if !status.success() {
        return Err(io::Error::other(format!("Hydra Host stopped with {status}")).into());
    }
    store.finished()?;
    Ok(())
}

fn window_smoke(mode: Option<&std::ffi::OsStr>) -> Option<WindowSmoke> {
    match mode.and_then(std::ffi::OsStr::to_str) {
        Some("--smoke-window") => Some(WindowSmoke::Load),
        Some("--smoke-shared-texture") if cfg!(windows) => Some(WindowSmoke::SharedTexture),
        Some("--smoke-session-window") => Some(WindowSmoke::Session),
        Some("--smoke-terminal-window") => Some(WindowSmoke::Terminal),
        Some("--smoke-files-window") => Some(WindowSmoke::Files),
        Some("--smoke-fork-window") => Some(WindowSmoke::Fork),
        Some("--smoke-general") if cfg!(target_os = "linux") => Some(WindowSmoke::General),
        Some("--smoke-appearance") => Some(WindowSmoke::Appearance),
        Some("--smoke-notifications") if cfg!(target_os = "linux") => Some(WindowSmoke::Notifications),
        Some("--smoke-hotkeys") => Some(WindowSmoke::Hotkeys),
        Some("--smoke-zoom") => Some(WindowSmoke::Zoom),
        Some("--smoke-picker") if cfg!(target_os = "linux") => Some(WindowSmoke::NativePicker),
        Some("--smoke-browser") if cfg!(any(windows, target_os = "macos", target_os = "linux")) => Some(WindowSmoke::Browser),
        _ => None,
    }
}

#[cfg(all(feature = "desktop", feature = "rust-host"))]
fn run_native_installation(
    installation: hydra_desktop_rust::native_installation::Installation,
    mode: Option<&std::ffi::OsStr>,
) -> Result<(), Box<dyn std::error::Error>> {
    let http_smoke = mode == Some(std::ffi::OsStr::new("--smoke"));
    let smoke = window_smoke(mode);
    if mode.is_some()
        && !http_smoke
        && smoke.is_none()
        && mode != Some(std::ffi::OsStr::new("--native"))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this option is unavailable in the native installation",
        ).into());
    }
    let configured = env::var_os("HYDRA_HOME");
    let profile = hydra_desktop_rust::native_installation::profile_home(
        configured.as_deref(), env::home_dir(),
    )?;
    let host::RustLaunch { mut host, address, #[cfg(windows)] browser } =
        host::Host::launch_rust(&installation.host, &installation.frontend, Some(&profile), smoke == Some(WindowSmoke::SharedTexture))?;
    if http_smoke {
        check_http(address)?;
    } else {
        open_window(address, smoke, None, Some(profile),
            #[cfg(windows)] None, #[cfg(windows)] None, #[cfg(windows)] browser)?;
    }
    if !host.stop()?.success() {
        return Err(io::Error::other("native Hydra Host shutdown failed").into());
    }
    if http_smoke {
        println!("hydra desktop rust: native Host HTTP 200 and clean shutdown");
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mode = args.next();
    #[cfg(all(windows, target_arch = "x86_64", feature = "desktop", feature = "rust-host"))]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--cef-worker-supervisor")) {
        let code = cef_worker_supervisor::run(&env::args_os().skip(1).collect::<Vec<_>>())?;
        if code != 0 {
            return Err(io::Error::other(format!("CEF worker supervisor exited with code {code}")).into());
        }
        return Ok(());
    }
    #[cfg(all(feature = "desktop", feature = "rust-host"))]
    if !matches!(mode.as_deref().and_then(std::ffi::OsStr::to_str),
        Some("--launch" | "--rust-host" | "--smoke-rust-host" | "--help")) {
        if let Some(installation) = hydra_desktop_rust::native_installation::load(&env::current_exe()?)? {
            if args.len() != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput, "unexpected native Desktop argument",
                ).into());
            }
            #[cfg(windows)]
            if mode.as_deref() == Some(std::ffi::OsStr::new("--install-shortcut")) {
                let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
                let [start, desktop] = windows_identity::install_native(&context.config().identifier)?;
                println!("Start Menu shortcut: {}", start.display());
                println!("Desktop shortcut: {}", desktop.display());
                return Ok(());
            }
            return run_native_installation(installation, mode.as_deref());
        }
    }
    #[cfg(not(all(feature = "desktop", feature = "rust-host")))]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--rust-host")) {
        return Err(io::Error::new(io::ErrorKind::Unsupported,
            "--rust-host requires the desktop and rust-host Cargo features").into());
    }
    #[cfg(all(feature = "desktop", feature = "rust-host"))]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--rust-host")) {
        let paths = args.by_ref().take(2).map(PathBuf::from).collect::<Vec<_>>();
        let [host, frontend] = paths.as_slice() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput, "expected --rust-host <host-executable> <frontend-dist-directory>",
            ).into());
        };
        let smoke = match args.next() {
            None => None,
            #[cfg(windows)]
            Some(flag) if flag == "--smoke-browser" && args.len() == 0 => Some(WindowSmoke::Browser),
            #[cfg(windows)]
            Some(flag) if flag == "--smoke-shared-texture" && args.len() == 0 => Some(WindowSmoke::SharedTexture),
            Some(_) => return Err(io::Error::new(io::ErrorKind::InvalidInput, "unexpected Rust Desktop argument").into()),
        };
        let profile = env::var_os("HYDRA_HOME").map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected an explicit absolute HYDRA_HOME directory"))?;
        let host::RustLaunch { mut host, address, #[cfg(windows)] browser } =
            host::Host::launch_rust(host, frontend, Some(&profile), smoke == Some(WindowSmoke::SharedTexture))?;
        open_window(address, smoke, None, Some(profile),
            #[cfg(windows)] None, #[cfg(windows)] None, #[cfg(windows)] browser)?;
        if !host.stop()?.success() {
            return Err(io::Error::other("native Hydra Host shutdown failed").into());
        }
        return Ok(());
    }
    #[cfg(feature = "rust-host")]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--smoke-rust-host")) {
        let paths: Vec<_> = args.map(PathBuf::from).collect();
        let [host_executable, frontend] = paths.as_slice() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected --smoke-rust-host <host-executable> <frontend-dist-directory>",
            ).into());
        };
        let host::RustLaunch { mut host, address, .. } = host::Host::launch_rust(host_executable, frontend, None, false)?;
        check_http(address)?;
        if !host.stop()?.success() {
            return Err(io::Error::other("native Hydra Host shutdown failed").into());
        }
        println!("hydra desktop rust: Rust Host served the Web entry and stopped cleanly");
        return Ok(());
    }
    #[cfg(all(feature = "desktop", windows))]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--smoke-wsl")) {
        let distro = args.next().filter(|_| args.len() == 0).ok_or_else(||
            io::Error::new(io::ErrorKind::InvalidInput, "expected --smoke-wsl <distro>"))?;
        wsl_host::smoke(&distro)?;
        return Ok(());
    }
    #[cfg(all(feature = "desktop", windows))]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--wsl")) {
        let distro = args.next().filter(|_| args.len() == 0).ok_or_else(||
            io::Error::new(io::ErrorKind::InvalidInput, "expected --wsl <distro>"))?;
        let distro = distro.to_str().ok_or_else(|| io::Error::other("Invalid WSL distribution name"))?;
        let value = format!("wsl:{distro}");
        environment::distro(&value)?;
        return run_environment(node_executable(), cli_entry(), Some(value));
    }
    #[cfg(all(feature = "desktop", windows))]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--native")) && args.len() == 0 {
        return run_environment(node_executable(), cli_entry(), Some(environment::NATIVE.into()));
    }
    #[cfg(all(feature = "desktop", windows))]
    if mode.as_deref() == Some(std::ffi::OsStr::new("--install-shortcut")) && args.len() == 0 {
        let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
        let [start, desktop] = windows_identity::install(&context.config().identifier, &node_executable(), &cli_entry())?;
        println!("Start Menu shortcut: {}", start.display());
        println!("Desktop shortcut: {}", desktop.display());
        return Ok(());
    }
    #[cfg(all(feature = "desktop", windows))]
    let shortcut = mode.as_deref() == Some(std::ffi::OsStr::new("--launch"));
    #[cfg(not(all(feature = "desktop", windows)))]
    let shortcut = false;
    let (node, cli) = if shortcut {
        let node = args.next().map(PathBuf::from);
        let cli = args.next().map(PathBuf::from);
        match (node, cli) {
            (Some(node), Some(cli)) if node.is_absolute() && cli.is_absolute() => (node, cli),
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput,
                "expected absolute Node and Hydra CLI paths in the shortcut").into()),
        }
    } else {
        (node_executable(), cli_entry())
    };
    if mode.as_deref() == Some(std::ffi::OsStr::new("--help")) {
        #[cfg(all(feature = "desktop", windows))]
        {
            println!("Run hydra desktop --install-shortcut to add Windows Desktop and Start Menu shortcuts.");
            println!("Run hydra desktop --wsl <distro> to open Desktop with a WSL Host.");
            println!("Run hydra desktop --native to open Desktop in the Windows environment for this launch.");
            println!("Run hydra desktop --smoke-wsl <distro> to test a WSL Host with a temporary profile.");
        }
        println!("Usage: hydra-desktop-rust [--smoke | --smoke-window | --smoke-session-window | --smoke-terminal-window | --smoke-files-window | --smoke-fork-window | --smoke-general | --smoke-appearance | --smoke-notifications | --smoke-hotkeys | --smoke-zoom | --smoke-picker | --smoke-browser]");
        #[cfg(all(feature = "desktop", feature = "rust-host"))]
        println!("Use --rust-host <host-executable> <frontend-dist-directory> to open a native Host with a dedicated HYDRA_HOME.");
        println!("Set HYDRA_DESKTOP_CLI_ENTRY to the built Hydra CLI, and HYDRA_DESKTOP_NODE to override Node.");
        return Ok(());
    }
    let smoke = mode.as_deref() == Some(std::ffi::OsStr::new("--smoke"));
    let window_smoke = window_smoke(mode.as_deref());
    if args.len() != 0 || (mode.is_some() && !smoke && !shortcut && window_smoke.is_none()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected --help or a --smoke mode",
        )
        .into());
    }
    #[cfg(not(feature = "desktop"))]
    if !smoke {
        return Err(io::Error::other("rebuild with --features desktop to open the GUI").into());
    }
    if !cli.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "Hydra CLI not built at {}; run pnpm build or set HYDRA_DESKTOP_CLI_ENTRY",
                cli.display()
            ),
        )
        .into());
    }
    #[cfg(all(feature = "desktop", windows))]
    if !smoke && window_smoke.is_none() {
        return run_environment(node, cli, None);
    }
    #[cfg(all(feature = "desktop", windows))]
    let (mut host, address, browser_port) = if window_smoke == Some(WindowSmoke::Browser) {
        let (host, address, port) = host::Host::launch_with_browser(&node, &cli)?;
        (host, address, Some(port))
    } else {
        let (host, address) = host::Host::launch(&node, &cli)?;
        (host, address, None)
    };
    #[cfg(not(all(feature = "desktop", windows)))]
    let (mut host, address) = host::Host::launch(&node, &cli)?;
    if smoke || window_smoke.is_some() {
        check_http(address)?;
    }
    if smoke {
        let status = host.stop()?;
        if !status.success() {
            return Err(io::Error::other(format!("Hydra Host stopped with {status}")).into());
        }
        println!("hydra desktop rust: HTTP 200 and clean shutdown (http://{address})");
        return Ok(());
    }
    #[cfg(feature = "desktop")]
    {
        open_window(address, window_smoke, Some((node, cli)), None, #[cfg(windows)] None, #[cfg(windows)] None,
            #[cfg(windows)] browser_port)?;
        let status = host.stop()?;
        if !status.success() {
            return Err(io::Error::other(format!("Hydra Host stopped with {status}")).into());
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    #[cfg(all(feature = "desktop", target_os = "linux"))]
    guard_wayland_menu();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hydra desktop rust: {error}");
            ExitCode::FAILURE
        }
    }
}
