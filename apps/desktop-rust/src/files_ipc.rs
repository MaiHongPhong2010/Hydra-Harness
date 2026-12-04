//! Workspace file commands for trusted Hydra WebViews.
use crate::{
    files::{normalize_lines, validate_text, WorkspaceFiles},
    files_request::Request,
    terminal_ipc::TerminalIpc,
};
use serde_json::{json, Value};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};
#[cfg(target_os = "linux")]
use tauri::Url;
use tauri::{Manager, State, WebviewWindow, Wry};

pub struct FilesIpc(Arc<Runtime>);

struct Runtime {
    node: PathBuf,
    formatter: PathBuf,
    mutations: tokio::sync::Mutex<()>,
}

#[cfg(any(windows, test))]
impl Request {
    fn map_paths(mut self, mut convert: impl FnMut(&Path) -> io::Result<PathBuf>) -> io::Result<Self> {
        match &mut self {
            Self::Root {} | Self::Search { .. } => {}
            Self::Create { parent_path, .. } => *parent_path = convert(parent_path)?,
            Self::Move { path, destination_directory } => {
                *path = convert(path)?;
                *destination_directory = convert(destination_directory)?;
            }
            Self::List { path } | Self::Read { path } | Self::Rename { path, .. }
            | Self::Delete { path } | Self::Save { path, .. } | Self::Format { path, .. }
            | Self::OpenSystem { path } | Self::Reveal { path } => *path = convert(path)?,
        }
        Ok(self)
    }
}

