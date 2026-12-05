//! Select one Host-approved file through a currently observed WebView2 input.
use super::{Page, agent::cdp};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cell::Cell, fs::{File, OpenOptions}, os::windows::{fs::OpenOptionsExt, io::AsRawHandle}, path::Path};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, GetFinalPathNameByHandleW};
use wry::WebViewExtWindows;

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

fn approved_file(path: &str) -> Result<File, String> {
    if path.is_empty() || path.len() > 32_768 || path.contains('\0') || !Path::new(path).is_absolute() {
        return Err("Upload requires an absolute Windows file path".into());
    }
    let file = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path)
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
    let comparable = final_path.strip_prefix(r"\\?\UNC\").map(|tail| format!(r"\\{tail}"))
        .unwrap_or_else(|| final_path.strip_prefix(r"\\?\").unwrap_or(&final_path).into());
    if final_path != path && comparable != path {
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

fn current(page: &Page, request: &Upload, uploads: &Cell<bool>) -> bool {
    let control_revision = page.signals.control_revision.get();
    uploads.get() && page.id == request.tab_id && page.signals.document.get() == request.expected_document
        && control_revision != u32::MAX && control_revision == request.expected_control_revision
        && !page.signals.paused.get() && !page.signals.loading.get()
        && page.view.url().ok().and_then(|url| tauri::Url::parse(&url).ok())
            .is_some_and(|url| matches!(url.scheme(), "http" | "https")
                && url.origin().ascii_serialization() == request.expected_origin)
}

pub(super) fn perform(page: &Page, tab: u32, uploads: &Cell<bool>, args: &Value) -> Result<Value, String> {
    let request = serde_json::from_value::<Upload>(args.clone()).map_err(|_| "The Host upload target is incomplete")?;
    if request.tab_id != tab || !current(page, &request, uploads) {
        return Err("The upload target or tab control changed. Observe the page and request approval again.".into());
    }
    // Hold a read-only handle that excludes writers and renames until Chromium selects the file.
    let _file = approved_file(&request.file_path)?;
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
        if !input || !current(page, &request, uploads) {
            return Err("The upload input changed. Observe the page again.".to_owned());
        }
        let valid = call("Runtime.callFunctionOn", json!({
            "objectId":object, "functionDeclaration":"function(){return this.isConnected && !this.matches(':disabled') && this.type === 'file'}",
            "returnByValue":true,
        }))?;
        if valid.pointer("/result/value") != Some(&Value::Bool(true)) || !current(page, &request, uploads) {
            return Err("The upload input is unavailable. Observe the page again.".into());
        }
        call("DOM.setFileInputFiles", json!({"files":[request.file_path],"objectId":object}))?;
        if !current(page, &request, uploads) {
            return Err("The upload document changed during file selection".into());
        }
        let filename = Path::new(&request.file_path).file_name().and_then(|name| name.to_str()).unwrap_or("file");
        Ok(json!({"success":true,"message":format!("Selected {filename} through input [{}].",request.index)}))
    })();
    let _ = cdp(&browser, "Runtime.releaseObject", json!({"objectId":object}));
    result
}
