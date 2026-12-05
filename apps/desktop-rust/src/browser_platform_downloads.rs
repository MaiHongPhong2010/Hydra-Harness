//! Windows Browser download choices and receipts owned by the personal profile.
use super::{Browser, Signals};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{mpsc::sync_channel, Arc},
    time::Duration,
};
use tauri::{Url, WebviewWindow};
use webview2_com::{
    take_pwstr, DownloadStartingEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Deferral, ICoreWebView2DownloadOperation,
        ICoreWebView2DownloadStartingEventArgs, ICoreWebView2_4,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED, COREWEBVIEW2_DOWNLOAD_STATE,
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
    },
    StateChangedEventHandler,
};
use windows::core::{Interface, HSTRING, PWSTR};
use wry::{WebView, WebViewExtWindows};

const MAX_RECORDS: usize = 500;
const MAX_BYTES: u64 = 4 * 1024 * 1024;

thread_local! {
    static CHOICES: RefCell<HashMap<String, Box<dyn FnOnce()>>> = RefCell::new(HashMap::new());
}

struct Completion(ICoreWebView2Deferral);

impl Drop for Completion {
    fn drop(&mut self) {
        if let Err(error) = unsafe { self.0.Complete() } {
            eprintln!("hydra desktop: could not complete a Browser download decision: {error}");
        }
    }
}

fn defer(owner: &WebviewWindow, action: Box<dyn FnOnce()>) -> Result<(), String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    CHOICES.with_borrow_mut(|choices| choices.insert(id.clone(), action));
    let queued = id.clone();
    let label = owner.label().to_owned();
    let owner = owner.clone();
    // Posting from another thread prevents Tauri from running this inline in DownloadStarting.
    let dispatch = std::thread::Builder::new()
        .name("browser-download-choice".into())
        .spawn(move || {
            if let Err(error) = owner.run_on_main_thread(move || {
                let action = CHOICES.with_borrow_mut(|choices| choices.remove(&queued));
                if let Some(action) = action {
                    // Nested protocol waits temporarily remove the Browser inventory.
                    match super::inflight::defer(&label, action) {
                        Ok(()) => {}
                        Err(action) => action(),
                    }
                }
            }) {
                eprintln!("hydra desktop: could not dispatch a Browser download decision: {error}");
            }
        });
    if let Err(error) = dispatch {
        CHOICES.with_borrow_mut(|choices| choices.remove(&id));
        return Err(error.to_string());
    }
    Ok(())
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Policy {
    Allow,
    Ask,
    Block,
}

#[derive(Deserialize)]
struct Permissions {
    downloads: Policy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Settings {
    control_enabled: bool,
    download_directory: PathBuf,
    ask_where_to_save: bool,
    download_policy: Policy,
    browser_permissions: Option<Permissions>,
}

impl Policy {
    fn name(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Block => "block",
        }
    }
}

impl Settings {
    fn policy(&self) -> Policy {
        self.browser_permissions
            .as_ref()
            .map_or(self.download_policy, |permissions| permissions.downloads)
    }

    fn directory(&self) -> Result<PathBuf, String> {
        if self.download_directory.as_os_str().is_empty() {
            use windows::Win32::System::Com::CoTaskMemFree;
            use windows::Win32::UI::Shell::{
                FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
            };
            let path = unsafe { SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) }
                .map_err(|_| "The Windows Downloads folder is unavailable")?;
            let folder = unsafe { path.to_string() }.map(PathBuf::from);
            unsafe {
                CoTaskMemFree(Some(path.as_ptr().cast()));
            }
            folder.map_err(|error| error.to_string())
        } else if self.download_directory.is_absolute() {
            Ok(self.download_directory.clone())
        } else {
            Err("The download folder must be an absolute Windows path".into())
        }
    }
}

pub(super) async fn settings(host: &Url) -> Result<Settings, String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| error.to_string())?;
    let reply = client.post(host.join("api/settings.describe").map_err(|error| error.to_string())?)
        .json(&json!({"type":"client-request","rpcId":"desktop-download-settings","method":"settings.describe","payload":{}}))
        .send().await.and_then(reqwest::Response::error_for_status)
        .map_err(|_| "Could not read Browser download settings")?
        .json::<Value>().await.map_err(|_| "The Host returned invalid Browser download settings")?;
    if reply["rpcId"] != "desktop-download-settings" || reply["result"]["ok"] != true {
        return Err("Could not read Browser download settings".into());
    }
    let value = reply
        .pointer("/result/value/namespaces")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|row| row["ns"] == "browser-electron"))
        .and_then(|row| row.get("value"))
        .cloned()
        .ok_or("Browser download settings are unavailable")?;
    serde_json::from_value(value)
        .map_err(|_| "The Host returned invalid Browser download settings".into())
}

fn read_settings(host: Url) -> Result<Settings, String> {
    use windows_sys::Win32::{
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP},
    };
    let (send, receive) = sync_channel(1);
    let thread = unsafe { GetCurrentThreadId() };
    tauri::async_runtime::spawn(async move {
        let _ = send.send(settings(&host).await);
        // The receiver pumps GetMessage and must be woken after a worker sends its result.
        unsafe {
            PostThreadMessageW(thread, WM_APP, 0, 0);
        }
    });
    webview2_com::wait_with_pump(receive).map_err(|error| error.to_string())?
}

