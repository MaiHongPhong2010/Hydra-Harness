//! Host-owned directory interactions and native desktop handoffs.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    cmp::Ordering as Compare,
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::{oneshot, watch, Mutex},
    task::JoinSet,
};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Auto,
    Native,
    Browse,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub kind: Kind,
    pub max_entries: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            kind: Kind::Auto,
            max_entries: 1000,
        }
    }
}
impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value.clone())
            .map_err(|_| io::Error::other("Invalid host-actions configuration."))?;
        if config.max_entries == 0 || config.max_entries.checked_add(1).is_none() {
            return Err(io::Error::other(
                "host-actions.maxEntries must be a positive supported integer.",
            ));
        }
        Ok(config)
    }
}
pub fn defaults() -> Value {
    json!(Config::default())
}
pub fn schema() -> Value {
    json!({"kind":{"type":"string","enum":["auto","native","browse"]},"maxEntries":{"type":"number","min":1,"step":1}})
}
pub fn validate(value: &Value) -> io::Result<()> {
    Config::parse(value).map(|_| ())
}

struct Shared {
    kind: Kind,
    home: PathBuf,
    max_entries: usize,
    can_open: bool,
    closed: AtomicBool,
    stop: watch::Sender<bool>,
    tasks: Mutex<JoinSet<()>>,
}

