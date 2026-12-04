use super::{Json, STATE, browser_for, http_url, json, send};
use cef::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque, hash_map::RandomState},
    ffi::OsString,
    fs,
    hash::BuildHasher,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
    sync::Mutex,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Com::CoTaskMemFree,
    UI::{
        Controls::Dialogs::{
            CommDlgExtendedError, GetSaveFileNameW, OFN_ENABLEHOOK, OFN_EXPLORER, OFN_NOCHANGEDIR,
            OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        },
        Shell::{FOLDERID_Downloads, SHGetKnownFolderPath},
        WindowsAndMessaging::{
            GA_ROOT, GetAncestor, GetParent, IDYES, IsWindowVisible, MB_DEFBUTTON2, MB_ICONQUESTION,
            MB_YESNO, MessageBoxW, PostMessageW, WM_CLOSE, WM_DESTROY, WM_INITDIALOG,
        },
    },
};

const PERMISSION_OFFSET: u64 = 1 << 32;
const MAX_GENERATED_REQUESTS: usize = 128;

#[derive(Clone, Copy, Default, PartialEq, Eq, Ord, PartialOrd)]
enum Policy {
    Allow,
    #[default]
    Ask,
    Block,
}

#[derive(Default)]
struct Settings {
    policy: Policy,
    directory: Option<PathBuf>,
    ask_where: bool,
}

#[derive(PartialEq)]
struct Source {
    tab_id: i32,
    document: u64,
    url: String,
    origin: String,
    agent: bool,
}

struct Pending {
    source: Source,
    callback: BeforeDownloadCallback,
    host_permission: bool,
}

struct Download {
    url: String,
    filename: String,
    agent_tab: Option<i32>,
    pending: Option<Pending>,
    reserved: Option<PathBuf>,
}

#[derive(Default)]
struct Downloads {
    desktop: Option<Settings>,
    agent: Settings,
    items: BTreeMap<u32, Download>,
    generated_requests: VecDeque<(u64, Source)>,
    generated_hasher: RandomState,
}

impl Downloads {
    fn policy(&self, agent: bool) -> Policy {
        let desktop = self.desktop.as_ref().map(|settings| settings.policy);
        if agent {
            desktop.map_or(self.agent.policy, |policy| policy.max(self.agent.policy))
        } else {
            desktop.unwrap_or_default()
        }
    }

    fn generated_key(&self, tab_id: i32, url: &str) -> u64 {
        let url = url.split_once('#').map_or(url, |(url, _)| url);
        self.generated_hasher.hash_one((tab_id, url))
    }
}

thread_local! { static DOWNLOADS: RefCell<Downloads> = RefCell::default(); }

struct SaveAsDialog {
    agent: bool,
    window: Option<isize>,
    cancelled: bool,
}

impl SaveAsDialog {
    fn cancel(&mut self) {
        self.cancelled = true;
        if let Some(window) = self.window {
            unsafe { PostMessageW(window as HWND, WM_CLOSE, 0, 0) };
        }
    }
}

struct SaveAsState {
    dialog: Option<SaveAsDialog>,
    shutting_down: bool,
    pending_agent_releases: usize,
}

static SAVE_AS: Mutex<SaveAsState> = Mutex::new(SaveAsState {
    dialog: None,
    shutting_down: false,
    pending_agent_releases: 0,
});

pub(super) fn shutdown() {
    // Save As can block the CEF UI queue until its native dialog closes.
    let mut state = SAVE_AS.lock().expect("Save As dialog state");
    state.shutting_down = true;
    if let Some(dialog) = &mut state.dialog {
        dialog.cancel();
    }
}

pub(super) fn begin_agent_release() {
    let mut state = SAVE_AS.lock().expect("Save As dialog state");
    // An already queued approval may reach the UI thread ahead of the release.
    state.pending_agent_releases += 1;
    if let Some(dialog) = state.dialog.as_mut().filter(|dialog| dialog.agent) {
        dialog.cancel();
    }
}

pub(super) fn finish_agent_release() {
    SAVE_AS.lock().expect("Save As dialog state").pending_agent_releases -= 1;
}

unsafe extern "system" fn save_as_hook(child: HWND, message: u32, _: WPARAM, _: LPARAM) -> usize {
    if matches!(message, WM_INITDIALOG | WM_DESTROY) {
        let mut state = SAVE_AS.lock().expect("Save As dialog state");
        if let Some(dialog) = &mut state.dialog {
            if message == WM_INITDIALOG {
                let window = unsafe { GetParent(child) };
                dialog.window = (!window.is_null()).then_some(window as isize);
                if dialog.cancelled {
                    dialog.cancel();
                }
            } else {
                dialog.window = None;
            }
        }
    }
    0
}