fn confirm(owner: &WebviewWindow, filename: &str, source: &Url) -> Result<bool, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO,
    };
    let handle = owner.hwnd().map_err(|error| error.to_string())?;
    let title = "Allow download?"
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    let detail = format!("{filename}\n{}", source.origin().ascii_serialization())
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    // No is the default button, so Enter cannot authorize a pending download.
    Ok(unsafe {
        MessageBoxW(
            handle.0,
            detail.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        )
    } == IDYES)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    url: String,
    filename: String,
    path: String,
    state: String,
    started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Ledger {
    entries: Vec<Entry>,
    #[serde(default)]
    electron_imported: bool,
}

pub(super) struct History {
    directory: PathBuf,
    electron: Option<(PathBuf, Url)>,
}

impl History {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self { directory, electron: None }
    }

    pub(super) fn with_electron(mut self, directory: Option<PathBuf>, host: Url) -> Self {
        self.electron = directory.map(|directory| (directory, host));
        self
    }

    pub(super) fn recover(&self) -> io::Result<()> {
        self.update(|ledger| {
            for entry in &mut ledger.entries {
                if entry.state == "progressing" {
                    entry.state = "interrupted".into();
                    entry.ended_at = Some(super::agent::timestamp());
                }
            }
        })
    }

    fn read_ledger(&self) -> io::Result<Ledger> {
        let path = self.directory.join("downloads.json");
        let metadata = match fs::symlink_metadata(&path) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Ledger::default()),
            Err(error) => return Err(error),
        };
        if !metadata.is_file() || metadata.len() > MAX_BYTES {
            return Err(io::Error::other("The download history file is invalid"));
        }
        let ledger: Ledger = super::store::read(&self.directory, "downloads.json", MAX_BYTES)?;
        if ledger.entries.len() > MAX_RECORDS
            || ledger.entries.iter().any(|entry| {
                entry.id.len() > 64
                    || entry.filename.len() > 512
                    || entry.path.len() > 32_768
                    || entry.url.len() > 8192
                    || !matches!(
                        entry.state.as_str(),
                        "progressing" | "completed" | "cancelled" | "interrupted"
                    )
                    || Url::parse(&entry.url).is_err()
            })
        {
            return Err(io::Error::other("The download history file is invalid"));
        }
        Ok(ledger)
    }

    fn update_raw(&self, edit: impl FnOnce(&mut Ledger)) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };
        fs::create_dir_all(&self.directory)?;
        let lock_path = self.directory.join("downloads.lock");
        if fs::symlink_metadata(&lock_path).is_ok_and(|metadata| !metadata.is_file()) {
            return Err(io::Error::other("The download history lock is invalid"));
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)?;
        lock.lock()?;
        let mut ledger = self.read_ledger()?;
        edit(&mut ledger);
        if ledger.entries.len() > MAX_RECORDS {
            ledger.entries.drain(..ledger.entries.len() - MAX_RECORDS);
        }
        let mut retained = 0;
        let mut bytes = serde_json::to_vec(&Ledger { entries: Vec::new(), electron_imported: ledger.electron_imported })?.len() + 1;
        for entry in ledger.entries.iter().rev() {
            let size = serde_json::to_vec(entry)?.len() + usize::from(retained > 0);
            if bytes + size > MAX_BYTES as usize {
                break;
            }
            bytes += size;
            retained += 1;
        }
        ledger.entries.drain(..ledger.entries.len() - retained);
        let temporary = self
            .directory
            .join(format!(".downloads-{}.tmp", uuid::Uuid::new_v4().simple()));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            serde_json::to_writer(&mut file, &ledger)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            drop(file);
            let destination = self.directory.join("downloads.json");
            let from = temporary
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>();
            let to = destination
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>();
            if unsafe {
                MoveFileExW(
                    from.as_ptr(),
                    to.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }

    fn read(&self) -> io::Result<Ledger> {
        self.migrate()?;
        self.read_ledger()
    }

    fn update(&self, edit: impl FnOnce(&mut Ledger)) -> io::Result<()> {
        self.migrate()?;
        self.update_raw(edit)
    }

    fn migrate(&self) -> io::Result<()> {
        let Some((source, host)) = &self.electron else { return Ok(()); };
        if self.read_ledger()?.electron_imported { return Ok(()); }
        let rows = match super::legacy::rows(source, "downloads", MAX_RECORDS) {
            Ok(Some(rows)) => rows,
            Ok(None) => return Ok(()),
            Err(error) => {
                eprintln!("hydra desktop: Electron downloads import pending ({:?})", error.kind());
                return Ok(());
            }
        };
        let imported = rows.into_iter().filter_map(|row| {
            let mut entry: Entry = serde_json::from_value(row).ok()?;
            if !super::legacy::valid_id(&entry.id, 64) || entry.url.len() > 8192
                || entry.filename.is_empty() || entry.filename.len() > 512
                || entry.filename.chars().any(|character| character.is_control() || "<>:\"/\\|?*".contains(character))
                || !super::legacy::valid_date(&entry.started_at)
                || entry.ended_at.as_ref().is_some_and(|date| !super::legacy::valid_date(date))
                || !matches!(entry.state.as_str(), "progressing" | "completed" | "cancelled" | "interrupted") {
                return None;
            }
            let mut url = Url::parse(&entry.url).ok()?;
            if !super::allowed(&url, host, None) { return None; }
            url.set_fragment(None);
            entry.url = url.to_string();
            if entry.state == "completed" {
                if !super::legacy::local_download_path(&entry.path) { return None; }
            } else {
                entry.path.clear();
                if entry.state == "progressing" {
                    entry.state = "interrupted".into();
                    entry.ended_at = Some(super::agent::timestamp());
                }
            }
            Some(entry)
        });
        self.update_raw(|ledger| {
            if ledger.electron_imported { return; }
            let mut ids: std::collections::HashSet<_> = ledger.entries.iter().map(|entry| entry.id.clone()).collect();
            ledger.entries.extend(imported.filter(|entry| ids.insert(entry.id.clone())));
            ledger.entries.sort_by(|left, right| left.started_at.cmp(&right.started_at));
            ledger.electron_imported = true;
        })
    }

    pub(super) fn list(&self) -> io::Result<Value> {
        let mut entries = self.read()?.entries;
        entries.reverse();
        serde_json::to_value(entries).map_err(io::Error::other)
    }

    pub(super) fn remove(&self, id: &str) -> io::Result<()> {
        self.migrate()?;
        self.update_raw(|ledger| {
            ledger.entries.retain(|entry| entry.id != id);
            ledger.electron_imported = true;
        })
    }

    pub(super) fn clear(&self) -> io::Result<()> {
        self.update_raw(|ledger| {
            ledger.entries.clear();
            ledger.electron_imported = true;
        })
    }

    pub(super) fn open(&self, id: &str) -> io::Result<()> {
        crate::files_ipc::open_system(&self.completed_file(id)?)
    }

    pub(super) fn reveal(&self, id: &str) -> io::Result<()> {
        crate::files_ipc::reveal_system(&self.completed_file(id)?)
    }

    fn completed_file(&self, id: &str) -> io::Result<PathBuf> {
        let entry = self
            .read()?
            .entries
            .into_iter()
            .find(|entry| entry.id == id && entry.state == "completed")
            .ok_or_else(|| io::Error::other("The downloaded file is unavailable"))?;
        let path = Path::new(&entry.path);
        if !path.is_absolute() || !fs::symlink_metadata(path)?.is_file() {
            return Err(io::Error::other("The downloaded file is unavailable"));
        }
        Ok(path.to_owned())
    }

    fn start(&self, source: &Url, filename: &str) -> io::Result<String> {
        if source.as_str().len() > 8192 || filename.len() > 512 {
            return Err(io::Error::other("The download name or URL is too long"));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.update(|ledger| {
            ledger.entries.push(Entry {
                id: id.clone(),
                url: source.as_str().into(),
                filename: filename.into(),
                path: String::new(),
                state: "progressing".into(),
                started_at: super::agent::timestamp(),
                ended_at: None,
            })
        })?;
        Ok(id)
    }

    fn finish(&self, id: &str, state: &str, path: Option<&Path>) {
        if let Err(error) = self.update(|ledger| {
            if let Some(entry) = ledger.entries.iter_mut().find(|entry| entry.id == id) {
                entry.state = state.into();
                entry.path =
                    path.map_or_else(String::new, |path| path.to_string_lossy().into_owned());
                entry.ended_at = Some(super::agent::timestamp());
            }
        }) {
            eprintln!("hydra desktop: could not save download history: {error}");
        }
    }
}

fn name(value: &Path) -> String {
    let input = value
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("download");
    let result = input
        .chars()
        .take(120)
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_owned();
    let stem = result
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if result.is_empty()
        || matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
    {
        "download".into()
    } else {
        result
    }
}

fn available(directory: &Path, filename: &str) -> io::Result<PathBuf> {
    let file = Path::new(filename);
    let stem = file
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("download");
    let extension = file
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{value}"))
        .unwrap_or_default();
    for index in 0..10_000 {
        let path = directory.join(if index == 0 {
            filename.into()
        } else {
            format!("{stem} ({index}){extension}")
        });
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
    }
    Err(io::Error::other("No unused download filename is available"))
}

fn publish(temporary: &Path, requested: &Path) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    let directory = requested
        .parent()
        .ok_or_else(|| io::Error::other("The download folder is unavailable"))?;
    let filename = name(requested);
    let from = temporary
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    for _ in 0..64 {
        let target = available(directory, &filename)?;
        if target.to_str().is_none_or(|path| path.len() > 32_768) {
            return Err(io::Error::other(
                "The download path is unavailable or too long",
            ));
        }
        let to = target
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        // MoveFileW refuses an existing destination, including one created after the filename check.
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } != 0 {
            return Ok(target);
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS)
        ) {
            return Err(error);
        }
    }
    Err(io::Error::other("No unused download filename is available"))
}

