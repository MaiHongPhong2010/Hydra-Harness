//! Exercise streamed file receipts, execution-world handles, and immutable source replay.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};

const BINARY: &[u8] = b"DO_NOT_INLINE_FILE_BYTES\0\xff\x80\r\n";
const NOTES: &[u8] = b"READ_VERBATIM_NOTES_SENTINEL\nSecond exact line.\n";
const FILE_PROMPT: &str = "Inspect the uploaded file handles without inlining their bytes.";

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn reference(name: &str, bytes: &[u8]) -> Value {
    json!({"attachmentId":format!("sha256:{}",digest(bytes)),"name":name,"bytes":bytes.len()})
}

fn alias(profile: &Path, file: &Value) -> PathBuf {
    let hash = file["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    profile
        .join("attachments")
        .join("v1")
        .join("files")
        .join(&hash[..2])
        .join(hash)
        .join(file["name"].as_str().unwrap())
}

async fn start(profile: &Path, assets: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>Native file upload receipts</title>",
    )
    .unwrap();
    start_host(profile, assets, endpoint).await
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let value = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(value["ok"], true, "{value}");
    value["value"].clone()
}

fn upload_url(origin: &str, session: &str, name: &str) -> reqwest::Url {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/session/uploadFileBinary")).unwrap();
    url.query_pairs_mut()
        .append_pair("sessionId", session)
        .append_pair("name", name);
    url
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
}

async fn upload(origin: &str, session: &str, name: &str, bytes: &[u8]) -> Value {
    let response = client()
        .post(upload_url(origin, session, name))
        .header("Origin", origin)
        .header("Content-Type", "application/octet-stream")
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let result = response.json::<Value>().await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert!(result["value"]["receiptId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    result["value"].clone()
}

fn file_input(session: &str, text: &str, receipts: &[Value]) -> Value {
    let mut input = prompt(session, text);
    input["content"].as_array_mut().unwrap().extend(
        receipts
            .iter()
            .map(|receipt| json!({"type":"file","receiptId":receipt["receiptId"]})),
    );
    input
}

async fn rejected(origin: &str, session: &str, receipt: &Value, reason: &str) {
    let result = rpc(
        origin,
        "session.prompt",
        &uuid::Uuid::new_v4().to_string(),
        file_input(
            session,
            "Reject this unavailable file receipt.",
            &[receipt.clone()],
        ),
    )
    .await;
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["code"], "attachment-error", "{result}");
    assert_eq!(result["error"]["details"]["reason"], reason, "{result}");
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let page = request(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(page["hasMore"], false);
    assert_eq!(page["projections"]["values"]["fileUploads"], true);
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn ended(origin: &str, session: &str, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, session).await;
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == turns {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn texts(call: &ModelCall) -> Vec<String> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .flat_map(|message| {
            if let Some(text) = message["content"].as_str() {
                return vec![text.to_owned()];
            }
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|block| block["text"].as_str().map(str::to_owned))
                .collect()
        })
        .collect()
}

fn handle(file: &Value, path: Option<&Path>) -> String {
    let hash = file["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    let identity = format!(
        "File {} ({} bytes, sha256:{})",
        file["name"],
        file["bytes"],
        &hash[..8]
    );
    match path {
        Some(path) => format!("[{identity}: verbatim read-only copy saved at {}. Read that path with your file tools when its contents are needed; copy it to a writable location before modifying it. When delegating file work, include this saved path in the delegation prompt; only subagents sharing this execution environment can read it.]", json!(path)),
        None => format!("[{identity} was uploaded, but the current execution environment cannot access a readable path. Report that limitation if its contents are needed; do not claim to have read it.]"),
    }
}

fn unzip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut files = BTreeMap::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        assert!(!file.is_dir());
        let name = file.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert!(files.insert(name, bytes).is_none());
    }
    files
}

async fn exported(origin: &str, session: &str) -> BTreeMap<String, Vec<u8>> {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/session.export")).unwrap();
    url.query_pairs_mut().append_pair("sessionId", session);
    let response = client()
        .get(url)
        .header("Origin", origin)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    unzip(&response.bytes().await.unwrap())
}

