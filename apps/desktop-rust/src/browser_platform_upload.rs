//! Select one Host-approved file through a currently observed WebView2 input.
use super::{Page, agent::cdp};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cell::Cell, fs::{File, OpenOptions}, os::windows::{fs::OpenOptionsExt, io::AsRawHandle}, path::{Path, PathBuf}};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, GetFinalPathNameByHandleW};
use wry::WebViewExtWindows;

#[path = "browser_upload_spool.rs"]
mod spool;
#[path = "browser_upload_source.rs"]
mod source;

pub(super) fn shutdown() { spool::shutdown(); }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Upload {
    tab_id: u32,
    expected_document: u32,
    expected_control_revision: u32,
    expected_origin: String,
    index: u64,
    file_path: String,
}

fn final_path_matches(path: &str, final_path: &str, distro: Option<&str>) -> bool {
    if let Some(distro) = distro {
        return crate::wsl_share::linux_path(distro, final_path).is_ok_and(|linux| linux == path);
    }
    let comparable = final_path.strip_prefix(r"\\?\UNC\").map(|tail| format!(r"\\{tail}"))
        .unwrap_or_else(|| final_path.strip_prefix(r"\\?\").unwrap_or(final_path).into());
    final_path == path || comparable == path
}

fn approved_file(path: &str) -> Result<File, String> {
    let invalid_path = "Upload requires an absolute Windows file path";
    if path.is_empty() || path.len() > 32_768 || path.contains('\0') {
        return Err(invalid_path.into());
    }
    let native = PathBuf::from(path);
    if !native.is_absolute() || native.as_os_str().len() > 32_768 {
        return Err("Upload requires an absolute Windows file path".into());
    }
    pin_file(&native, |resolved| final_path_matches(path, resolved, None))
}

fn pin_file(native: &Path, matches: impl FnOnce(&str) -> bool) -> Result<File, String> {
    let file = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(native)
        .map_err(|_| "The approved upload file cannot be read")?;
    if !file.metadata().map_err(|_| "The approved upload file is unavailable")?.is_file() {
        return Err("Upload requires a readable regular file".into());
    }
    let mut final_path = vec![0u16; 32_768];
    // The live file handle pins the selected file while Windows resolves its final path.
    let length = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), final_path.as_mut_ptr(), final_path.len() as u32, 0) } as usize;
    if length == 0 || length >= final_path.len() {
        return Err("The approved upload file path is unavailable".into());
    }
    let final_path = String::from_utf16(&final_path[..length]).map_err(|_| "The upload file path is unavailable")?;
    if !matches(&final_path) {
        return Err("The approved upload path changed. Request approval again.".into());
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_request_requires_the_approved_control_revision() {
        let request = json!({"tabId":1,"expectedDocument":2,"expectedOrigin":"https://example.com",
            "expectedControlRevision":0,"index":320,"filePath":"C:\\approved.txt"});
        assert_eq!(serde_json::from_value::<Upload>(request.clone()).unwrap().expected_control_revision, 0);
        let mut missing = request.clone();
        missing.as_object_mut().unwrap().remove("expectedControlRevision");
        assert!(serde_json::from_value::<Upload>(missing).is_err());
        for invalid in [json!(null), json!(-1), json!(4294967296u64)] {
            let mut request = request.clone(); request["expectedControlRevision"] = invalid;
            assert!(serde_json::from_value::<Upload>(request).is_err());
        }
    }

    #[test]
    fn wsl_final_path_requires_the_approved_linux_path_in_the_selected_distro() {
        let linux = "/home/Phong/approved tiếng Việt.txt";
        for native in [
            r"\\wsl.localhost\Ubuntu Test\home\Phong\approved tiếng Việt.txt",
            r"\\?\UNC\WSL$\UBUNTU TEST\home\Phong\approved tiếng Việt.txt",
        ] {
            assert!(final_path_matches(linux, native, Some("Ubuntu Test")));
        }
        for native in [
            r"\\wsl.localhost\Other\home\Phong\approved tiếng Việt.txt",
            r"\\wsl.localhost\Ubuntu Test\home\Phong\other.txt",
            r"\\wsl.localhost\Ubuntu Test\home\phong\approved tiếng Việt.txt",
            r"\\other\Ubuntu Test\home\Phong\approved tiếng Việt.txt",
            r"\\?\GLOBALROOT\Device\approved.txt",
            r"D:\approved.txt",
        ] {
            assert!(!final_path_matches(linux, native, Some("Ubuntu Test")), "{native}");
        }
        for linux in [r"C:\approved.txt", r"\\wsl$\Other\home\approved.txt", "/home/../approved.txt", "/home//approved.txt", "/home/approved.txt:stream"] {
            assert!(crate::wsl_share::windows_path("Ubuntu Test", linux).is_err(), "{linux}");
        }
    }

    #[test]
    fn native_final_path_keeps_exact_windows_identity() {
        assert!(final_path_matches(r"C:\approved.txt", r"\\?\C:\approved.txt", None));
        assert!(final_path_matches(r"\\server\share\approved.txt", r"\\?\UNC\server\share\approved.txt", None));
        assert!(!final_path_matches(r"C:\approved.txt", r"\\?\C:\other.txt", None));
        assert!(!final_path_matches(r"C:\approved.txt", r"\\?\C:\Approved.txt", None));
    }

    #[test]
    fn approved_file_pins_one_existing_readable_file() {
        let directory = std::env::temp_dir().join(format!("hydra-upload-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("approved.txt");
        std::fs::write(&path, b"approved upload").unwrap();
        let canonical = path.canonicalize().unwrap();
        let file = approved_file(canonical.to_str().unwrap()).unwrap();
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        drop(file);
        assert!(approved_file(directory.to_str().unwrap()).is_err());
        assert!(approved_file(directory.join("missing.txt").to_str().unwrap()).is_err());
        assert!(approved_file("relative.txt").is_err());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }
}

fn current(page: &Page, request: &Upload, uploads: &Cell<bool>, wsl: Option<&crate::wsl_host::Environment>) -> bool {
    let control_revision = page.signals.control_revision.get();
    wsl.is_none_or(|environment| environment.is_running()) && uploads.get() && page.id == request.tab_id && page.signals.document.get() == request.expected_document
        && control_revision != u32::MAX && control_revision == request.expected_control_revision
        && !page.signals.paused.get() && !page.signals.loading.get()
        && page.view.url().ok().and_then(|url| tauri::Url::parse(&url).ok())
            .is_some_and(|url| matches!(url.scheme(), "http" | "https")
                && url.origin().ascii_serialization() == request.expected_origin)
}

fn prepare_snapshot(
    page: &Page, profile: &Path, name: &str,
    open: impl FnOnce(&spool::Cancellation) -> std::io::Result<File> + Send + 'static,
) -> Result<spool::Snapshot, String> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let cancellation = spool::start(profile, open, name, send.clone())?;
    let revoke = std::sync::Arc::clone(&cancellation);
    super::inflight::wake_on_revoke(&page.signals, Some(Box::new(move |error| {
        revoke.cancel();
        let _ = send.try_send(Err(error));
    })));
    let prepared = webview2_com::wait_with_pump(receive).map_err(|error| error.to_string()).and_then(|result| result);
    super::inflight::wake_on_revoke(&page.signals, None);
    if let Err(error) = super::inflight::check(&page.signals) {
        cancellation.cancel();
        return Err(error);
    }
    prepared.inspect_err(|_| cancellation.cancel())
}

/// Each file stays private until the complete set is ready to dispatch.
pub(super) struct DropFiles(Vec<spool::Snapshot>);

impl DropFiles {
    pub(super) fn retain(self) -> Result<Vec<PathBuf>, String> {
        self.0.into_iter().map(spool::retain).collect()
    }
}

pub(super) fn prepare_drop_files(
    page: &Page, profile: &Path, paths: &[String],
    wsl: Option<&crate::wsl_host::Environment>, check: impl Fn() -> Result<(), String>,
) -> Result<DropFiles, String> {
    let mut snapshots = Vec::with_capacity(paths.len());
    for path in paths {
        check()?;
        let name = Path::new(path).file_name().and_then(|name| name.to_str())
            .ok_or("Invalid drop filename")?;
        let snapshot = if let Some(environment) = wsl {
            let source = source::Source::new(path, environment)?;
            prepare_snapshot(page, profile, name, move |cancel| source.open(cancel))?
        } else {
            let path = path.clone();
            prepare_snapshot(page, profile, name, move |cancel| {
                cancel.check()?;
                approved_file(&path).map_err(std::io::Error::other)
            })?
        };
        snapshots.push(snapshot);
    }
    check()?;
    Ok(DropFiles(snapshots))
}

pub(super) fn perform(page: &Page, tab: u32, uploads: &Cell<bool>, args: &Value, wsl: Option<&crate::wsl_host::Environment>, profile: &Path) -> Result<Value, String> {
    let request = serde_json::from_value::<Upload>(args.clone()).map_err(|_| "The Host upload target is incomplete")?;
    if request.tab_id != tab || !current(page, &request, uploads, wsl) {
        return Err("The upload target or tab control changed. Observe the page and request approval again.".into());
    }
    super::inflight::check(&page.signals)?;
    let (_native_file, mut snapshot) = if let Some(environment) = wsl {
        let source = source::Source::new(&request.file_path, environment)?;
        let name = Path::new(&request.file_path).file_name().and_then(|name| name.to_str()).ok_or("Invalid upload filename")?;
        let snapshot = prepare_snapshot(page, profile, name, move |cancel| source.open(cancel))?;
        if !current(page, &request, uploads, wsl) {
            return Err("The upload target or tab control changed. Observe the page and request approval again.".into());
        }
        (None, Some(snapshot))
    } else { (Some(approved_file(&request.file_path)?), None) };
    let native_path = PathBuf::from(&request.file_path);
    let browser = unsafe { page.view.controller().CoreWebView2() }.map_err(|error| error.to_string())?;
    let call=|method:&str,args:Value|super::agent::cdp_with_dialog(&browser,method,args,&page.signals);
    let frame = call("Page.getFrameTree", json!({}))?;
    let frame_id = frame.pointer("/frameTree/frame/id").and_then(Value::as_str)
        .ok_or("The upload document has closed")?;
    let world = call("Page.createIsolatedWorld", json!({
        "frameId":frame_id,"worldName":"Hydra Agent"
    }))?;
    let context = world["executionContextId"].as_i64().ok_or("The upload document has closed")?;
    let command = json!({"method":"upload_input","index":request.index,"document":request.expected_document});
    let element = call("Runtime.evaluate", json!({
        "expression":format!("{}({command})",include_str!("browser_agent_page.js")),
        "contextId":context,"returnByValue":false,
    }))?;
    let object = element.pointer("/result/objectId").and_then(Value::as_str)
        .ok_or("Observe the page again and choose a current file input")?;
    let result = (|| {
        let description = call("DOM.describeNode", json!({"objectId":object}))?;
        let node = &description["node"];
        let input = node["nodeName"].as_str().is_some_and(|name| name.eq_ignore_ascii_case("input"))
            && node["attributes"].as_array().is_some_and(|attributes|
                attributes.chunks_exact(2).any(|attribute| attribute[0] == "type"
                    && attribute[1].as_str().is_some_and(|kind| kind.eq_ignore_ascii_case("file"))));
        if !input || !current(page, &request, uploads, wsl) {
            return Err("The upload input changed. Observe the page again.".to_owned());
        }
        let valid = call("Runtime.callFunctionOn", json!({
            "objectId":object, "functionDeclaration":"function(){return this.isConnected && !this.matches(':disabled') && this.type === 'file'}",
            "returnByValue":true,
        }))?;
        if valid.pointer("/result/value") != Some(&Value::Bool(true)) || !current(page, &request, uploads, wsl) {
            return Err("The upload input is unavailable. Observe the page again.".into());
        }
        super::inflight::check(&page.signals)?;
        // The change handler can retain File objects even if this CDP call is revoked or fails.
        let selected_path = if let Some(snapshot) = snapshot.take() { spool::retain(snapshot)? } else { native_path };
        call("DOM.setFileInputFiles", json!({"files":[selected_path],"objectId":object}))?;
        if !current(page, &request, uploads, wsl) {
            return Err("The upload document changed during file selection".into());
        }
        let filename = Path::new(&request.file_path).file_name().and_then(|name| name.to_str()).unwrap_or("file");
        Ok(json!({"success":true,"message":format!("Selected {filename} through input [{}].",request.index)}))
    })();
    let _ = cdp(&browser, "Runtime.releaseObject", json!({"objectId":object}));
    result
}