/// One boot-time capability; request drops cancel work retained by the Host until it settles.
#[derive(Clone)]
pub struct HostActions {
    shared: Arc<Shared>,
}
impl HostActions {
    pub fn new(bind_host: &str, home: PathBuf, config: Config) -> io::Result<Self> {
        if !fully_qualified(&home)
            || config.max_entries == 0
            || config.max_entries.checked_add(1).is_none()
        {
            return Err(io::Error::other(
                "Host actions require an absolute home and positive maxEntries.",
            ));
        }
        let kind = match config.kind {
            Kind::Auto => {
                if auto_native(bind_host) {
                    Kind::Native
                } else {
                    Kind::Browse
                }
            }
            kind => kind,
        };
        Ok(Self {
            shared: Arc::new(Shared {
                kind,
                home: normalize(&home),
                max_entries: config.max_entries,
                can_open: can_open_native(),
                closed: AtomicBool::new(false),
                stop: watch::channel(false).0,
                tasks: Mutex::new(JoinSet::new()),
            }),
        })
    }
    pub fn kind(&self) -> &'static str {
        match self.shared.kind {
            Kind::Native => "native",
            Kind::Browse => "browse",
            Kind::Auto => unreachable!("resolved at boot"),
        }
    }
    pub fn can_open_path(&self) -> bool {
        self.shared.can_open
    }

    pub async fn rpc(&self, method: &str, payload: &Value) -> Value {
        let work = match Work::parse(method, payload) {
            Ok(work) => work,
            Err(error) => return error,
        };
        let required = match &work {
            Work::Pick => Some("native"),
            Work::List(_) | Work::Create(_, _) => Some("browse"),
            Work::Open(_) | Work::Reveal(_) => None,
        };
        if required.is_some_and(|required| required != self.kind()) {
            return failure(
                "directory-picker-unavailable",
                format!(
                    "{method} needs the {} capability; the composed picker serves \"{}\"",
                    required.unwrap(),
                    self.kind()
                ),
                json!({"capability":self.kind()}),
            );
        }
        let mut tasks = self.shared.tasks.lock().await;
        if self.shared.closed.load(Ordering::Acquire) {
            return cancelled(work.label());
        }
        while tasks.try_join_next().is_some() {}
        let (reply, result) = oneshot::channel();
        let (stop, signal) = watch::channel(false);
        let _caller = Caller(stop.clone());
        let mut shutdown = self.shared.stop.subscribe();
        let shared = self.shared.clone();
        let label = work.label();
        tasks.spawn(async move {
            let operation = execute(&shared, work, &signal);
            tokio::pin!(operation);
            let value = tokio::select! {biased;
                _=wait_cancel(&mut shutdown)=>{stop.send_replace(true);operation.await},
                value=&mut operation=>value,
            };
            let _ = reply.send(value);
        });
        drop(tasks);
        result
            .await
            .unwrap_or_else(|_| failure("internal", format!("{label} did not complete"), json!({})))
    }

    /// Stop admission before cancelling and joining every retained native operation.
    pub async fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.stop.send_replace(true);
        let mut tasks = self.shared.tasks.lock().await;
        while let Some(result) = tasks.join_next().await {
            if result.is_err() {
                eprintln!("hydra: Host action task failed during shutdown");
            }
        }
    }
}
struct Caller(watch::Sender<bool>);
impl Drop for Caller {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

enum Work {
    Pick,
    List(Option<String>),
    Create(String, String),
    Open(String),
    Reveal(String),
}
impl Work {
    fn parse(method: &str, payload: &Value) -> Result<Self, Value> {
        let bad = || {
            failure(
                "bad-request",
                format!("invalid {method} payload"),
                json!({}),
            )
        };
        let object = payload.as_object().ok_or_else(bad)?;
        let valid = |keys: &[&str]| object.keys().all(|key| keys.contains(&key.as_str()));
        match method {
            "host.pickDirectory" if object.is_empty() => Ok(Self::Pick),
            "host.listDirectory" if valid(&["path"]) => Ok(Self::List(match object.get("path") {
                None => None,
                Some(Value::String(path)) => Some(path.clone()),
                _ => return Err(bad()),
            })),
            "host.createDirectory" if valid(&["path", "name"]) => {
                let path = object.get("path").and_then(Value::as_str).ok_or_else(bad)?;
                let name = object
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| valid_name(name))
                    .ok_or_else(bad)?;
                Ok(Self::Create(path.into(), name.into()))
            }
            "host.openPath" | "host.revealPath" if valid(&["path"]) => {
                let path = object
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                    .ok_or_else(bad)?
                    .into();
                Ok(if method == "host.revealPath" {
                    Self::Reveal(path)
                } else {
                    Self::Open(path)
                })
            }
            _ => Err(bad()),
        }
    }
    fn label(&self) -> &'static str {
        match self {
            Self::Pick => "directory picker",
            Self::List(_) => "directory listing",
            Self::Create(_, _) => "directory creation",
            Self::Open(_) => "path open",
            Self::Reveal(_) => "path reveal",
        }
    }
}
fn failure(code: &str, message: impl Into<String>, details: Value) -> Value {
    json!({"ok":false,"error":{"code":code,"message":message.into(),"details":details}})
}
fn cancelled(label: &str) -> Value {
    failure("cancelled", format!("{label} was aborted"), json!({}))
}
fn directory_error(code: &str, path: &Path, error: impl std::fmt::Display) -> Value {
    failure(
        code,
        error.to_string(),
        json!({"path":path.to_string_lossy()}),
    )
}
fn check_cancel(signal: &watch::Receiver<bool>) -> io::Result<()> {
    if *signal.borrow() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Host action aborted",
        ))
    } else {
        Ok(())
    }
}
async fn wait_cancel(signal: &mut watch::Receiver<bool>) {
    loop {
        if *signal.borrow() {
            return;
        }
        if signal.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
fn present(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|value| !value.is_empty())
}
fn blank(value: &str) -> bool {
    value.chars().all(|ch|matches!(ch,'\u{0009}'..='\u{000d}'|'\u{0020}'|'\u{00a0}'|'\u{1680}'|'\u{2000}'..='\u{200a}'|'\u{2028}'|'\u{2029}'|'\u{202f}'|'\u{205f}'|'\u{3000}'|'\u{feff}'))
}
fn valid_name(name: &str) -> bool {
    !blank(name) && name != "." && name != ".." && !name.contains(['/', '\\'])
}
fn fully_qualified(path: &Path) -> bool {
    path.is_absolute()
}
fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}
fn auto_native(bind: &str) -> bool {
    if bind != "127.0.0.1" || present("SSH_CONNECTION") || present("SSH_TTY") {
        return false;
    }
    if cfg!(any(windows, target_os = "macos")) {
        return true;
    }
    cfg!(target_os = "linux")
        && std::env::var("HYDRA_RUST_DESKTOP_WSL").as_deref() != Ok("1")
        && (present("DISPLAY") || present("WAYLAND_DISPLAY"))
        && linux_chooser()
}
fn linux_chooser() -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths)
        .filter(|path| !path.as_os_str().is_empty())
        .any(|path| {
            ["zenity", "kdialog"].into_iter().any(|name| {
                let file = path.join(name);
                let Ok(metadata) = fs::metadata(&file) else {
                    return false;
                };
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                {
                    metadata.is_file()
                }
            })
        })
}
fn wsl() -> bool {
    cfg!(target_os = "linux")
        && (present("WSL_DISTRO_NAME")
            || present("WSL_INTEROP")
            || fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|value| value.to_ascii_lowercase().contains("microsoft")))
}
fn can_open_native() -> bool {
    cfg!(any(windows, target_os = "macos"))
        || cfg!(target_os = "linux") && (wsl() || present("DISPLAY") || present("WAYLAND_DISPLAY"))
}