pub(super) fn pick_directory(owner: &WebviewWindow, settings: &Settings) -> Result<Value, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    if !owner
        .hwnd()
        .is_ok_and(|window| window.0 == unsafe { GetForegroundWindow() })
    {
        return Err("Download folder selection requires the active Desktop window".into());
    }
    let selected = rfd::FileDialog::new()
        .set_parent(owner)
        .set_title("Download folder")
        .set_directory(settings.directory()?)
        .pick_folder();
    selected
        .map(|path| {
            path.to_str()
                .filter(|_| path.is_absolute())
                .map(|path| json!(path))
                .ok_or_else(|| "The selected download folder is unavailable".to_string())
        })
        .transpose()
        .map(|value| value.unwrap_or(Value::Null))
}

pub(super) fn cancel_fixture_dialog(
    owner: &WebviewWindow,
    title: &'static str,
) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetLastActivePopup, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        PostMessageW, GW_OWNER, IDNO, WM_CLOSE, WM_COMMAND,
    };
    let parent = owner.hwnd().map_err(|error| error.to_string())?.0 as usize;
    std::thread::spawn(move || {
        let parent = parent as windows_sys::Win32::Foundation::HWND;
        for _ in 0..160 {
            let dialog = unsafe { GetLastActivePopup(parent) };
            let mut process = 0;
            let mut text = [0u16; 160];
            let length = unsafe { GetWindowTextW(dialog, text.as_mut_ptr(), text.len() as i32) };
            unsafe {
                GetWindowThreadProcessId(dialog, &mut process);
            }
            if dialog != parent
                && process == std::process::id()
                && unsafe { GetWindow(dialog, GW_OWNER) } == parent
                && unsafe { IsWindowVisible(dialog) } != 0
                && String::from_utf16_lossy(&text[..length.max(0) as usize]) == title
            {
                let (message, choice) = if title == "Allow download?" {
                    (WM_COMMAND, IDNO as usize)
                } else {
                    (WM_CLOSE, 0)
                };
                unsafe {
                    PostMessageW(dialog, message, choice, 0);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    });
    Ok(())
}

#[derive(Clone)]
struct AgentScope {
    owner: super::download_permissions::Owner,
    tab: u32,
    document: u32,
    origin: String,
    revision: u64,
    policy: String,
    observation: Option<super::download_observation::Attempt>,
}

impl AgentScope {
    fn observe(&self, outcome: super::download_observation::Outcome) {
        self.owner.finish_observation(self.tab, self.observation, outcome);
    }

    fn current(&self, window: &WebviewWindow) -> bool {
        self.owner.current(self.tab, self.revision)
            && super::agent_download_owner(
                window,
                &self.owner,
                self.tab,
                self.document,
                &self.origin,
            )
    }
}

struct Transfer {
    agent: Option<AgentScope>,
    id: String,
    tab: u32,
    operation: ICoreWebView2DownloadOperation,
    final_path: PathBuf,
    temporary: PathBuf,
}

pub(super) struct Ui {
    choosing: Cell<bool>,
    pending: RefCell<HashMap<String, Transfer>>,
    pub(super) status: RefCell<Option<String>>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            choosing: Cell::new(false),
            pending: RefCell::new(HashMap::new()),
            status: RefCell::new(None),
        }
    }
}