pub(super) fn configure(args: &Json, from_host: bool) -> Result<(), String> {
    let policy = match args["downloadPolicy"].as_str() {
        Some("allow") => Policy::Allow,
        None | Some("ask") => Policy::Ask,
        Some("block") => Policy::Block,
        Some(_) => return Err("Invalid download policy".into()),
    };
    let directory = args["downloadDirectory"]
        .as_str()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    if directory.as_ref().is_some_and(|path| !path.is_absolute()) {
        return Err("The download directory must be absolute".into());
    }
    DOWNLOADS.with_borrow_mut(|state| {
        let settings = Settings {
            policy,
            directory,
            ask_where: args["askWhereToSave"] == true,
        };
        if from_host {
            state.agent = settings;
        } else {
            state.desktop = Some(settings);
        }
    });
    if policy == Policy::Block {
        cancel_matching(
            |pending| !from_host || pending.source.agent,
            "was blocked by Browser permissions",
        );
    }
    Ok(())
}

fn source(browser: &Browser) -> Option<Source> {
    let tab_id = browser.identifier();
    let url = CefString::from(&browser.main_frame()?.url()).to_string();
    let origin = http_url(&url)?.origin().ascii_serialization();
    STATE.with_borrow(|state| {
        let tab = state.tabs.get(&tab_id)?;
        (!state.closing && tab.origin.as_deref() == Some(origin.as_str())).then_some(Source {
            tab_id,
            document: tab.document,
            url,
            origin,
            agent: state.agent_tab == Some(tab_id),
        })
    })
}

fn generated_url(url: &str, source: &Source) -> bool {
    if let Some(inner) = url.strip_prefix("blob:") {
        return http_url(inner)
            .is_some_and(|url| url.origin().ascii_serialization() == source.origin);
    }
    url.starts_with("data:")
}

fn web_url(url: &str) -> Option<url::Url> {
    let (scheme, _) = url.split_once(':')?;
    if matches!(scheme, "http" | "https") {
        http_url(url)
    } else {
        None
    }
}

pub(super) fn offers_context_save(browser: &Browser, url: &str) -> bool {
    source(browser).is_some_and(|source| web_url(url).is_some() || generated_url(url, &source))
}

pub(super) fn start_context_save(browser: &Browser, url: &str) -> Result<(), String> {
    let host = browser.host().ok_or("The Browser tab is unavailable")?;
    if !can_download(browser, url) {
        return Err("The image is unavailable for download".into());
    }
    host.start_download(Some(&CefString::from(url)));
    Ok(())
}

pub(super) fn can_download(browser: &Browser, url: &str) -> bool {
    let Some(source) = source(browser) else {
        return false;
    };
    if web_url(url).is_some() {
        return true;
    }
    if !generated_url(url, &source) {
        return false;
    }
    DOWNLOADS.with_borrow_mut(|state| {
        let key = state.generated_key(source.tab_id, url);
        if state.generated_requests.len() >= MAX_GENERATED_REQUESTS {
            state.generated_requests.pop_front();
        }
        state.generated_requests.push_back((key, source));
    });
    true
}

fn download_address(url: &str, source: &Source) -> Option<(String, String)> {
    if let Some(mut url) = web_url(url) {
        url.set_fragment(None);
        return (url.as_str().len() <= 2_048)
            .then(|| (url.to_string(), url.origin().ascii_serialization()));
    }
    if !generated_url(url, source) {
        return None;
    }
    let matched = DOWNLOADS.with_borrow_mut(|state| {
        let key = state.generated_key(source.tab_id, url);
        let index = state
            .generated_requests
            .iter()
            .position(|(recorded, _)| *recorded == key)?;
        state
            .generated_requests
            .remove(index)
            .map(|(_, recorded)| recorded)
    });
    (matched.as_ref() == Some(source)).then(|| (source.origin.clone(), source.origin.clone()))
}

fn filename(suggested: &str) -> String {
    let name = Path::new(suggested)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if name.is_empty()
        || name.encode_utf16().count() > 240
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem[3..].chars().count() == 1)
    {
        return "download".into();
    }
    name.into()
}