async fn execute(shared: &Shared, work: Work, signal: &watch::Receiver<bool>) -> Value {
    let label = work.label();
    if check_cancel(signal).is_err() {
        return cancelled(label);
    }
    let result = match work {
        Work::List(path) => {
            let home = shared.home.clone();
            let max = shared.max_entries;
            let cancel = signal.clone();
            tokio::task::spawn_blocking(move || listing(&home, path.as_deref(), max, &cancel))
                .await
                .unwrap_or_else(|_| {
                    failure("internal", "directory listing did not complete", json!({}))
                })
        }
        Work::Create(path, name) => {
            tokio::task::spawn_blocking(move || create_directory(&path, &name))
                .await
                .unwrap_or_else(|_| {
                    failure("internal", "directory creation did not complete", json!({}))
                })
        }
        Work::Pick => match pick(signal).await {
            Ok(path) => json!({"ok":true,"value":{"path":path}}),
            Err(error) => failure(
                "internal",
                format!("directory picker failed: {error}"),
                json!({}),
            ),
        },
        Work::Open(path) => match open_path(&path, signal).await {
            Ok(()) => json!({"ok":true,"value":{"opened":true}}),
            Err(error) => failure("internal", format!("path open failed: {error}"), json!({})),
        },
        Work::Reveal(path) => match reveal_path(&path, signal).await {
            Ok(()) => json!({"ok":true,"value":{"opened":true}}),
            Err(error) => failure(
                "internal",
                format!("path reveal failed: {error}"),
                json!({}),
            ),
        },
    };
    if *signal.borrow() {
        cancelled(label)
    } else {
        result
    }
}

#[derive(Clone)]
struct Candidate {
    name: String,
    path: PathBuf,
    symlink: bool,
}

