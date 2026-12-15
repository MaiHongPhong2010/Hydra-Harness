//! Exercise session ZIP downloads through the native HTTP route and durable storage.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};

fn unzip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut files = BTreeMap::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        assert!(!file.is_dir());
        let name = file.name().unwrap().into_owned();
        let mut contents = Vec::new();
        file.read_to_end(&mut contents).unwrap();
        assert!(files.insert(name, contents).is_none());
    }
    files
}

fn download_url(origin: &str, session: &str, descendants: bool) -> String {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/session.export")).unwrap();
    url.query_pairs_mut()
        .append_pair("sessionId", session)
        .append_pair(
            "includeDescendants",
            if descendants { "true" } else { "false" },
        );
    url.to_string()
}

async fn create(origin: &str, work: &Path, id: &str) {
    let result = rpc(
        origin,
        "session.create",
        "export-create",
        json!({"sessionId":id,"cwd":work}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn history(origin: &str, session: &str) -> Value {
    let result = rpc(
        origin,
        "session.history",
        "export-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result
}

#[tokio::test]
async fn session_export_preserves_committed_bytes_nested_media_and_descendant_paths() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Session export</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "session-export-root";
    create(&origin, web.path(), id).await;
    let commands = rpc(
        &origin,
        "commands/list",
        "export-commands",
        json!({"args":{"agentId":id}}),
    )
    .await;
    assert!(commands["value"]
        .as_array()
        .unwrap()
        .iter()
        .any(|command| command["name"] == "export"));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let empty = client
        .get(download_url(&origin, id, false))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(empty.status(), 404);

    let mut input = prompt(
        id,
        "Hold this image while its committed archive is downloaded.",
    );
    input["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"image","mediaType":"image/png","data":PNG,"name":"reference.png"}));
    assert_eq!(
        rpc(&origin, "session.prompt", "export-image", input).await["ok"],
        true
    );
    let held = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let history_before = history(&origin, id).await;
    let events = history_events(&history_before);
    let image = events
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["data"]["content"][1]["attachment"]
        .clone();
    let raw =
        zstd::decode_all(fs::File::open(transcript_path(profile.path(), id)).unwrap()).unwrap();
    let root_log = transcript_path(profile.path(), id);
    let project = root_log.parent().unwrap().parent().unwrap();
    let root_header: Value =
        serde_json::from_slice(raw.split(|byte| *byte == b'\n').next().unwrap()).unwrap();
    let mut expected = BTreeMap::new();
    expected.insert("session.jsonl".into(), raw.clone());
    assert_eq!(image["mediaType"], "image/webp");
    expected.insert(
        format!("media/{}.webp", image["attachmentId"].as_str().unwrap()),
        STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap(),
    );
    let file_bytes = b"exported generic binary\0with newline\n";
    let file_digest: String = Sha256::digest(file_bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let file_entry = format!("files/{}/{file_digest}/fixture.bin", &file_digest[..2]);
    let alias = profile.path().join("attachments/v1").join(&file_entry);
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    fs::write(alias, file_bytes).unwrap();
    let file_ref = json!({"attachmentId":format!("sha256:{file_digest}"),"name":"fixture.bin","bytes":file_bytes.len(),"mediaType":"application/octet-stream"});
    expected.insert(file_entry, file_bytes.to_vec());
    let empty_digest: String = Sha256::digest(b"")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let empty_entry = format!("files/{}/{empty_digest}/empty.txt", &empty_digest[..2]);
    let empty_alias = profile.path().join("attachments/v1").join(&empty_entry);
    fs::create_dir_all(empty_alias.parent().unwrap()).unwrap();
    fs::write(empty_alias, b"").unwrap();
    let empty_ref =
        json!({"attachmentId":format!("sha256:{empty_digest}"),"name":"empty.txt","bytes":0});
    expected.insert(empty_entry, Vec::new());
    for (name, parent, stamp) in [
        ("export-child", id, 2),
        ("export-grandchild", "export-child", 3),
    ] {
        let folder = project.join(name);
        fs::create_dir(&folder).unwrap();
        let mut header = root_header.clone();
        header["id"] = json!(name);
        header["parentSession"] = json!(parent);
        header["origin"] = json!("subagent");
        header["delegationDepth"] = json!(stamp - 1);
        header["createdAt"] = json!(stamp);
        let row = json!({"type":"preserved-unknown-row","ignorable":true,"data":{"spacing":true,"inserted":[{"content":[{"type":"tool-result","content":[{"type":"file","attachment":file_ref},{"type":"file","attachment":empty_ref},{"type":"image","attachment":image}]}]}]}});
        let text = format!("  {header}  \n {row} \n");
        fs::write(folder.join("session.jsonl"), &text).unwrap();
        expected.insert(format!("subagents/{name}/session.jsonl"), text.into_bytes());
    }

    let head = client
        .head(download_url(&origin, id, true))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.headers()["content-type"], "application/zip");
    assert_eq!(
        head.headers()["content-disposition"],
        "attachment; filename=\"hydra-session-session-export-root.zip\""
    );
    assert!(head.bytes().await.unwrap().is_empty());
    let download = client
        .get(download_url(&origin, id, true))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), 200);
    let files = unzip(&download.bytes().await.unwrap());
    assert_eq!(files, expected);
    assert_eq!(history(&origin, id).await, history_before);
    assert!(calls.try_recv().is_err());
    let one = client
        .get(download_url(&origin, id, false))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    let single = unzip(&one.bytes().await.unwrap());
    assert_eq!(single.len(), 2);
    assert_eq!(single["session.jsonl"], raw);
    let mut host = socket(&origin, "events.host").await;
    held.answer("The archive included the committed image.")
        .await;
    loop {
        let frame = next_frame(&mut host).await;
        if frame["type"] == "host/session-status"
            && frame["sessionId"] == id
            && frame["running"] == false
        {
            break;
        }
    }
    let command = rpc(
        &origin,
        "commands/execute",
        "request-export",
        json!({"args":{"agentId":id,"line":"/export","images":[]}}),
    )
    .await;
    assert_eq!(
        command["value"]["result"],
        json!({"kind":"success","text":"Session log download requested."})
    );
    let entries: Vec<_> = files
        .keys()
        .map(|name| {
            if name.starts_with("media/") {
                "media/<image-id>.webp".to_owned()
            } else if name.starts_with("files/") {
                let basename = name.rsplit('/').next().unwrap();
                format!("files/<prefix>/<digest>/{basename}")
            } else {
                name.clone()
            }
        })
        .collect();
    let snapshot = json!({"entries":entries,"head":200,"command":command["value"]["result"],"rootBytesPreserved":true,"descendantWhitespacePreserved":true,"imageBytesPreserved":true,"genericFileBytesPreserved":true});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-session-export.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn session_export_validates_queries_origins_methods_and_missing_media() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Session export errors</title>",
    )
    .unwrap();
    let (endpoint, _calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "session-export-errors";
    create(&origin, web.path(), id).await;
    let command = rpc(
        &origin,
        "commands/execute",
        "export-initialize",
        json!({"args":{"agentId":id,"line":"/export","images":[]}}),
    )
    .await;
    assert_eq!(command["ok"], true);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for suffix in [
        "",
        "?includeDescendants=true",
        "?sessionId=x&includeDescendants=yes",
    ] {
        assert_eq!(
            client
                .get(format!("{origin}/api/session.export{suffix}"))
                .header("Origin", &origin)
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }
    assert_eq!(
        client
            .get(download_url(&origin, "missing", false))
            .header("Origin", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(download_url(&origin, id, false))
            .header("Origin", "https://foreign.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(download_url(&origin, id, false))
            .header("Origin", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(download_url(&origin, id, false))
            .header("Sec-Fetch-Site", "cross-site")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let prior = fs::read(transcript_path(profile.path(), id)).unwrap();
    let path = transcript_path(profile.path(), id);
    stop(child).await;
    let raw = zstd::decode_all(prior.as_slice()).unwrap();
    let events = raw
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .count()
        - 1;
    let mut encoded = prior;
    encoded.extend(checksummed_frame(json!({"type":"export-fixture","seq":events,"time":0,"ignorable":true,"data":{"content":[{"type":"image","attachment":{"attachmentId":format!("sha256:{}","0".repeat(64)),"mediaType":"image/png","bytes":1,"width":1,"height":1}}]}})));
    fs::write(&path, encoded).unwrap();
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let head = client
        .head(download_url(&origin, id, false))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    let download = client
        .get(download_url(&origin, id, false))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), 200);
    assert!(
        download.bytes().await.is_err(),
        "missing referenced media fails the body"
    );
    stop(child).await;
}
