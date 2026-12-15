//! Session-bound native file metadata and snapshot-first NDJSON observation.

use super::*;

const SESSION: &str = "file-resource-main";
const FOREIGN: &str = "file-resource-other";
const STAT: &str = "/api/workspace-files.stat";
const FOLLOW: &str = "/api/workspace-files.follow";

async fn apply(origin: &str, method: &str, payload: Value) -> Value {
    let reply = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(reply["ok"], true, "{method}: {reply}");
    reply["value"].clone()
}

fn url(origin: &str, endpoint: &str, session: Option<&str>, path: Option<&str>) -> reqwest::Url {
    let mut url = reqwest::Url::parse(&format!("{origin}{endpoint}")).unwrap();
    {
        let mut query = url.query_pairs_mut();
        if let Some(session) = session {
            query.append_pair("sessionId", session);
        }
        if let Some(path) = path {
            query.append_pair("path", path);
        }
    }
    url
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn stat(origin: &str, session: Option<&str>, path: Option<&str>) -> Value {
    let reply = client()
        .get(url(origin, STAT, session, path))
        .send()
        .await
        .unwrap();
    assert!(reply.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("application/json"));
    reply.json().await.unwrap()
}

fn metadata(value: &Value, path: &Path, bytes: u64) -> String {
    assert_eq!(value["ok"], true, "{value}");
    let value = &value["value"];
    assert_eq!(value.as_object().unwrap().len(), 3);
    assert_eq!(value["bytes"], bytes);
    assert_eq!(
        Path::new(value["absolutePath"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        path.canonicalize().unwrap()
    );
    let version = value["version"].as_str().unwrap();
    assert!(!version.is_empty());
    version.to_owned()
}

fn error(value: &Value, code: &str) {
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], code, "{value}");
    assert!(value["error"]["message"].is_string());
    assert!(value["error"]["details"].is_object());
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let page = apply(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn idle(origin: &str, session: &str) {
    timeout(WAIT, async {
        loop {
            let rows = apply(origin, "session.list", json!({})).await;
            if rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["sessionId"] == session && row["running"] == false)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

struct Follow {
    response: reqwest::Response,
    buffered: Vec<u8>,
}

impl Follow {
    async fn open(origin: &str, session: &str, path: &str) -> Self {
        let response = client()
            .get(url(origin, FOLLOW, Some(session), Some(path)))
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
            buffered: Vec::new(),
        }
    }

    async fn frame(&mut self) -> Value {
        timeout(WAIT, async {
            loop {
                if let Some(end) = self.buffered.iter().position(|byte| *byte == b'\n') {
                    let row: Vec<_> = self.buffered.drain(..=end).collect();
                    if row.iter().all(|byte| byte.is_ascii_whitespace()) {
                        continue;
                    }
                    return serde_json::from_slice(&row).unwrap();
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .unwrap()
                    .expect("observation stays open until its caller leaves");
                self.buffered.extend_from_slice(&chunk);
                assert!(self.buffered.len() <= 16 * 1024, "bounded metadata frame");
            }
        })
        .await
        .unwrap()
    }

    async fn version(&mut self, expected: &str) -> Value {
        timeout(WAIT, async {
            loop {
                let value = self.frame().await;
                if value["value"]["version"] == expected {
                    return value;
                }
            }
        })
        .await
        .unwrap()
    }
}

fn snapshot(section: &str, value: Value) {
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-workspace-file-resources.json"
    ))
    .unwrap();
    assert_eq!(
        value, expected[section],
        "Actual workspace file resource {section}: {value:#}"
    );
}

#[tokio::test]
async fn file_metadata_uses_the_bound_live_and_cold_session_without_model_or_registry_work() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace file resources</title>",
    )
    .unwrap();
    let path = project.path().join("payload.bin");
    let foreign_path = other.path().join("payload.bin");
    let binary = [0, 255, 128, b'\n', 42];
    let alternate_payload = b"other root has twelve bytes";
    fs::write(&path, binary).unwrap();
    fs::write(&foreign_path, alternate_payload).unwrap();
    fs::create_dir(project.path().join("folder")).unwrap();
    fs::write(project.path().join("folder/inside.bin"), b"inside").unwrap();
    workspace_files::link_directory(
        &project.path().join("inside-link"),
        &project.path().join("folder"),
    );
    workspace_files::link_directory(&project.path().join("outside-link"), other.path());
    fs::write(project.path().join("linked-original.bin"), b"hardlinked").unwrap();
    fs::hard_link(
        project.path().join("linked-original.bin"),
        project.path().join("hardlink.bin"),
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let workspace = apply(&origin, "workspace.create", json!({"path":project.path()})).await;
    let foreign = apply(&origin, "workspace.create", json!({"path":other.path()})).await;
    for (session, workspace) in [(SESSION, &workspace), (FOREIGN, &foreign)] {
        apply(
            &origin,
            "session.create",
            json!({"sessionId":session,"workspaceId":workspace["workspace"]["workspaceId"]}),
        )
        .await;
    }
    let unbound = apply(&origin, "session.create", json!({})).await["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let task = apply(&origin, "session.create", json!({"projectless":true})).await["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let task_rows = apply(&origin, "session.list", json!({})).await;
    let task_path = PathBuf::from(
        task_rows["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["sessionId"] == task)
            .unwrap()["cwd"]
            .as_str()
            .unwrap(),
    )
    .join("task.bin");
    fs::write(&task_path, b"task scope").unwrap();
    let task_stat = stat(&origin, Some(&task), Some("task.bin")).await;
    metadata(&task_stat, &task_path, 10);
    apply(
        &origin,
        "session.prompt",
        prompt(
            SESSION,
            "Persist one bound session for cold metadata resolution.",
        ),
    )
    .await;
    let held = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let registry = apply(&origin, "workspace.list", json!({})).await;
    let before = history(&origin, SESSION).await;
    let initial = stat(&origin, Some(SESSION), Some("payload.bin")).await;
    let version = metadata(&initial, &path, binary.len() as u64);
    assert_eq!(
        stat(&origin, Some(SESSION), Some("payload.bin")).await,
        initial
    );
    assert_eq!(
        stat(&origin, Some(SESSION), Some(path.to_str().unwrap())).await,
        initial
    );
    let alternate = stat(&origin, Some(FOREIGN), Some("payload.bin")).await;
    metadata(&alternate, &foreign_path, alternate_payload.len() as u64);
    let mut refused = Vec::new();
    for (label, session, path, code) in [
        (
            "sessionless",
            None,
            Some("payload.bin"),
            "gateway/bad-request",
        ),
        ("pathless", Some(SESSION), None, "gateway/bad-request"),
        ("empty", Some(SESSION), Some(""), "gateway/bad-request"),
        (
            "unknown-session",
            Some("file-resource-missing"),
            Some("payload.bin"),
            "workspace-file/unknown-workspace",
        ),
        (
            "unbound-session",
            Some(unbound.as_str()),
            Some("payload.bin"),
            "workspace-file/unknown-workspace",
        ),
        (
            "missing",
            Some(SESSION),
            Some("missing.bin"),
            "workspace-file/not-found",
        ),
        (
            "directory",
            Some(SESSION),
            Some("folder"),
            "workspace-file/not-regular-file",
        ),
        ("root", Some(SESSION), Some("."), "gateway/bad-request"),
        (
            "traversal",
            Some(SESSION),
            Some("../payload.bin"),
            "workspace-file/access-denied",
        ),
        (
            "foreign-absolute",
            Some(SESSION),
            Some(foreign_path.to_str().unwrap()),
            "workspace-file/access-denied",
        ),
        (
            "wrong-session-absolute",
            Some(FOREIGN),
            Some(path.to_str().unwrap()),
            "workspace-file/access-denied",
        ),
        (
            "outside-link",
            Some(SESSION),
            Some("outside-link/payload.bin"),
            "workspace-file/access-denied",
        ),
        (
            "inside-link",
            Some(SESSION),
            Some("inside-link/inside.bin"),
            "workspace-file/access-denied",
        ),
        (
            "hardlink",
            Some(SESSION),
            Some("hardlink.bin"),
            "workspace-file/access-denied",
        ),
    ] {
        let reply = stat(&origin, session, path).await;
        error(&reply, code);
        refused.push(json!({"case":label,"code":reply["error"]["code"]}));
    }
    for (header, value) in [
        ("origin", "http://localhost:1"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
        ("host", "outside.invalid"),
    ] {
        let response = client()
            .get(url(&origin, STAT, Some(SESSION), Some("payload.bin")))
            .header(header, value)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }
    assert_eq!(history(&origin, SESSION).await, before);
    assert_eq!(apply(&origin, "workspace.list", json!({})).await, registry);
    assert!(calls.try_recv().is_err());
    held.answer("The session is saved for cold metadata resolution.")
        .await;
    idle(&origin, SESSION).await;
    let saved = history(&origin, SESSION).await;
    stop(process).await;
    let (process, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let reopened_registry = apply(&origin, "workspace.list", json!({})).await;
    let cold = stat(&origin, Some(SESSION), Some("payload.bin")).await;
    assert_eq!(cold, initial);
    assert_eq!(metadata(&cold, &path, 5), version);
    assert!(calls.try_recv().is_err());
    assert_eq!(history(&origin, SESSION).await, saved);
    assert_eq!(
        apply(&origin, "workspace.list", json!({})).await,
        reopened_registry
    );
    assert_eq!(fs::read(&path).unwrap(), binary);
    snapshot(
        "metadata",
        json!({"initial":{"absolutePath":"$ROOT/payload.bin","version":"$VERSION_1","bytes":5},"binaryMetadataOnly":true,"relativeAndAbsoluteEqual":true,"otherBoundRootBytes":alternate["value"]["bytes"],"boundStandaloneTaskBytes":task_stat["value"]["bytes"],"refused":refused,"foreignRequestsStatus":403,"historyUnchanged":true,"coldVersionStable":true,"workspaceRegistryUnchanged":true,"setupModelCalls":1,"resourceModelCalls":0}),
    );
    stop(process).await;
}

#[tokio::test]
async fn file_observation_starts_with_metadata_and_survives_edits_delete_and_recreation() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace file observation</title>",
    )
    .unwrap();
    let path = project.path().join("observed.bin");
    fs::write(&path, [0, 255, 1, 2]).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let workspace = apply(&origin, "workspace.create", json!({"path":project.path()})).await;
    apply(
        &origin,
        "session.create",
        json!({"sessionId":SESSION,"workspaceId":workspace["workspace"]["workspaceId"]}),
    )
    .await;
    let registry = apply(&origin, "workspace.list", json!({})).await;
    let original = stat(&origin, Some(SESSION), Some("observed.bin")).await;
    let initial_version = metadata(&original, &path, 4);
    let mut first = Follow::open(&origin, SESSION, "observed.bin").await;
    let mut second = Follow::open(&origin, SESSION, "observed.bin").await;
    assert_eq!(first.frame().await, original);
    assert_eq!(second.frame().await, original);
    fs::write(&path, [0, 255, 1, 2, 3]).unwrap();
    let changed = stat(&origin, Some(SESSION), Some("observed.bin")).await;
    let changed_version = metadata(&changed, &path, 5);
    assert_ne!(changed_version, initial_version);
    assert_eq!(first.version(&changed_version).await, changed);
    assert_eq!(second.version(&changed_version).await, changed);
    drop(first);
    fs::write(&path, [0, 255, 1, 2, 3, 4]).unwrap();
    let independent = stat(&origin, Some(SESSION), Some("observed.bin")).await;
    let independent_version = metadata(&independent, &path, 6);
    assert_ne!(independent_version, changed_version);
    assert_eq!(second.version(&independent_version).await, independent);
    fs::remove_file(&path).unwrap();
    let absent = timeout(WAIT, async {
        loop {
            let value = second.frame().await;
            if value["ok"] == false {
                return value;
            }
        }
    })
    .await
    .unwrap();
    error(&absent, "workspace-file/not-found");
    error(
        &stat(&origin, Some(SESSION), Some("observed.bin")).await,
        "workspace-file/not-found",
    );
    fs::write(&path, [0, 255, 1, 2, 3, 4, 5]).unwrap();
    let restored = stat(&origin, Some(SESSION), Some("observed.bin")).await;
    let restored_version = metadata(&restored, &path, 7);
    assert_ne!(restored_version, independent_version);
    assert_eq!(second.version(&restored_version).await, restored);
    drop(second);
    let mut reopened = Follow::open(&origin, SESSION, "observed.bin").await;
    assert_eq!(reopened.frame().await, restored);
    drop(reopened);

    let missing = project.path().join("created-later.bin");
    let mut waiting = Follow::open(&origin, SESSION, "created-later.bin").await;
    error(&waiting.frame().await, "workspace-file/not-found");
    fs::write(&missing, b"created").unwrap();
    let created = stat(&origin, Some(SESSION), Some("created-later.bin")).await;
    let created_version = metadata(&created, &missing, 7);
    assert_eq!(waiting.version(&created_version).await, created);
    drop(waiting);
    fs::create_dir(project.path().join("folder")).unwrap();
    for (session, path, code) in [
        (SESSION, "folder", "workspace-file/not-regular-file"),
        (
            "missing-file-observer",
            "observed.bin",
            "workspace-file/unknown-workspace",
        ),
        (SESSION, "../escape.bin", "workspace-file/access-denied"),
    ] {
        let mut terminal = Follow::open(&origin, session, path).await;
        error(&terminal.frame().await, code);
        assert!(terminal
            .buffered
            .iter()
            .all(|byte| byte.is_ascii_whitespace()));
        assert!(
            timeout(WAIT, terminal.response.chunk())
                .await
                .unwrap()
                .unwrap()
                .is_none(),
            "terminal error closes its observation"
        );
    }
    assert_eq!(apply(&origin, "workspace.list", json!({})).await, registry);
    let listed = apply(&origin, "session.list", json!({})).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["running"], false);
    assert!(calls.try_recv().is_err());
    snapshot(
        "observation",
        json!({"transport":"snapshot-first-ndjson","firstFramesEqualStat":true,"editedBytes":[4,5,6,7],"versionsChangeWithMetadata":true,"dropOneKeepsOtherLive":true,"absence":{"ok":false,"code":"workspace-file/not-found","terminal":false},"samePathRecreation":true,"reopenedSnapshotEqualStat":true,"initialAbsenceRecovers":true,"terminalCodes":["workspace-file/not-regular-file","workspace-file/unknown-workspace","workspace-file/access-denied"],"noAgentActivation":true,"workspaceRegistryUnchanged":true,"modelCalls":0}),
    );
    stop(process).await;
}