/// Windows NLS follows the account locale; it is not byte-identical to Node's bundled ICU.
#[cfg(windows)]
fn compare_names(left: &str, right: &str) -> io::Result<Compare> {
    use windows_sys::Win32::Globalization::CompareStringEx;
    let left: Vec<u16> = left.encode_utf16().collect();
    let right: Vec<u16> = right.encode_utf16().collect();
    match unsafe {
        CompareStringEx(
            std::ptr::null(),
            0,
            left.as_ptr(),
            left.len() as i32,
            right.as_ptr(),
            right.len() as i32,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    } {
        1 => Ok(Compare::Less),
        2 => Ok(Compare::Equal),
        3 => Ok(Compare::Greater),
        _ => Err(io::Error::last_os_error()),
    }
}
/// The non-Windows Host uses stable Unicode ordering rather than an ambient process locale.
#[cfg(not(windows))]
fn compare_names(left: &str, right: &str) -> io::Result<Compare> {
    Ok(left.cmp(right))
}
fn insert(window: &mut Vec<Candidate>, candidate: Candidate, keep: usize) -> io::Result<bool> {
    if window.len() == keep
        && compare_names(&candidate.name, &window[keep - 1].name)? != Compare::Less
    {
        return Ok(true);
    }
    let mut lo = 0;
    let mut hi = window.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if compare_names(&candidate.name, &window[mid].name)? == Compare::Less {
            hi = mid
        } else {
            lo = mid + 1
        }
    }
    window.insert(lo, candidate);
    if window.len() > keep {
        window.pop();
        Ok(true)
    } else {
        Ok(false)
    }
}
fn listing(home: &Path, input: Option<&str>, max: usize, signal: &watch::Receiver<bool>) -> Value {
    if input.is_some_and(|path| !fully_qualified(Path::new(path))) {
        return directory_error(
            "directory-unreadable",
            Path::new(input.unwrap()),
            "not a fully qualified path",
        );
    }
    let target = normalize(input.map(Path::new).unwrap_or(home));
    let scan = || -> io::Result<Value> {
        check_cancel(signal)?;
        let mut window = Vec::new();
        let mut truncated = false;
        for entry in fs::read_dir(&target)? {
            check_cancel(signal)?;
            let entry = entry?;
            let kind = entry.file_type()?;
            if !kind.is_dir() && !kind.is_symlink() {
                continue;
            }
            truncated |= insert(
                &mut window,
                Candidate {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path: entry.path(),
                    symlink: kind.is_symlink(),
                },
                max + 1,
            )?;
        }
        let mut entries = Vec::new();
        for candidate in window {
            check_cancel(signal)?;
            if candidate.symlink
                && !fs::metadata(&candidate.path).is_ok_and(|metadata| metadata.is_dir())
            {
                continue;
            }
            check_cancel(signal)?;
            if entries.len() == max {
                truncated = true;
                break;
            }
            entries.push(json!({"name":candidate.name,"path":candidate.path.to_string_lossy(),"hidden":candidate.name.starts_with('.')}));
        }
        let mut crumbs = Vec::new();
        let mut current = target.as_path();
        loop {
            let name = current
                .file_name()
                .unwrap_or(current.as_os_str())
                .to_string_lossy();
            crumbs.push(json!({"name":name,"path":current.to_string_lossy(),"hidden":false}));
            match current.parent() {
                Some(parent) if parent != current => current = parent,
                _ => break,
            }
        }
        crumbs.reverse();
        Ok(
            json!({"ok":true,"value":{"path":target.to_string_lossy(),"home":home.to_string_lossy(),"crumbs":crumbs,"entries":entries,"truncated":truncated}}),
        )
    };
    scan().unwrap_or_else(|error| {
        directory_error(
            "directory-unreadable",
            &target,
            format!("cannot list {}: {error}", target.display()),
        )
    })
}
fn create_directory(parent: &str, name: &str) -> Value {
    let path = Path::new(parent);
    if !fully_qualified(path) {
        return directory_error(
            "directory-create-failed",
            path,
            "not a fully qualified parent path",
        );
    }
    let parent = normalize(path);
    let target = parent.join(name);
    if !valid_name(name) {
        return directory_error(
            "directory-create-failed",
            &target,
            "not a single path segment",
        );
    }
    match fs::create_dir(&target) {
        Ok(()) => json!({"ok":true,"value":{"path":target.to_string_lossy()}}),
        Err(error) => directory_error(
            if error.kind() == io::ErrorKind::AlreadyExists {
                "directory-exists"
            } else {
                "directory-create-failed"
            },
            &target,
            format!("cannot create {}: {error}", target.display()),
        ),
    }
}