impl Ui {
    pub(super) fn cancel_agent_operations(&self, tab: u32) {
        let operations = self
            .pending
            .borrow()
            .values()
            .filter(|transfer| transfer.tab == tab && transfer.agent.is_some())
            .map(|transfer| transfer.operation.clone())
            .collect::<Vec<_>>();
        for operation in operations {
            let _ = unsafe { operation.Cancel() };
        }
    }

    pub(super) fn cancel_agent(&self, tab: u32) {
        super::control::cancel_download_permissions(self, Some(tab), false);
        self.cancel_agent_operations(tab);
    }

    pub(super) fn cancel(&self, tab: Option<u32>) {
        super::control::cancel_download_permissions(self, tab, true);
        let operations = self
            .pending
            .borrow()
            .values()
            .filter(|transfer| tab.is_none_or(|tab| transfer.tab == tab))
            .map(|transfer| transfer.operation.clone())
            .collect::<Vec<_>>();
        for operation in operations {
            // Completion callbacks remove the transfer and its temporary file.
            if let Err(error) = unsafe { operation.Cancel() } {
                eprintln!("hydra desktop: could not cancel a Browser download: {error}");
            }
        }
    }
}

pub(super) fn attach(
    view: &WebView,
    owner: WebviewWindow,
    browser: &Browser,
    tab: u32,
    signals: Rc<Signals>,
    agent_session: Option<&str>,
    ui: Rc<Ui>,
) -> Result<(), String> {
    let host = browser.host.clone();
    let history = Arc::clone(&browser.downloads);
    let agent = agent_session.is_some();
    let agent_owner = agent_session
        .and_then(|session| super::control::download_owner(owner.label(), session, tab, &ui));
    let webview = unsafe { view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let webview: ICoreWebView2_4 = webview.cast().map_err(|error| error.to_string())?;
    unsafe {
        webview.add_DownloadStarting(&DownloadStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            args.SetHandled(true)?;
            args.SetCancel(true)?;
            if agent {
                if let (Some(connection), Some(origin)) = (agent_owner.clone(), signals.agent_origin.borrow().clone()) {
                    let Some(policy) = connection.policy() else { return Ok(()) };
                    let document = signals.document.get();
                    let observation = connection.begin_observation(tab, document);
                    let scope = AgentScope { revision: connection.revision(), owner: connection, tab, document, origin, policy, observation };
                    let completion = match args.GetDeferral() {
                        Ok(deferral) => Completion(deferral),
                        Err(error) => { scope.observe(super::download_observation::Outcome::Cancelled); return Err(error); }
                    };
                    queue_agent(args.clone(), completion, owner.clone(), host.clone(), Arc::clone(&history), scope, Rc::clone(&ui));
                }
                return Ok(())
            }
            if ui.choosing.replace(true) { return Ok(()) }
            *ui.status.borrow_mut() = None;
            let completion = match args.GetDeferral() {
                Ok(deferral) => Completion(deferral),
                Err(error) => { ui.choosing.set(false); return Err(error); }
            };
            let document = signals.document.get();
            let choice = {
                let args = args.clone();
                let owner = owner.clone();
                let host = host.clone();
                let history = Arc::clone(&history);
                let ui = Rc::clone(&ui);
                Box::new(move || {
            let _completion = completion;
            let mut receipt = None;
            let mut temporary_file = None;
            let result = (|| -> Result<(), String> {
                let operation = args.DownloadOperation().map_err(|error| error.to_string())?;
                let mut source = PWSTR::null();
                operation.Uri(&mut source).map_err(|error| error.to_string())?;
                let source = crate::sign_in::external_link(&take_pwstr(source), &host)?;
                if !super::manual_download_owner(&owner, tab, document) { return Err("Select the Browser tab before downloading".into()) }
                let settings = read_settings(host.clone())?;
                let mut proposed = PWSTR::null();
                args.ResultFilePath(&mut proposed).map_err(|error| error.to_string())?;
                let filename = name(Path::new(&take_pwstr(proposed)));
                let id = history.start(&source, &filename).map_err(|error| error.to_string())?;
                receipt = Some(id.clone());
                let destination = (|| -> Result<Option<PathBuf>, String> {
                    if settings.policy() == Policy::Block { return Err("Downloads are blocked in Browser settings".into()) }
                    if settings.policy() == Policy::Ask && !confirm(&owner, &filename, &source)? {
                        return Ok(None);
                    }
                    let directory = settings.directory()?;
                    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
                    let proposed = available(&directory, &filename).map_err(|error| error.to_string())?;
                    if settings.ask_where_to_save {
                        Ok(rfd::FileDialog::new().set_parent(&owner).set_title("Save download").set_directory(&directory)
                            .set_file_name(proposed.file_name().unwrap_or_default().to_string_lossy()).save_file())
                    } else { Ok(Some(proposed)) }
                })();
                let destination = match destination {
                    Ok(Some(path)) if super::manual_download_owner(&owner, tab, document) => path,
                    result => {
                        history.finish(&id, "cancelled", None);
                        return result.map(|_| ()).and_then(|_| Err("Download cancelled".into()));
                    }
                };
                if read_settings(host.clone())?.policy() != settings.policy() {
                    history.finish(&id, "cancelled", None);
                    return Err("The Browser download policy changed; retry the download".into());
                }
                if !super::manual_download_owner(&owner, tab, document) {
                    return Err("The Browser download tab changed; retry the download".into());
                }
                if !destination.is_absolute() || destination.to_str().is_none_or(|path| path.len() > 32_768) {
                    return Err("The selected download path is unavailable or too long".into());
                }
                let temporary_directory = destination.parent().ok_or("The download folder is unavailable")?;
                fs::create_dir_all(&temporary_directory).map_err(|error| error.to_string())?;
                let temporary = temporary_directory.join(format!(".hydra-download-{id}.part"));
                OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|error| error.to_string())?;
                temporary_file = Some(temporary.clone());
                args.SetResultFilePath(&HSTRING::from(temporary.as_os_str())).map_err(|error| error.to_string())?;
                let completion_history = Arc::clone(&history);
                let completion_ui = Rc::clone(&ui);
                let completion_id = id.clone();
                operation.add_StateChanged(&StateChangedEventHandler::create(Box::new(move |operation, _| {
                    let Some(operation) = operation else { return Ok(()) };
                    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                    operation.State(&mut state)?;
                    if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS { return Ok(()) }
                    if let Some(transfer) = completion_ui.pending.borrow_mut().remove(&completion_id) {
                        let result = if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                            publish(&transfer.temporary, &transfer.final_path)
                        } else { Err(io::Error::other("The download was interrupted")) };
                        match result {
                            Ok(path) => {
                                completion_history.finish(&transfer.id, "completed", Some(&path));
                                *completion_ui.status.borrow_mut() = Some("Download completed".into());
                            }
                            Err(_) => {
                                let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
                                let _ = operation.InterruptReason(&mut reason);
                                let status = if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED { "cancelled" } else { "interrupted" };
                                completion_history.finish(&transfer.id, status, None);
                                let _ = fs::remove_file(transfer.temporary);
                                *completion_ui.status.borrow_mut() = Some("Download interrupted".into());
                            }
                        }
                    }
                    Ok(())
                })), &mut 0).map_err(|error| error.to_string())?;
                ui.pending.borrow_mut().insert(id.clone(), Transfer {
                    id, tab, operation: operation.clone(), final_path: destination, temporary, agent: None,
                });
                args.SetCancel(false).map_err(|error| error.to_string())?;
                receipt = None;
                temporary_file = None;
                Ok(())
            })();
            ui.choosing.set(false);
            if let Err(error) = result {
                if let Some(id) = receipt {
                    let transfer = ui.pending.borrow_mut().remove(&id);
                    if let Some(transfer) = transfer { let _ = transfer.operation.Cancel(); }
                    history.finish(&id, "cancelled", None);
                }
                if let Some(path) = temporary_file { let _ = fs::remove_file(path); }
                *ui.status.borrow_mut() = Some(error);
            }
                }) as Box<dyn FnOnce()>
            };
            if let Err(error) = defer(&owner, choice) {
                ui.choosing.set(false);
                *ui.status.borrow_mut() = Some(error);
            }
            Ok(())
        })), &mut 0).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn queue_agent(
    args: ICoreWebView2DownloadStartingEventArgs,
    completion: Completion,
    window: WebviewWindow,
    host: Url,
    history: Arc<History>,
    scope: AgentScope,
    ui: Rc<Ui>,
) {
    let dispatch_window = window.clone();
    let report = Rc::clone(&ui);
    let failed_scope = scope.clone();
    let queued = defer(
        &dispatch_window,
        Box::new(move || {
            let request = (|| -> Result<(Url, String), String> {
                if !scope.current(&window) {
                    return Err("The Agent download owner is unavailable".into());
                }
                let operation =
                    unsafe { args.DownloadOperation() }.map_err(|error| error.to_string())?;
                let mut source = PWSTR::null();
                unsafe { operation.Uri(&mut source) }.map_err(|error| error.to_string())?;
                let source = crate::sign_in::external_link(&take_pwstr(source), &host)?;
                let mut proposed = PWSTR::null();
                unsafe { args.ResultFilePath(&mut proposed) }.map_err(|error| error.to_string())?;
                let filename = name(Path::new(&take_pwstr(proposed)));
                if !scope.current(&window) {
                    return Err("The Agent download document changed".into());
                }
                Ok((source, filename))
            })();
            let (source, filename) = match request {
                Ok(request) => request,
                Err(error) => {
                    scope.observe(if scope.policy == "block" { super::download_observation::Outcome::Denied }
                        else { super::download_observation::Outcome::Cancelled });
                    *ui.status.borrow_mut() = Some(error);
                    return;
                }
            };
            let id = match history.start(&source, &filename) {
                Ok(id) => id,
                Err(error) => {
                    scope.observe(super::download_observation::Outcome::Cancelled);
                    *ui.status.borrow_mut() = Some(error.to_string());
                    return;
                }
            };
            let connection = scope.owner.clone();
            let origin = source.origin().ascii_serialization();
            let approval_filename = filename.clone();
            connection.request(
                scope.tab,
                &origin,
                &approval_filename,
                Box::new(move |approved| {
                    if !approved {
                        scope.observe(if scope.revision == scope.owner.revision() { super::download_observation::Outcome::Denied }
                            else { super::download_observation::Outcome::Cancelled });
                        history.finish(&id, "cancelled", None);
                        *ui.status.borrow_mut() = Some("Agent download was not approved".into());
                        return;
                    }
                    let dispatch_window = window.clone();
                    let failed_ui = Rc::clone(&ui);
                    let failed_history = Arc::clone(&history);
                    let failed_id = id.clone();
                    let failed_scope = scope.clone();
                    if let Err(error) = defer(
                        &dispatch_window,
                        Box::new(move || {
                            let _completion = completion;
                            prepare_agent(args, window, host, history, scope, ui, id, filename);
                        }),
                    ) {
                        failed_scope.observe(super::download_observation::Outcome::Cancelled);
                        failed_history.finish(&failed_id, "cancelled", None);
                        *failed_ui.status.borrow_mut() = Some(error);
                    }
                }),
            );
        }),
    );
    if let Err(error) = queued {
        failed_scope.observe(super::download_observation::Outcome::Cancelled);
        *report.status.borrow_mut() = Some(error);
    }
}