pub(super) fn begin(
    browser: &Browser,
    item: &DownloadItem,
    name: &CefString,
    callback: BeforeDownloadCallback,
) {
    let Some(source) = source(browser) else {
        return;
    };
    let Some((url, origin)) = download_address(&CefString::from(&item.url()).to_string(), &source)
    else {
        return;
    };
    let tab_id = source.tab_id;
    let id = item.id();
    let filename = filename(&name.to_string());
    let policy = DOWNLOADS.with_borrow(|state| state.policy(source.agent));
    let host_permission = source.agent && policy == Policy::Ask;
    STATE.with_borrow_mut(|state| {
        if let Some(tab) = state.tabs.get_mut(&tab_id) {
            tab.download_denial = None;
        }
    });
    let record = Download {
        url,
        filename: filename.clone(),
        agent_tab: source.agent.then_some(tab_id),
        reserved: None,
        pending: Some(Pending {
            source,
            callback,
            host_permission,
        }),
    };
    report(id, &record, "progressing", "");
    DOWNLOADS.with_borrow_mut(|state| {
        state.items.insert(id, record);
    });
    match policy {
        Policy::Block => refuse(id, "was blocked by Browser permissions"),
        Policy::Allow => resolve(id, true),
        Policy::Ask if host_permission => send(json!({"type":"agent","message":{
            "event":"browser:permission", "id":PERMISSION_OFFSET + u64::from(id), "tabId":tab_id,
            "request":{"kind":"download","origin":origin,"filename":filename}
        }})),
        Policy::Ask => {
            let allowed = visible_window(tab_id).is_some_and(|window| {
                let body = format!("Download {filename} from {origin}?");
                let body: Vec<u16> = body.encode_utf16().chain(Some(0)).collect();
                let title: Vec<u16> = "Browser download".encode_utf16().chain(Some(0)).collect();
                unsafe {
                    MessageBoxW(
                        window,
                        body.as_ptr(),
                        title.as_ptr(),
                        MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                    ) == IDYES
                }
            });
            resolve(id, allowed);
        }
    }
}

fn visible_window(tab_id: i32) -> Option<HWND> {
    STATE.with_borrow(|state| {
        let tab = state.tabs.get(&tab_id)?;
        (state.panel_visible
            && state.visible_tab == Some(tab_id)
            && unsafe { IsWindowVisible(tab.surface) } != 0)
            .then_some(state.parent)
    })
}

fn desktop_window() -> Option<HWND> {
    let parent = STATE
        .with_borrow(|state| (!state.closing && !state.parent.is_null()).then_some(state.parent))?;
    let window = unsafe { GetAncestor(parent, GA_ROOT) };
    (!window.is_null()).then_some(window)
}

pub(super) fn choose_document_save(suggested: &str) -> io::Result<Option<PathBuf>> {
    let window = desktop_window()
        .ok_or_else(|| io::Error::other("The Desktop window is unavailable"))?;
    let directory = DOWNLOADS.with_borrow(|state| state.desktop.as_ref()?.directory.clone());
    save_as(window, &destination(directory, suggested)?, false)
}

pub(super) fn permission(args: &Json) {
    let Some(id) = args["id"]
        .as_u64()
        .and_then(|id| id.checked_sub(PERMISSION_OFFSET))
        .and_then(|id| u32::try_from(id).ok())
    else {
        return;
    };
    if DOWNLOADS.with_borrow(|state| {
        state
            .items
            .get(&id)
            .and_then(|entry| entry.pending.as_ref())
            .is_some_and(|pending| pending.host_permission)
    }) {
        resolve(id, args["choice"] == "once");
    }
}