const MAX_NATIVE_OUTPUT: usize = 256 * 1024;
struct NativeOutput {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}
fn scrub(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if ["KEY", "TOKEN", "SECRET", "PASSWORD"]
            .iter()
            .any(|word| name.contains(word))
        {
            command.env_remove(key);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}
async fn read_output(reader: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_NATIVE_OUTPUT + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_NATIVE_OUTPUT {
        return Err(io::Error::other(
            "native command exceeded its protocol output limit",
        ));
    }
    String::from_utf8(bytes).map_err(|_| io::Error::other("native command returned invalid UTF-8"))
}
async fn stop_child(child: &mut Child, picker: bool) {
    drop(child.stdin.take());
    if picker
        && matches!(
            tokio::time::timeout(Duration::from_millis(3200), child.wait()).await,
            Ok(Ok(_))
        )
    {
        return;
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}
async fn run(
    mut command: Command,
    signal: &watch::Receiver<bool>,
    picker: bool,
) -> io::Result<NativeOutput> {
    check_cancel(signal)?;
    scrub(&mut command);
    if picker {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut cancel = signal.clone();
    let result = {
        let work = async {
            let (stdout, stderr, status) =
                tokio::try_join!(read_output(stdout), read_output(stderr), child.wait())?;
            Ok::<_, io::Error>(NativeOutput {
                stdout,
                stderr,
                status,
            })
        };
        tokio::pin!(work);
        tokio::select! {biased;_=wait_cancel(&mut cancel)=>None,result=&mut work=>Some(result)}
    };
    match result {
        Some(Ok(output)) => {
            check_cancel(signal)?;
            Ok(output)
        }
        Some(Err(error)) => {
            stop_child(&mut child, false).await;
            Err(error)
        }
        None => {
            stop_child(&mut child, picker).await;
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "native action aborted",
            ))
        }
    }
}
fn command(program: impl AsRef<OsStr>, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command
}
#[cfg(not(windows))]
fn output_path(output: NativeOutput) -> io::Result<Option<String>> {
    if output.status.success() {
        let path = output.stdout.trim_end_matches(['\r', '\n']);
        Ok((!path.is_empty()).then(|| path.to_owned()))
    } else {
        Err(io::Error::other(format!(
            "native command exited with {}: {}",
            output.status, output.stderr
        )))
    }
}

async fn pick(signal: &watch::Receiver<bool>) -> io::Result<Option<String>> {
    #[cfg(windows)]
    {
        let output = run(
            command(std::env::current_exe()?, &["--internal-directory-picker"]),
            signal,
            true,
        )
        .await?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "native picker child failed: {}",
                output.stderr
            )));
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Result {
            path: Option<String>,
        }
        let result: Result = serde_json::from_str(&output.stdout)
            .map_err(|_| io::Error::other("native picker child returned invalid output"))?;
        return Ok(result.path);
    }
    #[cfg(target_os = "macos")]
    {
        let output=run(command("/usr/bin/osascript",&["-e","set selectedFolder to choose folder with prompt \"Select Workspace Directory\"","-e","POSIX path of selectedFolder"]),signal,false).await?;
        if output.status.code() == Some(1)
            && (output.stderr.contains("User canceled") || output.stderr.contains("-128"))
        {
            return Ok(None);
        }
        return output_path(output);
    }
    #[cfg(target_os = "linux")]
    {
        for (program, args) in [
            (
                "zenity",
                vec![
                    "--file-selection",
                    "--directory",
                    "--title=Select Workspace Directory",
                ],
            ),
            (
                "kdialog",
                vec![
                    "--getexistingdirectory",
                    ".",
                    "--title",
                    "Select Workspace Directory",
                ],
            ),
        ] {
            match run(command(program, &args), signal, false).await {
                Ok(output) if output.status.code() == Some(1) => return Ok(None),
                Ok(output) => return output_path(output),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        return Err(io::Error::other(
            "no supported native directory picker found (install zenity or kdialog)",
        ));
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = signal;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native directory picker is unsupported on this platform",
        ))
    }
}