#[cfg(any(windows, test))]
fn map_wsl_result(distro: &str, root_only: bool, result: &mut Value) -> io::Result<()> {
    let convert = |path: &mut Value| -> io::Result<()> {
        let path_text = path.as_str().ok_or_else(|| io::Error::other("Invalid WSL Files response"))?;
        *path = Value::String(crate::wsl_share::linux_path(distro, path_text)?);
        Ok(())
    };
    if root_only {
        return convert(result);
    }
    let row_paths = |row: &mut Value| -> io::Result<()> {
        for key in ["path", "oldPath"] {
            if let Some(path) = row.get_mut(key) {
                convert(path)?;
            }
        }
        Ok(())
    };
    if let Value::Array(rows) = result {
        // Linux entries with names unavailable through the Windows share must not hide their siblings.
        rows.retain_mut(|row| row_paths(row).is_ok());
    } else {
        row_paths(result)?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn wsl_files_translate_paths_without_changing_file_content() {
    let distro = "Ubuntu Test";
    let folder = "/home/tiếng Việt";
    let raw = format!("{folder}/note.txt");
    let share = crate::wsl_share::windows_path(distro, &raw).unwrap();
    let convert = |path: &Path| crate::wsl_share::windows_path(distro, path.to_str().unwrap()).map(PathBuf::from);
    let request = Request::Move { path: raw.clone().into(), destination_directory: folder.into() };
    let Request::Move { path, destination_directory } = request.map_paths(convert).unwrap() else { unreachable!() };
    assert_eq!(path, PathBuf::from(&share));
    assert_eq!(destination_directory, PathBuf::from(crate::wsl_share::windows_path(distro, folder).unwrap()));
    let mut value = json!({ "path": share, "oldPath": share, "content": share });
    map_wsl_result(distro, false, &mut value).unwrap();
    assert_eq!(value, json!({ "path": raw, "oldPath": raw, "content": share }));
    let mut entries = json!([{"path": share}, {"path": format!(r"\\wsl.localhost\{distro}\home\a:b")}]);
    map_wsl_result(distro, false, &mut entries).unwrap();
    assert_eq!(entries, json!([{"path": raw}]));
    assert!(Request::Read { path: "/home/../other".into() }.map_paths(convert).is_err());
}

pub fn initialize(
    app: &impl Manager<Wry>,
    origin: &str,
    node: PathBuf,
    cli: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    app.add_capability(json!({
        "identifier": "hydra-files",
        "local": false,
        "remote": { "urls": [format!("{origin}/*")] },
        "webviews": ["main", "session-popout-*"],
        "permissions": ["allow-files-operation"],
    }).to_string())?;
    let cli = cli.canonicalize()?;
    let lib = cli.parent().ok_or_else(|| io::Error::other("CLI entry has no parent directory"))?;
    app.manage(FilesIpc(Arc::new(Runtime {
        node,
        formatter: lib.join("../config/desktop-format.mjs"),
        mutations: tokio::sync::Mutex::new(()),
    })));
    Ok(())
}

pub fn bridge(origin: &str) -> String {
    format!(
        "if (window.top === window && location.origin === {origin:?}) {{ {} }}",
        include_str!("files_bridge.js"),
    )
}

#[tauri::command]
pub async fn files_operation(
    window: WebviewWindow,
    host: State<'_, TerminalIpc>,
    state: State<'_, FilesIpc>,
    workspace_id: String,
    request: Request,
) -> Result<Value, String> {
    let check_window = || {
        if crate::session_windows::trusted(
            &window, crate::session_windows::host_url(window.app_handle()),
        ) {
            Ok(())
        } else {
            Err("files not available to this window".to_owned())
        }
    };
    check_window()?;
    let root = host.workspace_root(&workspace_id).await?;
    check_window()?;
    let runtime = Arc::clone(&state.0);
    #[cfg(windows)]
    if let Some(environment) = window.try_state::<crate::wsl_host::Environment>() {
        if let Some(helper) = wsl_file_worker(&request, environment.files_worker.clone())? {
            let _mutation = if request.mutates() { Some(runtime.mutations.lock().await) } else { None };
            check_window()?;
            return helper.execute(root, request).await.map_err(|error| error.to_string());
        }
    }
    #[cfg(windows)]
    let wsl = window.try_state::<crate::wsl_host::Environment>().map(|state| state.distro.clone());
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        if let Some(distro) = wsl {
            let convert = |path: &Path| {
                let path = path.to_str().ok_or_else(|| io::Error::other("Invalid Linux path"))?;
                crate::wsl_share::windows_path(&distro, path).map(PathBuf::from)
            };
            let root_only = matches!(request, Request::Root {});
            let mut result = runtime.execute(convert(&root)?, request.map_paths(convert)?)?;
            map_wsl_result(&distro, root_only, &mut result)?;
            return Ok(result);
        }
        runtime.execute(root, request)
    })
        .await.map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[cfg(windows)]
fn wsl_file_worker(request: &Request, helper: Option<crate::wsl_files::Helper>) -> Result<Option<crate::wsl_files::Helper>, String> {
    if matches!(request, Request::Format { .. } | Request::OpenSystem { .. } | Request::Reveal { .. }) {
        return Ok(None);
    }
    if helper.is_none() && request.mutates() {
        return Err("Changing WSL Files requires the Linux helper. Set HYDRA_DESKTOP_WSL_FILES_WORKER in the Desktop environment to its absolute Linux path, then restart Hydra.".into());
    }
    Ok(helper)
}

#[cfg(all(windows, test))]
#[test]
fn wsl_files_allow_shared_reads_and_require_the_worker_for_saves() {
    let path = PathBuf::from("/home/hydra/fixture.txt");
    assert!(matches!(wsl_file_worker(&Request::Root {}, None), Ok(None)));
    assert!(matches!(wsl_file_worker(&Request::Read { path: path.clone() }, None), Ok(None)));
    let save = Request::Save { path, content: String::new(), expected_version: "fixture".into() };
    assert!(wsl_file_worker(&save, None).is_err());
}

impl Runtime {
    fn execute(&self, root: PathBuf, request: Request) -> io::Result<Value> {
        let _mutation = if request.mutates() {
            Some(self.mutations.blocking_lock())
        } else {
            None
        };
        let files = WorkspaceFiles::open(root)?;
        let result = match request {
            Request::Format { path, content } => {
                validate_text(&content)?;
                files.read(&path)?;
                serde_json::to_value(self.format(&path, &content)?)
            }
            Request::OpenSystem { path } => {
                files.check_system_path(&path)?;
                open_system(&path)?;
                Ok(Value::Null)
            }
            Request::Reveal { path } => {
                files.check_system_path(&path)?;
                reveal(&path, &files.root)?;
                Ok(Value::Bool(true))
            }
            request => return request.execute(&files),
        };
        result.map_err(io::Error::other)
    }

    fn format(&self, path: &Path, content: &str) -> io::Result<String> {
        let mut child = formatter_command(&self.node)
            .arg(&self.formatter)
            .arg(path)
            .spawn()?;
        let written = child.stdin.take().expect("piped stdin").write_all(content.as_bytes());
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!("could not format file: {}", String::from_utf8_lossy(&output.stderr))));
        }
        written?;
        let text = String::from_utf8(output.stdout).map_err(io::Error::other)?;
        let text = normalize_lines(&text);
        validate_text(&text)?;
        Ok(text)
    }
}

fn formatter_command(node: &Path) -> Command {
    let mut command = Command::new(node);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.env_remove("NODE_OPTIONS")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

#[cfg(all(windows, test))]
#[test]
fn formatter_keeps_pipes_without_a_windows_console() {
    let mut child = formatter_command(&std::env::current_exe().unwrap())
        .args(["--exact", "files_ipc::formatter_console_probe", "--ignored", "--nocapture"])
        .env("HYDRA_FORMATTER_CONSOLE_PROBE", "1")
        .spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"formatter input").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("formatter stdout"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("formatter stderr"));
}