fn resolve(id: u32, allowed: bool) {
    if !allowed {
        refuse(id, "was not approved");
        return;
    }
    let Some((valid, directory, ask_where, name, agent)) = DOWNLOADS.with_borrow(|state| {
        let record = state.items.get(&id)?;
        let pending = record.pending.as_ref()?;
        let agent = pending.source.agent;
        let settings = if agent {
            Some(&state.agent)
        } else {
            state.desktop.as_ref()
        };
        let valid = still_allowed(state, pending);
        Some((
            valid,
            settings
                .and_then(|settings| settings.directory.clone())
                .or_else(|| state.desktop.as_ref()?.directory.clone()),
            settings.is_some_and(|settings| settings.ask_where)
                || state
                    .desktop
                    .as_ref()
                    .is_some_and(|settings| settings.ask_where),
            record.filename.clone(),
            agent,
        ))
    }) else {
        return;
    };
    if !valid {
        refuse(id, "lost its originating page");
        return;
    }
    let Ok(mut path) = destination(directory, &name) else {
        refuse(id, "could not reserve a save path");
        return;
    };
    DOWNLOADS.with_borrow_mut(|state| {
        if let Some(entry) = state.items.get_mut(&id) {
            entry.reserved = Some(path.clone());
            if let Some(pending) = entry.pending.as_mut() {
                pending.host_permission = false;
            }
        }
    });
    if ask_where {
        let Some(window) = desktop_window() else {
            refuse(id, "lost its Desktop window before Save As");
            return;
        };
        path = match save_as(window, &path, agent) {
            Ok(Some(chosen)) => chosen,
            Ok(None) => {
                refuse(id, "was cancelled in Save As");
                return;
            }
            Err(error) => {
                refuse(id, &format!("could not open the Save As dialog: {error}"));
                return;
            }
        };
    }
    let callback = DOWNLOADS.with_borrow_mut(|state| {
        let pending = state.items.get(&id)?.pending.as_ref()?;
        if !still_allowed(state, pending)
            || state.items.iter().any(|(active, entry)| {
                *active != id
                    && entry
                        .reserved
                        .as_ref()
                        .is_some_and(|reserved| same_destination(reserved, &path))
            })
        {
            return None;
        }
        let entry = state.items.get_mut(&id)?;
        let callback = entry.pending.take()?.callback;
        entry.reserved = Some(path.clone());
        Some(callback)
    });
    if let Some(callback) = callback {
        callback.cont(Some(&CefString::from(path.to_string_lossy().as_ref())), 0);
    } else {
        refuse(id, "lost its originating page or a free save path");
    }
}

fn still_allowed(state: &Downloads, pending: &Pending) -> bool {
    state.policy(pending.source.agent) != Policy::Block
        && browser_for(pending.source.tab_id)
            .and_then(|browser| source(&browser))
            .as_ref()
            == Some(&pending.source)
}

fn save_as(window: HWND, initial: &Path, agent: bool) -> io::Result<Option<PathBuf>> {
    let mut path: Vec<u16> = initial.as_os_str().encode_wide().collect();
    if path.len() >= 32_768 {
        return Err(io::Error::other("The suggested download path is too long"));
    }
    path.resize(32_768, 0);
    let extension: Vec<u16> = initial
        .extension()
        .into_iter()
        .flat_map(OsStrExt::encode_wide)
        .chain(Some(0))
        .collect();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: window,
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrDefExt: extension.as_ptr(),
        Flags: OFN_ENABLEHOOK | OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        lpfnHook: Some(save_as_hook),
        ..Default::default()
    };
    {
        let mut state = SAVE_AS.lock().expect("Save As dialog state");
        if state.shutting_down || (agent && state.pending_agent_releases > 0) {
            return Ok(None);
        }
        if state.dialog.is_some() {
            return Err(io::Error::other("A Save As dialog is already open"));
        }
        state.dialog = Some(SaveAsDialog { agent, window: None, cancelled: false });
    }
    let selected = unsafe { GetSaveFileNameW(&mut dialog) } != 0;
    let error = if selected { 0 } else { unsafe { CommDlgExtendedError() } };
    {
        let mut state = SAVE_AS.lock().expect("Save As dialog state");
        if state.dialog.take().expect("active Save As dialog").cancelled {
            return Ok(None);
        }
    }
    if !selected {
        return if error == 0 {
            Ok(None)
        } else {
            Err(io::Error::other(format!(
                "Windows Save As failed ({error})"
            )))
        };
    }
    let length = path
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(path.len());
    let chosen = PathBuf::from(OsString::from_wide(&path[..length]));
    if !chosen.is_absolute() {
        return Err(io::Error::other("Windows returned an invalid save path"));
    }
    Ok(Some(chosen))
}

fn default_directory() -> io::Result<PathBuf> {
    let mut path = ptr::null_mut();
    let status =
        unsafe { SHGetKnownFolderPath(&FOLDERID_Downloads, 0, ptr::null_mut(), &mut path) };
    if status < 0 || path.is_null() {
        return Err(io::Error::other("Windows Downloads folder is unavailable"));
    }
    let directory = unsafe {
        let length = (0..).take_while(|offset| *path.add(*offset) != 0).count();
        let value = OsString::from_wide(std::slice::from_raw_parts(path, length));
        CoTaskMemFree(path.cast());
        PathBuf::from(value)
    };
    Ok(directory)
}