#[cfg(not(windows))]
async fn require_success(command: Command, signal: &watch::Receiver<bool>) -> io::Result<()> {
    let output = run(command, signal, false).await?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "native opener exited with {}: {}",
            output.status, output.stderr
        )))
    }
}
async fn open_path(input: &str, signal: &watch::Receiver<bool>) -> io::Result<()> {
    check_cancel(signal)?;
    let path = Path::new(input);
    let path = if fully_qualified(path) {
        normalize(path)
    } else {
        normalize(&std::env::current_dir()?.join(path))
    };
    let target = path.clone();
    tokio::task::spawn_blocking(move || fs::metadata(target))
        .await
        .map_err(|_| io::Error::other("could not inspect the requested path"))??;
    check_cancel(signal)?;
    #[cfg(windows)]
    {
        return tokio::task::spawn_blocking(move || open_windows(&path))
            .await
            .map_err(|_| io::Error::other("native opener did not complete"))?;
    }
    #[cfg(not(windows))]
    {
        let text = path
            .to_str()
            .ok_or_else(|| io::Error::other("native path is not UTF-8"))?;
        #[cfg(target_os = "macos")]
        {
            if browser_document(&path) {
                if let Ok(output) = run(
                    command(
                        "/usr/bin/defaults",
                        &[
                            "read",
                            "com.apple.LaunchServices/com.apple.launchservices.secure",
                        ],
                    ),
                    signal,
                    false,
                )
                .await
                {
                    check_cancel(signal)?;
                    if output.status.success() {
                        if let Some(bundle) = mac_browser(&output.stdout) {
                            return require_success(
                                command("/usr/bin/open", &["-b", &bundle, text]),
                                signal,
                            )
                            .await;
                        }
                    }
                }
            }
            return require_success(command("/usr/bin/open", &[text]), signal).await;
        }
        #[cfg(target_os = "linux")]
        {
            if wsl() {
                let translated = run(command("wslpath", &["-w", text]), signal, false).await?;
                let target = output_path(translated)?
                    .ok_or_else(|| io::Error::other("wslpath returned no Windows path"))?;
                let script = format!("Invoke-Item -LiteralPath '{}'", target.replace('\'', "''"));
                return require_success(
                    command(
                        "powershell.exe",
                        &["-NoProfile", "-NonInteractive", "-Command", &script],
                    ),
                    signal,
                )
                .await;
            }
            if browser_document(&path) {
                if let Some(browser) = std::env::var_os("BROWSER").filter(|value| !value.is_empty())
                {
                    return require_success(command(browser, &[text]), signal).await;
                }
            }
            return require_success(command("xdg-open", &[text]), signal).await;
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (text, signal);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native path opener is unsupported on this platform",
            ))
        }
    }
}
async fn reveal_path(input: &str, signal: &watch::Receiver<bool>) -> io::Result<()> {
    check_cancel(signal)?;
    let path = Path::new(input);
    let path = if fully_qualified(path) {
        normalize(path)
    } else {
        normalize(&std::env::current_dir()?.join(path))
    };
    let target = path.clone();
    tokio::task::spawn_blocking(move || fs::metadata(target))
        .await
        .map_err(|_| io::Error::other("could not inspect the requested path"))??;
    check_cancel(signal)?;
    #[cfg(windows)]
    {
        return tokio::task::spawn_blocking(move || reveal_windows(&path))
            .await
            .map_err(|_| io::Error::other("native reveal did not complete"))?;
    }
    #[cfg(target_os = "macos")]
    {
        let text = path
            .to_str()
            .ok_or_else(|| io::Error::other("native path is not UTF-8"))?;
        return require_success(command("/usr/bin/open", &["-R", text]), signal).await;
    }
    #[cfg(target_os = "linux")]
    {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("native file has no parent directory"))?;
        let text = parent
            .to_str()
            .ok_or_else(|| io::Error::other("native path is not UTF-8"))?;
        if wsl() {
            return open_path(text, signal).await;
        }
        return require_success(command("xdg-open", &[text]), signal).await;
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "native file reveal is unsupported on this platform",
    ))
}