fn files_in(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .filter(|row| row["type"] == "user/message")
        .flat_map(|row| row["data"]["content"].as_array().into_iter().flatten())
        .filter(|block| block["type"] == "file")
        .map(|block| {
            assert_eq!(
                block.as_object().unwrap().len(),
                2,
                "durable files carry references only"
            );
            block["attachment"].clone()
        })
        .collect()
}

#[tokio::test]
async fn binary_file_receipts_preserve_verbatim_bytes_and_names_with_session_scoped_consumption_and_restart(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"compaction-basic":{"auto":false}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
    let mapped = "file-upload-mapped";
    let unmapped = "file-upload-unmapped";
    request(
        &origin,
        "session.create",
        json!({"sessionId":mapped,"workspaceId":workspace["workspace"]["workspaceId"]}),
    )
    .await;
    request(
        &origin,
        "session.create",
        json!({"sessionId":unmapped,"cwd":work.path()}),
    )
    .await;
    let url = upload_url(&origin, mapped, "transport.bin");
    let page = request(&origin, "session.history", json!({"sessionId":mapped})).await;
    assert_eq!(page["projections"]["values"]["fileUploads"], true);
    assert_eq!(
        client()
            .post(url.clone())
            .header("Origin", "https://cross-origin.invalid")
            .header("Content-Type", "application/octet-stream")
            .body(vec![1])
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client()
            .post(url.clone())
            .header("Origin", &origin)
            .header("Content-Type", "text/plain")
            .body(vec![1])
            .send()
            .await
            .unwrap()
            .status(),
        415
    );
    assert_eq!(
        client()
            .get(url)
            .header("Origin", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        405
    );
    request(
        &origin,
        "session.prompt",
        prompt(
            mapped,
            "Hold this turn while the binary uploads are staged.",
        ),
    )
    .await;
    let held = next(&mut calls).await;
    let inputs: [(&str, &[u8]); 4] = [
        ("first.bin", BINARY),
        ("second.bin", BINARY),
        ("empty.txt", b""),
        ("notes.txt", NOTES),
    ];
    let mut receipts = Vec::new();
    let mut references = Vec::new();
    for (name, bytes) in inputs {
        let receipt = upload(&origin, mapped, name, bytes).await;
        let expected = reference(name, bytes);
        assert_eq!(receipt["file"], expected);
        assert_eq!(receipt.as_object().unwrap().len(), 2);
        references.push(expected);
        receipts.push(receipt);
    }
    assert_eq!(references[0]["attachmentId"], references[1]["attachmentId"]);
    assert_ne!(references[0]["name"], references[1]["name"]);
    assert_ne!(receipts[0]["receiptId"], receipts[1]["receiptId"]);
    rejected(&origin, unmapped, &receipts[0], "FILE_NOT_STAGED").await;
    request(
        &origin,
        "session.prompt",
        file_input(mapped, FILE_PROMPT, &receipts),
    )
    .await;
    rejected(&origin, mapped, &receipts[0], "FILE_RECEIPT_IN_USE").await;
    held.answer("The upload staging turn completed.").await;
    let file_call = next(&mut calls).await;
    let inputs_text = texts(&file_call);
    let projection = inputs_text
        .iter()
        .find(|text| text.contains(FILE_PROMPT))
        .unwrap();
    let mut handles = Vec::new();
    let mut previous_handle_end = 0;
    for ((_, bytes), file) in inputs.iter().zip(&references) {
        let path = alias(profile.path(), file);
        assert_eq!(fs::read(&path).unwrap(), *bytes);
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        let expected = handle(file, Some(&path));
        assert!(
            projection.contains(&expected),
            "expected {expected}; wire {projection}"
        );
        let start = projection.find(&expected).unwrap();
        assert!(
            start >= previous_handle_end,
            "file handles preserve submitted order"
        );
        assert_eq!(projection.matches(&expected).count(), 1);
        previous_handle_end = start + expected.len();
        handles.push(projection[start..previous_handle_end].replace(
            &json!(path).to_string(),
            &json!("{{savedFile}}").to_string(),
        ));
    }
    assert!(!file_call
        .payload
        .to_string()
        .contains("DO_NOT_INLINE_FILE_BYTES"));
    assert!(!file_call
        .payload
        .to_string()
        .contains("READ_VERBATIM_NOTES_SENTINEL"));
    assert!(!file_call
        .payload
        .to_string()
        .contains(&STANDARD.encode(BINARY)));
    rejected(&origin, mapped, &receipts[0], "FILE_NOT_STAGED").await;
    let notes_path = alias(profile.path(), &references[3]);
    mcp::tool_call(
        &file_call,
        "read-uploaded-notes",
        "read",
        json!({"file_path":notes_path}),
    )
    .await;
    drop(file_call);
    let read = next(&mut calls).await;
    let rows = history(&origin, mapped).await;
    let result = rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result"
                && row["data"]["message"]["content"][0]["toolCallId"] == "read-uploaded-notes"
        })
        .unwrap();
    assert_eq!(
        result["data"]["message"]["content"][0]["isError"], false,
        "{result}"
    );
    assert!(result.to_string().contains("READ_VERBATIM_NOTES_SENTINEL"));
    read.answer("Read the immutable uploaded text file on demand.")
        .await;
    let mapped_history = ended(&origin, mapped, 2).await;
    assert_eq!(files_in(&mapped_history), references);
    for receipt in &receipts {
        assert!(!serde_json::to_string(&mapped_history)
            .unwrap()
            .contains(receipt["receiptId"].as_str().unwrap()));
    }
    assert!(!serde_json::to_string(&mapped_history)
        .unwrap()
        .contains(&STANDARD.encode(BINARY)));
    let limited = upload(&origin, unmapped, "notes.txt", NOTES).await;
    request(
        &origin,
        "session.prompt",
        file_input(unmapped, "Describe the file access limitation.", &[limited]),
    )
    .await;
    let limited_call = next(&mut calls).await;
    let no_path = handle(&references[3], None);
    assert!(texts(&limited_call)
        .iter()
        .any(|text| text.contains(&no_path)));
    assert!(!limited_call
        .payload
        .to_string()
        .contains(profile.path().to_str().unwrap()));
    limited_call
        .answer("This execution environment cannot read an uploaded file path.")
        .await;
    let unmapped_history = ended(&origin, unmapped, 1).await;
    let expired = upload(&origin, mapped, "unbound.bin", b"unbound receipt bytes").await;
    assert_eq!(history(&origin, mapped).await, mapped_history);
    stop(child).await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, mapped).await, mapped_history);
    assert_eq!(history(&origin, unmapped).await, unmapped_history);
    rejected(&origin, mapped, &expired, "FILE_NOT_STAGED").await;
    assert_eq!(history(&origin, mapped).await, mapped_history);
    let archive = exported(&origin, mapped).await;
    for ((name, bytes), file) in inputs.iter().zip(&references) {
        let hash = file["attachmentId"]
            .as_str()
            .unwrap()
            .strip_prefix("sha256:")
            .unwrap();
        assert_eq!(
            archive[&format!("files/{}/{hash}/{name}", &hash[..2])],
            *bytes
        );
        assert_eq!(fs::read(alias(profile.path(), file)).unwrap(), *bytes);
    }
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let observed = json!({"files":references,"mappedHandles":handles,"unmappedHandle":no_path,
        "binaryAndEmptyPreserved":true,"sameDigestDistinctNames":true,"wrongSessionRejected":true,
        "queuedReceiptBound":true,"consumedReceiptRejected":true,"unboundReceiptExpires":true,
        "readSavedAlias":true,"durableReferencesOnly":true,"sourceBytesInExport":true,"restartUnchanged":true,
        "transport":{"crossOrigin":403,"wrongContentType":415,"wrongMethod":405}});
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-file-uploads.json"))
            .unwrap()
    );
}