fn destination(directory: Option<PathBuf>, filename: &str) -> io::Result<PathBuf> {
    let directory = match directory {
        Some(directory) => directory,
        None => default_directory()?,
    };
    fs::create_dir_all(&directory)?;
    let (stem, extension) = filename
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or((filename, ""), |(stem, ext)| (stem, ext));
    for suffix in 0..1_000 {
        let name = if suffix == 0 {
            filename.to_owned()
        } else if extension.is_empty() {
            format!("{stem} ({suffix})")
        } else {
            format!("{stem} ({suffix}).{extension}")
        };
        let path = directory.join(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let reserved = DOWNLOADS.with_borrow(|state| {
            state.items.values().any(|entry| {
                entry
                    .reserved
                    .as_ref()
                    .is_some_and(|other| same_destination(other, &path))
            })
        });
        if !reserved {
            return Ok(path);
        }
    }
    Err(io::Error::other("No free download filename"))
}

fn same_destination(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn report(id: u32, entry: &Download, state: &str, path: &str) {
    send(
        json!({"type":"event","event":"hydra-desktop:cef-download","value":{
            "id":id,"url":entry.url,"filename":entry.filename,"state":state,"path":path,"agentTabId":entry.agent_tab
        }}),
    );
}

fn refuse(id: u32, reason: &str) {
    let Some(mut entry) = DOWNLOADS.with_borrow_mut(|state| state.items.remove(&id)) else {
        return;
    };
    if let Some(pending) = entry.pending.take() {
        if pending.host_permission {
            send(
                json!({"type":"agent","message":{"event":"browser:permission-cancelled","id":PERMISSION_OFFSET + u64::from(id)}}),
            );
        }
        STATE.with_borrow_mut(|state| {
            if let Some(tab) = state
                .tabs
                .get_mut(&pending.source.tab_id)
                .filter(|tab| tab.document == pending.source.document)
            {
                tab.download_denial = Some(format!(
                    "BROWSER_POLICY_DENIED: Download {:?} {reason}.",
                    entry.filename
                ));
            }
        });
    }
    report(id, &entry, "cancelled", "");
}

fn cancel_matching(matches: impl Fn(&Pending) -> bool, reason: &str) {
    let ids: Vec<_> = DOWNLOADS.with_borrow(|state| {
        state
            .items
            .iter()
            .filter_map(|(id, entry)| {
                entry
                    .pending
                    .as_ref()
                    .filter(|pending| matches(pending))
                    .map(|_| *id)
            })
            .collect()
    });
    for id in ids {
        refuse(id, reason);
    }
}

pub(super) fn cancel_pending(tab_id: Option<i32>) {
    DOWNLOADS.with_borrow_mut(|state| {
        state
            .generated_requests
            .retain(|(_, source)| tab_id.is_some_and(|id| id != source.tab_id))
    });
    cancel_matching(
        |pending| tab_id.is_none_or(|id| id == pending.source.tab_id),
        "lost its originating page",
    );
}

pub(super) fn changed_url(tab_id: i32, url: &str) {
    DOWNLOADS.with_borrow_mut(|state| {
        state
            .generated_requests
            .retain(|(_, source)| source.tab_id != tab_id || source.url == url)
    });
    cancel_matching(
        |pending| pending.source.tab_id == tab_id && pending.source.url != url,
        "lost its originating page",
    );
}

pub(super) fn denial(tab_id: i32) -> Option<String> {
    STATE.with_borrow(|state| state.tabs.get(&tab_id)?.download_denial.clone())
}

pub(super) fn updated(item: &DownloadItem) {
    if item.is_valid() == 0 {
        return;
    }
    let state = if item.is_complete() != 0 {
        "completed"
    } else if item.is_interrupted() != 0 {
        "interrupted"
    } else if item.is_canceled() != 0 {
        "cancelled"
    } else {
        return;
    };
    let id = item.id();
    let Some(entry) = DOWNLOADS.with_borrow_mut(|state| state.items.remove(&id)) else {
        return;
    };
    if entry
        .pending
        .as_ref()
        .is_some_and(|pending| pending.host_permission)
    {
        send(
            json!({"type":"agent","message":{"event":"browser:permission-cancelled","id":PERMISSION_OFFSET + u64::from(id)}}),
        );
    }
    let path = if state == "completed" {
        CefString::from(&item.full_path()).to_string()
    } else {
        String::new()
    };
    report(id, &entry, state, &path);
}
