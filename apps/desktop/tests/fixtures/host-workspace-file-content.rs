//! Read bounded file content and directory changes through the Session's native Web authority.

use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

const SESSION: &str = "workspace-content";
const READ: &str = "/api/workspace-files.read";
const BYTES: &str = "/api/workspace-files.readBytes";
const LIST: &str = "/api/workspace-files.list";
const FOLLOW: &str = "/api/workspace-files.followDirectory";
const SEARCH: &str = "/api/workspace-files.search";

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

fn url(origin: &str, endpoint: &str, session: &str, pairs: &[(&str, &str)]) -> reqwest::Url {
    let mut url = reqwest::Url::parse(&format!("{origin}{endpoint}")).unwrap();
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("sessionId", session);
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
    }
    url
}

async fn get(origin: &str, endpoint: &str, session: &str, pairs: &[(&str, &str)]) -> Value {
    let response = client()
        .get(url(origin, endpoint, session, pairs))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("application/json"));
    response.json().await.unwrap()
}

async fn apply(origin: &str, method: &str, payload: Value) -> Value {
    let reply = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(reply["ok"], true, "{method}: {reply}");
    reply["value"].clone()
}

async fn bind(origin: &str, root: &Path, session: &str) {
    let workspace = apply(origin, "workspace.create", json!({"path":root})).await;
    apply(
        origin,
        "session.create",
        json!({"sessionId":session,
        "workspaceId":workspace["workspace"]["workspaceId"]}),
    )
    .await;
}

async fn history(origin: &str) -> Value {
    apply(
        origin,
        "session.history",
        json!({"sessionId":SESSION,"maxMessages":1000}),
    )
    .await["events"]
        .clone()
}

fn failure(value: &Value, code: &str) {
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], code, "{value}");
    assert!(value["error"]["message"].is_string());
    assert!(value["error"]["details"].is_object());
}

fn normalized(value: &Value, path: &Path) -> Value {
    assert_eq!(value["ok"], true, "{value}");
    let mut value = value["value"].clone();
    assert_eq!(Path::new(value["absolutePath"].as_str().unwrap()), path);
    assert!(!value["version"].as_str().unwrap().is_empty());
    value["absolutePath"] = json!("$ROOT/sample.txt");
    value["version"] = json!("$VERSION");
    value
}

async fn binary(origin: &str, session: &str, pairs: &[(&str, &str)]) -> (Value, Vec<u8>) {
    let response = client()
        .get(url(origin, BYTES, session, pairs))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["content-type"],
        "application/octet-stream"
    );
    assert_eq!(response.headers()["cache-control"], "no-store");
    let encoded = response.headers()["x-hydra-workspace-file"]
        .to_str()
        .unwrap();
    let metadata: Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap();
    assert_eq!(metadata.as_object().unwrap().len(), 5);
    assert!(!metadata["version"].as_str().unwrap().is_empty());
    let bytes = response.bytes().await.unwrap().to_vec();
    (metadata, bytes)
}

fn snapshot(section: &str, value: Value) {
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-workspace-file-content.json"
    ))
    .unwrap();
    assert_eq!(
        value, expected[section],
        "Actual Workspace Files {section}: {value:#}"
    );
}