#[cfg(windows)]
fn reveal_windows(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
    };
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    hydra_desktop_rust::system_open::with_windows_shell(|| {
        let mut item = std::ptr::null_mut();
        let status = unsafe {
            SHParseDisplayName(
                path.as_ptr(),
                std::ptr::null_mut(),
                &mut item,
                0,
                std::ptr::null_mut(),
            )
        };
        if status < 0 || item.is_null() {
            if !item.is_null() {
                unsafe {
                    CoTaskMemFree(item.cast());
                }
            }
            return Err(io::Error::other(format!(
                "Explorer could not locate the file ({status:#x})"
            )));
        }
        let status = unsafe {
            let status = SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0);
            CoTaskMemFree(item.cast());
            status
        };
        if status < 0 {
            return Err(io::Error::other(format!(
                "Explorer could not select the file ({status:#x})"
            )));
        }
        Ok(())
    })
}

#[cfg(not(windows))]
fn browser_document(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            ["html", "htm", "xhtml", "svg"].contains(&extension.to_ascii_lowercase().as_str())
        })
}
#[cfg(target_os = "macos")]
fn mac_browser(plist: &str) -> Option<String> {
    let versions = regex::Regex::new(r"LSHandlerPreferredVersions\s*=\s*\{[^}]*\};").unwrap();
    let stripped = versions.replace_all(plist, "");
    let block =
        regex::Regex::new(r#"\{[^{}]*LSHandlerURLScheme\s*=\s*"?https"?;[^{}]*\}"#).unwrap();
    let matched = block.find(&stripped)?;
    regex::Regex::new(r#"LSHandlerRoleAll\s*=\s*"?([\w.-]+)"?;"#)
        .unwrap()
        .captures(matched.as_str())
        .map(|capture| capture[1].into())
}
#[cfg(windows)]
fn open_windows(path: &Path) -> io::Result<()> {
    use std::{mem::size_of, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::UI::{
        Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    };
    let filename: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    hydra_desktop_rust::system_open::with_windows_shell(|| {
        let mut request: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        request.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        request.fMask = SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
        request.lpFile = filename.as_ptr();
        request.nShow = SW_SHOWNORMAL;
        if unsafe { ShellExecuteExW(&mut request) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    })
}

/// Internal modal child entry. Closing the parent's pipe closes only this child's dialog.
#[cfg(windows)]
pub fn picker_child() -> io::Result<()> {
    use std::io::{Read, Write};
    use windows::{
        core::w,
        Win32::{
            Foundation::HWND,
            System::Com::{CoCreateInstance, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER},
            UI::Shell::{
                FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
                FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
            },
        },
    };
    use windows_sys::Win32::{
        System::{
            Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE},
            Threading::GetCurrentThreadId,
        },
        UI::{
            HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
            WindowsAndMessaging::{EnumThreadWindows, PostMessageW, WM_CLOSE},
        },
    };
    let thread = unsafe { GetCurrentThreadId() };
    let done = Arc::new(AtomicBool::new(false));
    let completed = done.clone();
    std::thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0u8; 1]);
        for _ in 0..20 {
            if completed.load(Ordering::Acquire) {
                return;
            }
            unsafe extern "system" fn close(
                window: windows_sys::Win32::Foundation::HWND,
                _: isize,
            ) -> i32 {
                unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
                1
            }
            unsafe { EnumThreadWindows(thread, Some(close), 0) };
            std::thread::sleep(Duration::from_millis(150));
        }
        if !completed.load(Ordering::Acquire) {
            std::process::exit(0);
        }
    });
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let initialized = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if initialized < 0 {
        return Err(io::Error::other(format!(
            "native picker COM initialization failed ({initialized:#x})"
        )));
    }
    let result = (|| -> windows::core::Result<Option<String>> {
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }?;
        unsafe {
            dialog.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
            dialog.SetTitle(w!("Select Workspace Directory"))?;
        }
        if let Err(error) = unsafe { dialog.Show(Some(HWND(std::ptr::null_mut()))) } {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error);
        }
        let item = unsafe { dialog.GetResult() }?;
        let value = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }?;
        let path = unsafe { value.to_string() };
        unsafe { CoTaskMemFree(Some(value.0.cast())) };
        Ok(path.map(Some)?)
    })();
    unsafe { CoUninitialize() };
    done.store(true, Ordering::Release);
    let path = result.map_err(io::Error::other)?;
    let mut output = std::io::stdout().lock();
    writeln!(output, "{}", json!({"path":path}))?;
    output.flush()
}
#[cfg(not(windows))]
pub fn picker_child() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the internal picker child is Windows-only",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configuration_and_request_paths_reject_invalid_inputs() {
        for value in [
            json!({"maxEntries":0}),
            json!({"kind":"missing"}),
            json!({"extra":true}),
        ] {
            assert!(validate(&value).is_err());
        }
        for name in ["", " ", "\u{feff}", ".", "..", "a/b", "a\\b"] {
            assert!(
                Work::parse("host.createDirectory", &json!({"path":"/tmp","name":name})).is_err()
            );
        }
        assert!(valid_name("\u{0085}"));
        assert!(Work::parse("host.openPath", &json!({"path":""})).is_err());
        assert!(Work::parse("host.revealPath", &json!({"path":""})).is_err());
        assert!(Work::parse(
            "host.revealPath",
            &json!({"path":"/tmp/file","application":"unregistered"})
        )
        .is_err());
        assert!(matches!(
            Work::parse("host.revealPath", &json!({"path":"/tmp/file"})),
            Ok(Work::Reveal(_))
        ));
        assert_eq!(
            create_directory("relative", "child")["error"]["code"],
            "directory-create-failed"
        );
        #[cfg(windows)]
        for path in [
            "relative",
            "C:relative",
            "\\relative",
            "/relative",
            "\\\\server",
        ] {
            assert!(!fully_qualified(Path::new(path)), "{path}");
        }
    }
    #[tokio::test]
    async fn retained_actions_close_admission_and_join_shutdown() {
        let directory = tempfile::tempdir().unwrap();
        let actions = HostActions::new(
            "127.0.0.1",
            directory.path().to_owned(),
            Config {
                kind: Kind::Browse,
                max_entries: 1,
            },
        )
        .unwrap();
        assert_eq!(
            actions.rpc("host.pickDirectory", &json!({})).await["error"]["code"],
            "directory-picker-unavailable"
        );
        fs::create_dir(directory.path().join("a")).unwrap();
        fs::create_dir(directory.path().join("b")).unwrap();
        let result = actions
            .rpc("host.listDirectory", &json!({"path":directory.path()}))
            .await;
        assert_eq!(result["value"]["entries"].as_array().unwrap().len(), 1);
        assert_eq!(result["value"]["truncated"], true);
        actions.shutdown().await;
        assert_eq!(
            actions.rpc("host.listDirectory", &json!({})).await["error"]["code"],
            "cancelled"
        );
        assert_eq!(
            actions
                .rpc("host.revealPath", &json!({"path":directory.path()}))
                .await["error"]["code"],
            "cancelled"
        );
    }

    #[tokio::test]
    async fn already_aborted_native_pick_does_not_start_a_child() {
        let (_sender, signal) = watch::channel(true);
        assert_eq!(
            pick(&signal).await.err().unwrap().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
