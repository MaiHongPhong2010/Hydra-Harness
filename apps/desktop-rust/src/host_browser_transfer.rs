//! Snapshot session-authorized local files and bind uploads to one observed Browser input.

use hydra_desktop_rust::files::WorkspaceFiles;
use serde_json::{json, Value};
use std::{future::Future, io::Read, path::Path};
use tokio::sync::watch;

use super::super::{file_store, fs_tools};

/// Deployment limits applied before staging any Browser file payload.
#[derive(Clone, Copy)]
pub(in super::super) struct Limits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

/// Immutable copies used by CEF and references available to the session event owner.
pub(in super::super) struct Prepared {
    pub args: Value,
    pub names: Vec<String>,
    pub references: Vec<file_store::FileReference>,
}

/// Model file arguments are separate from tickets issued by the live worker.
pub(in super::super) fn source_paths(method: &str, args: &Value) -> Result<Vec<String>, String> {
    match method {
        "upload_file" => Ok(vec![args["filePath"]
            .as_str()
            .filter(|path| !path.is_empty() && !path.contains('\0'))
            .ok_or("Choose a local file to upload")?
            .to_owned()]),
        "drop" | "lab_act" => args["filePaths"]
            .as_array()
            .ok_or("File drop paths must be an array")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|path| !path.is_empty() && !path.contains('\0'))
                    .map(str::to_owned)
                    .ok_or_else(|| "Choose local files for this drop".into())
            })
            .collect(),
        _ => Err("This Browser action does not transfer files".into()),
    }
}

/// Run after upload permission and workspace-read authorization, on a blocking worker.
/// A no-link file handle supplies both content and the metadata checked before publication.
pub(in super::super) fn stage(
    profile: &Path,
    root: &Path,
    cwd: &Path,
    method: &str,
    mut args: Value,
    limits: Limits,
    cancel: &watch::Receiver<bool>,
) -> Result<Prepared, String> {
    let paths = source_paths(method, &args)?;
    if limits.max_files == 0
        || limits.max_file_bytes == 0
        || limits.max_total_bytes == 0
        || paths.len() > limits.max_files
    {
        return Err("Browser file transfer exceeds the configured file count".into());
    }
    let files = WorkspaceFiles::open(root.to_owned()).map_err(|error| error.to_string())?;
    let mut names = Vec::with_capacity(paths.len());
    let mut references = Vec::with_capacity(paths.len());
    let mut private = Vec::with_capacity(paths.len());
    let mut total = 0_u64;
    for argument in paths {
        canceled(cancel)?;
        let path =
            fs_tools::target_in(&files, cwd, &argument).map_err(|error| error.to_string())?;
        let mut input = files
            .open_confined(&path)
            .map_err(|error| error.to_string())?;
        let before =
            WorkspaceFiles::metadata_from_handle(&input).map_err(|error| error.to_string())?;
        total = total
            .checked_add(before.bytes)
            .filter(|total| *total <= limits.max_total_bytes)
            .ok_or("Browser files exceed the configured total byte limit")?;
        if before.bytes > limits.max_file_bytes {
            return Err("Browser file exceeds the configured per-file byte limit".into());
        }
        let leaf = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Browser file must have a UTF-8 filename")?;
        let mut staged =
            file_store::StagedFile::new(profile, Some(leaf)).map_err(|error| error.to_string())?;
        let mut received = 0_u64;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            canceled(cancel)?;
            let count = input.read(&mut buffer).map_err(|error| error.to_string())?;
            if count == 0 {
                break;
            }
            received = received
                .checked_add(count as u64)
                .filter(|bytes| *bytes <= before.bytes)
                .ok_or("Browser file changed while preparing its upload")?;
            staged
                .append(&buffer[..count])
                .map_err(|error| error.to_string())?;
        }
        let after =
            WorkspaceFiles::metadata_from_handle(&input).map_err(|error| error.to_string())?;
        if received != before.bytes
            || after.bytes != before.bytes
            || after.version != before.version
        {
            return Err("Browser file changed while preparing its upload".into());
        }
        canceled(cancel)?;
        let reference = staged.finish().map_err(|error| error.to_string())?;
        let alias =
            file_store::readable_path(profile, &reference).map_err(|error| error.to_string())?;
        names.push(reference.name.clone());
        private.push(
            alias
                .to_str()
                .ok_or("Browser file path must be UTF-8")?
                .to_owned(),
        );
        references.push(reference);
    }
    let fields = args
        .as_object_mut()
        .ok_or("Browser transfer arguments must be an object")?;
    for key in ["hostTransferApproved", "expectedOrigin", "uploadTicket"] {
        fields.remove(key);
    }
    if method == "upload_file" {
        fields.insert("filePath".into(), json!(private[0]));
    } else {
        fields.insert("filePaths".into(), json!(private));
    }
    Ok(Prepared {
        args,
        names,
        references,
    })
}

fn canceled(cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() {
        Err("Browser file transfer canceled".into())
    } else {
        Ok(())
    }
}