#[tokio::test]
async fn text_pages_and_raw_byte_windows_share_the_exact_live_and_cold_session_scope() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace content</title>",
    )
    .unwrap();
    let content = "first\n\nViệt 🙂\nlast\n";
    let path = project.path().join("sample.txt");
    fs::write(&path, content).unwrap();
    fs::write(project.path().join("empty-line.txt"), b"\n").unwrap();
    fs::write(project.path().join("embedded-nul.txt"), b"before\0after\n").unwrap();
    fs::write(project.path().join("invalid.txt"), [0xff, b'\n']).unwrap();
    let payload = [0, 255, 128, b'\n', 42, 77];
    fs::write(project.path().join("payload.bin"), payload).unwrap();
    fs::create_dir(project.path().join("nested")).unwrap();
    fs::write(project.path().join("nested/base.html"), b"base").unwrap();
    fs::write(project.path().join("nested/asset.bin"), payload).unwrap();
    fs::write(foreign.path().join("sample.txt"), b"foreign workspace").unwrap();
    let large = fs::File::create(project.path().join("large.bin")).unwrap();
    large.set_len(32 * 1024 * 1024 + 1).unwrap();
    drop(large);
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    bind(&origin, project.path(), SESSION).await;
    bind(&origin, foreign.path(), "workspace-content-other").await;
    apply(
        &origin,
        "session.prompt",
        prompt(SESSION, "Save this session for cold content reads."),
    )
    .await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    call.answer("The bound Session is saved.").await;
    timeout(WAIT, async {
        loop {
            let rows = apply(&origin, "session.list", json!({})).await;
            if rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["sessionId"] == SESSION && row["running"] == false)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let before = history(&origin).await;
    let registry = apply(&origin, "workspace.list", json!({})).await;
    let first = get(
        &origin,
        READ,
        SESSION,
        &[("path", "sample.txt"), ("limit", "2")],
    )
    .await;
    let second = get(
        &origin,
        READ,
        SESSION,
        &[("path", "sample.txt"), ("offset", "3"), ("limit", "2")],
    )
    .await;
    let past = get(
        &origin,
        READ,
        SESSION,
        &[("path", "sample.txt"), ("offset", "5")],
    )
    .await;
    assert_eq!(first["value"]["version"], second["value"]["version"]);
    assert_eq!(first["value"]["version"], past["value"]["version"]);
    assert_eq!(first["value"]["bytes"], content.len());
    let empty = get(&origin, READ, SESSION, &[("path", "empty-line.txt")]).await;
    assert_eq!(empty["value"]["text"], "");
    assert_eq!(empty["value"]["lines"], 1);
    assert_eq!(empty["value"]["eof"], true);
    let (complete, all_bytes) = binary(&origin, SESSION, &[("path", "payload.bin")]).await;
    assert_eq!(all_bytes, payload);
    assert_eq!(complete["bytes"], payload.len());
    assert_eq!(complete["offset"], 0);
    assert_eq!(complete["eof"], true);
    let (window, middle) = binary(
        &origin,
        SESSION,
        &[("path", "payload.bin"), ("offset", "1"), ("length", "3")],
    )
    .await;
    assert_eq!(middle, [255, 128, b'\n']);
    assert_eq!(window["version"], complete["version"]);
    assert_eq!(window["offset"], 1);
    assert_eq!(window["eof"], false);
    let (at_end, no_bytes) = binary(
        &origin,
        SESSION,
        &[("path", "payload.bin"), ("offset", "6"), ("length", "3")],
    )
    .await;
    assert!(no_bytes.is_empty());
    assert_eq!(at_end["version"], complete["version"]);
    assert_eq!(at_end["eof"], true);
    let (related, related_bytes) = binary(
        &origin,
        SESSION,
        &[("path", "asset.bin"), ("baseFile", "nested/base.html")],
    )
    .await;
    assert_eq!(related_bytes, payload);
    assert_eq!(
        Path::new(related["absolutePath"].as_str().unwrap()),
        project.path().join("nested/asset.bin")
    );
    let (large_window, sentinel) = binary(
        &origin,
        SESSION,
        &[
            ("path", "large.bin"),
            ("offset", "33554432"),
            ("length", "1"),
        ],
    )
    .await;
    assert_eq!(sentinel, [0]);
    assert_eq!(large_window["bytes"], 33_554_433_u64);
    assert_eq!(large_window["eof"], true);
    let mut refused = Vec::new();
    for (label, endpoint, session, pairs, code) in [
        (
            "nul",
            READ,
            SESSION,
            vec![("path", "embedded-nul.txt")],
            "workspace-file/not-text",
        ),
        (
            "invalid-utf8",
            READ,
            SESSION,
            vec![("path", "invalid.txt")],
            "workspace-file/not-text",
        ),
        (
            "complete-cap",
            BYTES,
            SESSION,
            vec![("path", "large.bin")],
            "workspace-file/too-large",
        ),
        (
            "window-cap",
            BYTES,
            SESSION,
            vec![("path", "large.bin"), ("length", "2097153")],
            "workspace-file/too-large",
        ),
        (
            "missing",
            READ,
            SESSION,
            vec![("path", "absent.txt")],
            "workspace-file/not-found",
        ),
        (
            "sibling-scope",
            READ,
            "workspace-content-other",
            vec![("path", path.to_str().unwrap())],
            "workspace-file/access-denied",
        ),
        (
            "traversal",
            BYTES,
            SESSION,
            vec![("path", "../sample.txt")],
            "workspace-file/access-denied",
        ),
    ] {
        let value = get(&origin, endpoint, session, &pairs).await;
        failure(&value, code);
        refused.push(json!({"case":label,"code":code}));
    }
    for pairs in [
        vec![("path", "sample.txt"), ("offset", "0")],
        vec![("path", "sample.txt"), ("offset", "1.5")],
        vec![("path", "sample.txt"), ("limit", "0")],
        vec![("path", "sample.txt"), ("limit", "5001")],
    ] {
        let response = client()
            .get(url(&origin, READ, SESSION, &pairs))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
        failure(
            &response.json::<Value>().await.unwrap(),
            "gateway/bad-request",
        );
    }
    for pairs in [
        vec![("path", "payload.bin"), ("offset", "-1")],
        vec![("path", "payload.bin"), ("length", "1.5")],
        vec![("path", "payload.bin"), ("window", "maybe")],
        vec![("path", "payload.bin"), ("baseFile", "nested/base.html")],
    ] {
        let response = client()
            .get(url(&origin, BYTES, SESSION, &pairs))
            .send()
            .await
            .unwrap();
        if pairs.iter().any(|(key, _)| *key == "baseFile") {
            assert_eq!(response.status(), 200);
            failure(
                &response.json::<Value>().await.unwrap(),
                "workspace-file/not-found",
            );
        } else {
            assert_eq!(response.status(), 400);
            failure(
                &response.json::<Value>().await.unwrap(),
                "gateway/bad-request",
            );
        }
    }
    for endpoint in [READ, BYTES, LIST, FOLLOW, SEARCH] {
        let response = client()
            .get(url(&origin, endpoint, SESSION, &[("path", "sample.txt")]))
            .header("sec-fetch-site", "cross-site")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }
    assert!(calls.try_recv().is_err());
    assert_eq!(history(&origin).await, before);
    assert_eq!(apply(&origin, "workspace.list", json!({})).await, registry);
    stop(process).await;
    let (process, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(
        get(
            &origin,
            READ,
            SESSION,
            &[("path", "sample.txt"), ("limit", "2")]
        )
        .await,
        first
    );
    assert_eq!(
        binary(&origin, SESSION, &[("path", "payload.bin")]).await,
        (complete, all_bytes)
    );
    assert_eq!(history(&origin).await, before);
    assert!(calls.try_recv().is_err());
    snapshot(
        "content",
        json!({"pages":[normalized(&first,&path),normalized(&second,&path),normalized(&past,&path)],
        "binary":[0,255,128,10,42,77],"window":[255,128,10],"emptyAtEof":true,"baseFile":true,
        "rangeBeyondCompleteCap":true,"refused":refused,"invalidQueries":7,"transportRefusal":403,
        "coldReadsEqual":true,"historyUnchanged":true,"resourceModelCalls":0}),
    );
    stop(process).await;
}

struct Follow {
    response: reqwest::Response,
    buffer: Vec<u8>,
}

impl Follow {
    async fn open(origin: &str, path: &str) -> Self {
        let response = client()
            .get(url(origin, FOLLOW, SESSION, &[("path", path)]))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/x-ndjson"));
        Self {
            response,
            buffer: Vec::new(),
        }
    }

    async fn frame(&mut self) -> Value {
        timeout(WAIT, async {
            loop {
                if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                    let bytes: Vec<_> = self.buffer.drain(..=end).collect();
                    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                        continue;
                    }
                    return serde_json::from_slice(&bytes).unwrap();
                }
                self.buffer.extend_from_slice(
                    &self
                        .response
                        .chunk()
                        .await
                        .unwrap()
                        .expect("directory observation remains open"),
                );
                assert!(self.buffer.len() <= 16 * 1024);
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn directory_list_and_follow_observe_direct_renames_and_same_path_recreation() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace directories</title>",
    )
    .unwrap();
    let folder = project.path().join("folder");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(folder.join("nested")).unwrap();
    fs::write(folder.join("a.txt"), b"first").unwrap();
    fs::write(folder.join("nested/inside.txt"), b"nested").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    bind(&origin, project.path(), SESSION).await;
    let registry = apply(&origin, "workspace.list", json!({})).await;
    let initial = get(&origin, LIST, SESSION, &[("path", "folder")]).await;
    assert_eq!(
        initial,
        json!({"ok":true,"value":{"path":"folder","entries":[
        {"name":"a.txt","type":"file","size":5},{"name":"nested","type":"directory"}],"truncated":false}})
    );
    let root = get(&origin, LIST, SESSION, &[("path", ".")]).await;
    assert_eq!(root["value"]["path"], "");
    let mut stream = Follow::open(&origin, "folder").await;
    let initial_frame = stream.frame().await;
    assert_eq!(initial_frame["ok"], true, "{initial_frame}");
    assert_eq!(
        Path::new(initial_frame["value"]["absolutePath"].as_str().unwrap()),
        folder
    );
    let initial_version = initial_frame["value"]["version"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::rename(folder.join("a.txt"), folder.join("renamed.txt")).unwrap();
    let renamed_frame = stream.frame().await;
    assert_eq!(renamed_frame["ok"], true, "{renamed_frame}");
    assert_ne!(renamed_frame["value"]["version"], initial_version);
    let renamed = get(&origin, LIST, SESSION, &[("path", "folder")]).await;
    assert_eq!(
        renamed["value"]["entries"],
        json!([
        {"name":"nested","type":"directory"},{"name":"renamed.txt","type":"file","size":5}])
    );
    fs::write(folder.join("nested/inside.txt"), b"changed nested contents").unwrap();
    assert!(
        timeout(Duration::from_millis(1200), stream.frame())
            .await
            .is_err(),
        "a directory watch excludes nested file changes"
    );
    let moved = project.path().join("detached");
    fs::rename(&folder, &moved).unwrap();
    failure(&stream.frame().await, "workspace-file/not-found");
    fs::rename(&moved, &folder).unwrap();
    assert_eq!(stream.frame().await["ok"], true);
    drop(stream);
    failure(
        &get(&origin, LIST, SESSION, &[("path", "folder/renamed.txt")]).await,
        "workspace-file/not-directory",
    );
    failure(
        &get(&origin, LIST, SESSION, &[("path", "../")]).await,
        "workspace-file/outside-workspace",
    );
    assert_eq!(apply(&origin, "workspace.list", json!({})).await, registry);
    assert!(calls.try_recv().is_err());
    snapshot(
        "directory",
        json!({"initial":initial["value"],"renamed":renamed["value"],
        "snapshotFirst":true,"directRenameChangesVersion":true,"nestedChangesSilent":true,
        "missingThenRecreated":true,"noAgentActivation":true,"registryUnchanged":true}),
    );
    stop(process).await;
}

#[tokio::test]
async fn unavailable_workspace_search_reports_its_own_failure_and_keeps_reads_available() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace search</title>",
    )
    .unwrap();
    fs::write(project.path().join("available.txt"), b"readable").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env(
        "HYDRA_RIPGREP",
        profile.path().join(if cfg!(windows) {
            "unavailable-rg.exe"
        } else {
            "unavailable-rg"
        }),
    );
    let (process, origin) = start_command(command).await;
    bind(&origin, project.path(), SESSION).await;
    let result = get(&origin, SEARCH, SESSION, &[("query", "available")]).await;
    failure(&result, "workspace-file/search-failed");
    let read = get(&origin, READ, SESSION, &[("path", "available.txt")]).await;
    assert_eq!(read["value"]["text"], "readable");
    assert_eq!(
        get(&origin, LIST, SESSION, &[("path", ".")]).await["ok"],
        true
    );
    assert!(calls.try_recv().is_err());
    snapshot(
        "searchUnavailable",
        json!({"code":result["error"]["code"],"readText":read["value"]["text"],"listAvailable":true,"modelCalls":0}),
    );
    stop(process).await;
}