#[cfg(all(windows, test))]
#[test]
#[ignore = "child process for formatter_keeps_pipes_without_a_windows_console"]
fn formatter_console_probe() {
    use std::io::Read;
    #[link(name = "kernel32")]
    extern "system" { fn GetConsoleWindow() -> *mut std::ffi::c_void; }
    assert_eq!(std::env::var("HYDRA_FORMATTER_CONSOLE_PROBE").as_deref(), Ok("1"));
    assert!(unsafe { GetConsoleWindow().is_null() }, "formatter inherited or created a console");
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    assert_eq!(input, "formatter input");
    println!("formatter stdout");
    eprintln!("formatter stderr");
}

#[cfg(unix)]
fn quiet_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

#[cfg(unix)]
pub(crate) fn open_system(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let opener = "xdg-open";
    #[cfg(target_os = "macos")]
    let opener = "/usr/bin/open";
    let status = quiet_command(opener).arg(path).status()?;
    if !status.success() {
        return Err(io::Error::other(format!("system opener exited with {status}")));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn open_system(path: &Path) -> io::Result<()> {
    crate::sign_in::open_system_target(path.as_os_str())
}

#[cfg(windows)]
fn reveal(path: &Path, _root: &Path) -> io::Result<()> {
    reveal_system(path)
}

#[cfg(windows)]
/// Select a file in Explorer without invoking its associated application.
pub(crate) fn reveal_system(path: &Path) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr::{null, null_mut}};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
    };

    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    crate::sign_in::with_windows_shell(|| {
        let mut item = null_mut();
        let status = unsafe { SHParseDisplayName(wide.as_ptr(), null_mut(), &mut item, 0, null_mut()) };
        if status < 0 || item.is_null() {
            return Err(io::Error::other(format!("Explorer could not locate the file ({status:#x})")));
        }
        // A single complete item ID selects the item in its parent.
        let status = unsafe {
            let result = SHOpenFolderAndSelectItems(item, 0, null(), 0);
            CoTaskMemFree(item.cast());
            result
        };
        if status < 0 {
            return Err(io::Error::other(format!("Explorer could not select the file ({status:#x})")));
        }
        Ok(())
    })
}

#[cfg(target_os = "macos")]
fn reveal(path: &Path, _root: &Path) -> io::Result<()> {
    let status = quiet_command("/usr/bin/open").arg("-R").arg(path).status()?;
    if !status.success() {
        return Err(io::Error::other(format!("Finder reveal exited with {status}")));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn reveal(path: &Path, root: &Path) -> io::Result<()> {
    let url = Url::from_file_path(path).map_err(|_| io::Error::other("cannot represent file path as a URL"))?;
    let uris = json!([url.as_str()]).to_string();
    let result = quiet_command("gdbus").args([
        "call", "--session", "--timeout", "3", "--dest", "org.freedesktop.FileManager1",
        "--object-path", "/org/freedesktop/FileManager1", "--method", "org.freedesktop.FileManager1.ShowItems",
    ]).arg(uris).arg("").status();
    if result.is_ok_and(|status| status.success()) {
        return Ok(());
    }
    open_system(if path == root { root } else { path.parent().unwrap_or(root) })
}

#[cfg(target_os = "linux")]
pub(crate) fn files_smoke_event(window: WebviewWindow, title: String) {
    use gtk::prelude::*;
    let Some(stage) = title.strip_prefix("hydra files smoke ") else { return };
    if matches!(stage, "open" | "reveal") {
        println!("hydra files-window smoke: {stage}");
        return;
    }
    let Some(points) = stage.strip_prefix("drag ") else { return };
    let Ok(points) = points.split(',').map(str::parse::<i32>).collect::<Result<Vec<_>, _>>() else { return };
    let [start_x, start_y, end_x, end_y] = points.as_slice() else { return };
    let (start_x, start_y, end_x, end_y) = (*start_x, *start_y, *end_x, *end_y);
    let caller = window.clone();
    if let Err(error) = window.with_webview(move |webview| {
        let offset = caller.gtk_window().ok()
            .and_then(|native| webview.inner().translate_coordinates(&native, 0, 0));
        if let Some((x, y)) = offset {
            println!("hydra files-window smoke: drag:{},{},{},{}", start_x + x, start_y + y, end_x + x, end_y + y);
        }
    }) {
        eprintln!("hydra desktop: cannot report the Files drag coordinates: {error}");
    }
}