/// Obtain a single-use ticket for the live input after the Host approves the exact files.
/// The worker checks document, frame, input and origin again when consuming this ticket.
pub(in super::super) async fn authorize<F, Fut>(
    mut args: Value,
    method: &str,
    mut call: F,
) -> Result<Value, String>
where
    F: FnMut(&'static str, Value) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let files = source_paths(method, &args)?;
    if files.is_empty() {
        return Ok(args);
    }
    if files.iter().any(|path| !Path::new(path).is_absolute()) {
        return Err("Prepared Browser files must have absolute private paths".into());
    }
    let index = args["index"]
        .as_u64()
        .filter(|index| *index > 0)
        .ok_or("Observe the Browser file input or drop target first")?;
    let mut request = json!({"index":index,"drop":method!="upload_file"});
    for field in ["tabId", "document", "frame"] {
        if let Some(value) = args.get(field) {
            request[field] = value.clone();
        }
    }
    let target = call("get_upload_target", request).await?;
    let tab = target["tabId"]
        .as_u64()
        .filter(|tab| *tab > 0)
        .ok_or("The Browser upload target is unavailable")?;
    if args["tabId"]
        .as_u64()
        .is_some_and(|expected| expected != tab)
        || target["frame"] != args["frame"]
    {
        return Err("The approved Browser upload tab or frame changed".into());
    }
    let origin = target["origin"]
        .as_str()
        .ok_or("The Browser upload origin is unavailable")?;
    let url = reqwest::Url::parse(origin).map_err(|_| "The Browser upload origin is invalid")?;
    if !matches!(url.scheme(), "http" | "https") || url.origin().ascii_serialization() != origin {
        return Err("The Browser upload origin is invalid".into());
    }
    let ticket = target["uploadTicket"]
        .as_str()
        .filter(|ticket| !ticket.is_empty() && ticket.len() <= 128)
        .ok_or("The Browser upload ticket is unavailable")?;
    args["tabId"] = tab.into();
    args["expectedOrigin"] = origin.into();
    args["uploadTicket"] = ticket.into();
    args["hostTransferApproved"] = true.into();
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits {
            max_files: 2,
            max_file_bytes: 1024,
            max_total_bytes: 1536,
        }
    }
    fn signal() -> watch::Receiver<bool> {
        watch::channel(false).1
    }

    #[test]
    fn workspace_file_is_copied_before_the_source_can_be_replaced() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("evidence.bin");
        std::fs::write(&source, b"approved bytes").unwrap();
        let prepared = stage(
            profile.path(),
            workspace.path(),
            workspace.path(),
            "upload_file",
            json!({"filePath":source,"index":7,"uploadTicket":"spoof","hostTransferApproved":true}),
            limits(),
            &signal(),
        )
        .unwrap();
        std::fs::write(&source, b"replacement").unwrap();
        assert_eq!(prepared.names, ["evidence.bin"]);
        assert_eq!(prepared.references[0].bytes, 14);
        assert_eq!(
            std::fs::read(prepared.args["filePath"].as_str().unwrap()).unwrap(),
            b"approved bytes"
        );
        assert!(prepared.args.get("uploadTicket").is_none());
        assert!(prepared.args.get("hostTransferApproved").is_none());
    }

    #[test]
    fn workspace_escape_links_limits_and_cancellation_never_supply_a_worker_path() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("large"), vec![0_u8; 1025]).unwrap();
        std::fs::write(outside.path().join("secret"), b"secret").unwrap();
        std::fs::hard_link(
            outside.path().join("secret"),
            workspace.path().join("linked"),
        )
        .unwrap();
        for path in [
            outside.path().join("secret").to_str().unwrap(),
            "../secret",
            "large",
            "linked",
        ] {
            assert!(
                stage(
                    profile.path(),
                    workspace.path(),
                    workspace.path(),
                    "upload_file",
                    json!({"filePath":path,"index":7}),
                    limits(),
                    &signal()
                )
                .is_err(),
                "{path}"
            );
        }
        let cancel = watch::channel(true).1;
        assert!(stage(
            profile.path(),
            workspace.path(),
            workspace.path(),
            "upload_file",
            json!({"filePath":"any","index":7}),
            limits(),
            &cancel
        )
        .is_err());
    }

    #[tokio::test]
    async fn file_input_ticket_is_bound_to_the_observed_tab_and_origin() {
        let path = std::env::current_dir().unwrap().join("staged.txt");
        let args = json!({"filePath":path,"index":7,"tabId":9});
        let result = authorize(args.clone(), "upload_file", |method, args| async move {
            assert_eq!(method, "get_upload_target");
            assert_eq!(args, json!({"index":7,"drop":false,"tabId":9}));
            Ok(json!({"tabId":9,"origin":"https://upload.test","uploadTicket":"17"}))
        })
        .await
        .unwrap();
        assert_eq!(result["expectedOrigin"], "https://upload.test");
        assert_eq!(result["hostTransferApproved"], true);
        for reply in [
            json!({"tabId":10,"origin":"https://upload.test","uploadTicket":"17"}),
            json!({"tabId":9,"origin":"file:///private","uploadTicket":"17"}),
            json!({"tabId":9,"origin":"https://upload.test/path","uploadTicket":"17"}),
            json!({"tabId":9,"origin":"https://upload.test"}),
        ] {
            assert!(
                authorize(args.clone(), "upload_file", move |_, _| std::future::ready(
                    Ok(reply.clone())
                ))
                .await
                .is_err()
            );
        }
    }
}