fn prepare_agent(
    args: ICoreWebView2DownloadStartingEventArgs,
    window: WebviewWindow,
    host: Url,
    history: Arc<History>,
    scope: AgentScope,
    ui: Rc<Ui>,
    id: String,
    filename: String,
) {
    // A chat decision never occupies the user's native download chooser.
    if ui.choosing.replace(true) {
        scope.observe(super::download_observation::Outcome::Cancelled);
        history.finish(&id, "cancelled", None);
        *ui.status.borrow_mut() =
            Some("Another Browser download choice is open; retry the Agent download".into());
        return;
    }
    let mut temporary_file = None;
    let result = (|| -> Result<(), String> {
        let settings = read_settings(host.clone())?;
        if !settings.control_enabled
            || settings.policy().name() != scope.policy
            || !scope.current(&window)
        {
            return Err("The Agent download approval is no longer current".into());
        }
        let directory = settings.directory()?;
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let proposed = available(&directory, &filename).map_err(|error| error.to_string())?;
        let destination = if settings.ask_where_to_save {
            rfd::FileDialog::new()
                .set_parent(&window)
                .set_title("Save download")
                .set_directory(&directory)
                .set_file_name(proposed.file_name().unwrap_or_default().to_string_lossy())
                .save_file()
                .ok_or("Agent download cancelled")?
        } else {
            proposed
        };
        let latest = read_settings(host.clone())?;
        if !latest.control_enabled
            || latest.policy().name() != scope.policy
            || !scope.current(&window)
        {
            return Err("The Agent download approval is no longer current".into());
        }
        if !destination.is_absolute() || destination.to_str().is_none_or(|path| path.len() > 32_768)
        {
            return Err("The selected download path is unavailable or too long".into());
        }
        let directory = destination
            .parent()
            .ok_or("The download folder is unavailable")?;
        fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        let temporary = directory.join(format!(".hydra-download-{id}.part"));
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| error.to_string())?;
        temporary_file = Some(temporary.clone());
        unsafe { args.SetResultFilePath(&HSTRING::from(temporary.as_os_str())) }
            .map_err(|error| error.to_string())?;
        let operation = unsafe { args.DownloadOperation() }.map_err(|error| error.to_string())?;
        let finished_ui = Rc::clone(&ui);
        let finished_history = Arc::clone(&history);
        let finished_window = window.clone();
        let finished_id = id.clone();
        unsafe {
            operation.add_StateChanged(
                &StateChangedEventHandler::create(Box::new(move |operation, _| {
                    let Some(operation) = operation else {
                        return Ok(());
                    };
                    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                    operation.State(&mut state)?;
                    if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
                        return Ok(());
                    }
                    let transfer = finished_ui.pending.borrow_mut().remove(&finished_id);
                    if let Some(transfer) = transfer {
                        if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                            let complete_ui = Rc::clone(&finished_ui);
                            let complete_history = Arc::clone(&finished_history);
                            let complete_window = finished_window.clone();
                            let complete_host = host.clone();
                            let failed_path = transfer.temporary.clone();
                            let failed_id = transfer.id.clone();
                            let failed_scope = transfer.agent.clone();
                            if let Err(error) = defer(
                                &finished_window,
                                Box::new(move || {
                                    finish_agent(
                                        transfer,
                                        &complete_window,
                                        &complete_host,
                                        &complete_history,
                                        &complete_ui,
                                    );
                                }),
                            ) {
                                if let Some(scope) = failed_scope { scope.observe(super::download_observation::Outcome::Cancelled); }
                                finished_history.finish(&failed_id, "interrupted", None);
                                let _ = fs::remove_file(failed_path);
                                *finished_ui.status.borrow_mut() = Some(error);
                            }
                        } else {
                            if let Some(scope) = &transfer.agent { scope.observe(super::download_observation::Outcome::Cancelled); }
                            finished_history.finish(&transfer.id, "cancelled", None);
                            let _ = fs::remove_file(transfer.temporary);
                            *finished_ui.status.borrow_mut() =
                                Some("Agent download cancelled".into());
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )
        }
        .map_err(|error| error.to_string())?;
        ui.pending.borrow_mut().insert(
            id.clone(),
            Transfer {
                id: id.clone(),
                tab: scope.tab,
                operation: operation.clone(),
                final_path: destination,
                temporary,
                agent: Some(scope.clone()),
            },
        );
        if !scope.current(&window) {
            return Err("The Agent download owner changed".into());
        }
        unsafe { args.SetCancel(false) }.map_err(|error| error.to_string())?;
        temporary_file = None;
        Ok(())
    })();
    ui.choosing.set(false);
    if let Err(error) = result {
        scope.observe(super::download_observation::Outcome::Cancelled);
        let transfer = ui.pending.borrow_mut().remove(&id);
        if let Some(transfer) = transfer {
            let _ = unsafe { transfer.operation.Cancel() };
        }
        if let Some(path) = temporary_file {
            let _ = fs::remove_file(path);
        }
        history.finish(&id, "cancelled", None);
        *ui.status.borrow_mut() = Some(error);
    }
}

fn finish_agent(
    transfer: Transfer,
    window: &WebviewWindow,
    host: &Url,
    history: &History,
    ui: &Ui,
) {
    let result = (|| -> Result<PathBuf, String> {
        let scope = transfer
            .agent
            .as_ref()
            .ok_or("The Agent download owner is unavailable")?;
        let settings = read_settings(host.clone())?;
        if !settings.control_enabled
            || settings.policy().name() != scope.policy
            || !scope.current(window)
        {
            return Err("The Agent download approval changed before completion".into());
        }
        publish(&transfer.temporary, &transfer.final_path).map_err(|error| error.to_string())
    })();
    match result {
        Ok(path) => {
            if let Some(scope) = &transfer.agent { scope.observe(super::download_observation::Outcome::Published); }
            history.finish(&transfer.id, "completed", Some(&path));
            *ui.status.borrow_mut() = Some("Agent download completed".into());
        }
        Err(error) => {
            if let Some(scope) = &transfer.agent { scope.observe(super::download_observation::Outcome::Cancelled); }
            history.finish(&transfer.id, "cancelled", None);
            let _ = fs::remove_file(transfer.temporary);
            *ui.status.borrow_mut() = Some(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_actions_resolve_only_the_selected_completed_receipt() {
        let directory = tempfile::tempdir().unwrap();
        let history = History::new(directory.path().into());
        let source = Url::parse("https://example.test/report").unwrap();
        let first = directory.path().join("first.txt");
        let second = directory.path().join("second.txt");
        fs::write(&first, "first completed file").unwrap();
        fs::write(&second, "second completed file").unwrap();
        let first_id = history.start(&source, "first.txt").unwrap();
        let second_id = history.start(&source, "second.txt").unwrap();
        history.finish(&first_id, "completed", Some(&first));
        history.finish(&second_id, "completed", Some(&second));
        assert_eq!(history.completed_file(&second_id).unwrap(), second);
        assert_eq!(history.completed_file(&first_id).unwrap(), first);
        for state in ["progressing", "cancelled", "interrupted"] {
            let id = history.start(&source, "unfinished.txt").unwrap();
            history.finish(&id, state, Some(&first));
            assert!(history.completed_file(&id).is_err());
        }
        assert!(history.completed_file("unknown-receipt").is_err());
        history.remove(&first_id).unwrap();
        assert!(history.completed_file(&first_id).is_err());
        fs::remove_file(&second).unwrap();
        assert!(history.completed_file(&second_id).is_err());
        for path in [Path::new("relative.txt"), directory.path(), Path::new("")] {
            let id = history.start(&source, "invalid.txt").unwrap();
            history.finish(&id, "completed", Some(path));
            assert!(history.completed_file(&id).is_err());
        }
        assert_eq!(fs::read_to_string(&first).unwrap(), "first completed file");
    }

    #[test]
    fn legal_receipts_remain_readable_within_the_byte_budget() {
        let directory = tempfile::tempdir().unwrap();
        let history = History::new(directory.path().into());
        let source = Url::parse(&format!("https://example.test/{}", "x".repeat(8000))).unwrap();
        history
            .update(|ledger| {
                for index in 0..MAX_RECORDS {
                    ledger.entries.push(Entry {
                        id: index.to_string(),
                        url: source.as_str().into(),
                        filename: "report.txt".into(),
                        path: format!("D:\\{}report.txt", "part\\".repeat(6000)),
                        state: "completed".into(),
                        started_at: "2026-12-05T00:00:00Z".into(),
                        ended_at: None,
                    });
                }
            })
            .unwrap();
        let entries = history.list().unwrap();
        let entries = entries.as_array().unwrap();
        assert!(!entries.is_empty() && entries.len() < MAX_RECORDS);
        assert_eq!(entries[0]["id"], (MAX_RECORDS - 1).to_string());
        assert!(
            fs::metadata(directory.path().join("downloads.json"))
                .unwrap()
                .len()
                <= MAX_BYTES
        );
        assert!(history
            .start(
                &Url::parse(&format!("https://example.test/{}", "x".repeat(8192))).unwrap(),
                "report.txt"
            )
            .is_err());
    }

    #[test]
    fn receipts_survive_restart_and_removing_history_keeps_downloaded_files() {
        let directory = tempfile::tempdir().unwrap();
        let history = History::new(directory.path().into());
        let source = Url::parse("https://example.test/report").unwrap();
        let id = history.start(&source, "report.txt").unwrap();
        let saved = directory.path().join("report.txt");
        fs::write(&saved, "download receipt fixture").unwrap();
        history.finish(&id, "completed", Some(&saved));
        let restored = History::new(directory.path().into());
        assert_eq!(restored.list().unwrap()[0]["state"], "completed");
        assert_eq!(
            restored.list().unwrap()[0]["path"],
            saved.to_string_lossy().as_ref()
        );
        restored.remove(&id).unwrap();
        assert_eq!(restored.list().unwrap(), json!([]));
        assert_eq!(
            fs::read_to_string(&saved).unwrap(),
            "download receipt fixture"
        );
        let id = restored.start(&source, "unfinished.txt").unwrap();
        restored.recover().unwrap();
        assert_eq!(restored.list().unwrap()[0]["id"], id);
        assert_eq!(restored.list().unwrap()[0]["state"], "interrupted");
        restored.clear().unwrap();
        assert!(saved.is_file());
    }

    #[test]
    fn clearing_records_during_receipt_writes_does_not_restore_old_receipts_or_remove_files() {
        let directory = tempfile::tempdir().unwrap();
        let source = Url::parse("https://example.test/report").unwrap();
        let history = Arc::new(History::new(directory.path().into()));
        let saved = directory.path().join("report.txt");
        fs::write(&saved, b"synthetic downloaded bytes").unwrap();
        for _ in 0..16 {
            history.clear().unwrap();
            let prior = history.start(&source, "prior.txt").unwrap();
            let barrier = Arc::new(std::sync::Barrier::new(3));
            let writer = Arc::clone(&history);
            let writing = Arc::clone(&barrier);
            let url = source.clone();
            let write = std::thread::spawn(move || {
                writing.wait();
                writer.start(&url, "new.txt").unwrap()
            });
            let cleaner = Arc::clone(&history);
            let clearing = Arc::clone(&barrier);
            let clear = std::thread::spawn(move || {
                clearing.wait();
                cleaner.clear().unwrap();
            });
            barrier.wait();
            let fresh = write.join().unwrap();
            clear.join().unwrap();
            history.finish(&prior, "completed", Some(&saved));
            history.finish(&fresh, "completed", Some(&saved));
            let entries = History::new(directory.path().into()).list().unwrap();
            let entries = entries.as_array().unwrap();
            assert!(entries.len() <= 1);
            assert!(entries.iter().all(|entry| entry["id"] == fresh));
            assert_eq!(fs::read(&saved).unwrap(), b"synthetic downloaded bytes");
        }
    }

    #[test]
    fn chosen_paths_preserve_existing_files_and_sanitize_windows_names() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("report.txt"), "existing").unwrap();
        assert_eq!(
            available(directory.path(), "report.txt").unwrap(),
            directory.path().join("report (1).txt")
        );
        assert_eq!(name(Path::new("CON.txt")), "download");
        assert_eq!(name(Path::new("report:unsafe?.txt")), "report_unsafe_.txt");
        assert_eq!(
            fs::read_to_string(directory.path().join("report.txt")).unwrap(),
            "existing"
        );
        let temporary = directory.path().join(".incoming.part");
        fs::write(&temporary, "new contents").unwrap();
        let published = publish(&temporary, &directory.path().join("report.txt")).unwrap();
        assert_eq!(published, directory.path().join("report (1).txt"));
        assert_eq!(
            fs::read_to_string(directory.path().join("report.txt")).unwrap(),
            "existing"
        );
        assert_eq!(fs::read_to_string(published).unwrap(), "new contents");
    }
}
