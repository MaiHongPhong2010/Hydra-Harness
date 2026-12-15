//! Exercise native content search and permanent deletion through real chat RPCs.

use super::*;

async fn apply(origin: &str, method: &str, payload: Value) -> Value {
    let response = rpc(origin, method, &format!("session-management-{}", uuid::Uuid::new_v4()), payload).await;
    assert_eq!(response["ok"], true, "{method}: {response}");
    response["value"].clone()
}

async fn idle(origin: &str, session: &str) {
    timeout(WAIT, async {
        loop {
            let items = apply(origin, "session.list", json!({})).await;
            if items["items"].as_array().unwrap().iter().any(|item| item["sessionId"] == session && item["running"] == false) { return; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
}

async fn turn(origin: &str, id: &str, input: &str, output: &str, calls: &mut mpsc::Receiver<ModelCall>) {
    apply(origin, "session.prompt", prompt(id, input)).await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    call.event(json!({"choices":[{"delta":{"reasoning_content":"private hidden reasoning"}}]})).await;
    call.answer(output).await;
    idle(origin, id).await;
}

#[tokio::test]
async fn native_session_search_and_delete_survive_restart_and_publish_actual_registry_changes() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Native session management</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let workspace = apply(&origin, "workspace.create", json!({"path":web.path()})).await["workspace"]["workspaceId"].clone();
    for id in ["search-first", "search-second", "search-miss"] {
        apply(&origin, "session.create", json!({"sessionId":id,"workspaceId":workspace})).await;
    }
    turn(&origin, "search-first", "Needle phrase", "needle phrase needle phrase", &mut calls).await;
    turn(&origin, "search-second", "needle phrase", "Other answer", &mut calls).await;
    turn(&origin, "search-miss", "needles phrase", "No literal phrase here", &mut calls).await;
    let search = apply(&origin, "session.search", json!({"query":" NEEDLE   phrase "})).await;
    assert_eq!(search, json!({"items":[{"sessionId":"search-first","snippet":"needle phrase needle phrase"},{"sessionId":"search-second","snippet":"needle phrase"}],"hasMore":false}));
    let syntax = apply(&origin, "session.search", json!({"query":"phrase\" OR *"})).await;
    assert_eq!(syntax, json!({"items":[],"hasMore":false}));
    assert_eq!(apply(&origin, "session.search", json!({"query":"private hidden reasoning"})).await["items"], json!([]));
    let mut invalid = Vec::new();
    for query in [" ".to_owned(), "x\0y".into(), "😀".repeat(251)] {
        let response = rpc(&origin, "session.search", "invalid-search", json!({"query":query})).await;
        assert_eq!(response["ok"], false);
        invalid.push(response["error"]["code"].clone());
    }
    apply(&origin, "workspace.archiveSession", json!({"sessionId":"search-first"})).await;
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let restarted = apply(&origin, "session.search", json!({"query":"needle phrase"})).await;
    assert_eq!(restarted, search);
    let path = transcript_path(profile.path(), "search-first");
    let mut host = socket(&origin, "events.host").await;
    let deleted = apply(&origin, "session.delete", json!({"sessionId":"search-first"})).await;
    assert_eq!(deleted, json!({"deleted":true,"sessionIds":["search-first"]}));
    assert!(!path.parent().unwrap().exists());
    let removed = timeout(WAIT, async {
        loop {
            let frame = next_frame(&mut host).await;
            if frame["type"] == "host/session-removed" { return frame; }
        }
    }).await.unwrap();
    assert_eq!(removed, json!({"type":"host/session-removed","sessionId":"search-first","deleted":true}));
    let registry = apply(&origin, "workspace.list", json!({})).await;
    assert_eq!(registry["archivedSessionIds"], json!([]));
    assert_eq!(registry["items"][0]["sessionIds"], json!(["search-miss","search-second"]));
    let after = apply(&origin, "session.search", json!({"query":"needle phrase"})).await;
    assert_eq!(after, json!({"items":[{"sessionId":"search-second","snippet":"needle phrase"}],"hasMore":false}));
    let missing = rpc(&origin, "session.history", "deleted-history", json!({"sessionId":"search-first"})).await;
    assert_eq!(missing["error"]["code"], "session-not-found");
    let repeated = apply(&origin, "session.delete", json!({"sessionId":"search-first"})).await;
    let snapshot = json!({"search":search,"syntaxAsData":syntax,"invalidQueryCodes":invalid,"afterRestart":restarted,
        "deleted":deleted,"removedFrame":removed,"workspaceSessions":registry["items"][0]["sessionIds"],
        "archivedSessionIds":registry["archivedSessionIds"],"afterDelete":after,"repeatedDelete":repeated});
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-session-management.json");
    assert_eq!(snapshot, serde_json::from_slice::<Value>(&fs::read(golden).unwrap()).unwrap(),
        "actual native session-management transcript:\n{}", serde_json::to_string_pretty(&snapshot).unwrap());
    stop(child).await;
}

#[tokio::test]
async fn native_session_deletion_refuses_running_work_and_hardlinks_then_unlinks_nested_junctions() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Session deletion safety</title>").unwrap();
    let sentinel = outside.path().join("sentinel.bin");
    fs::write(&sentinel, b"outside\0sentinel\xff").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    apply(&origin, "session.create", json!({"sessionId":"delete-busy","cwd":web.path()})).await;
    apply(&origin, "session.prompt", prompt("delete-busy", "Keep this active turn intact")).await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let refused = rpc(&origin, "session.delete", "delete-active", json!({"sessionId":"delete-busy"})).await;
    assert_eq!(refused["error"]["code"], "agent-busy");
    call.answer("The original model request still completes.").await;
    idle(&origin, "delete-busy").await;
    let transcript = transcript_path(profile.path(), "delete-busy");
    let original = fs::read(&transcript).unwrap();
    let external_log = outside.path().join("linked-transcript.bin");
    fs::hard_link(&transcript, &external_log).unwrap();
    workspace_files::link_directory(&transcript.parent().unwrap().join("outside-junction"), outside.path());
    let refused = rpc(&origin, "session.delete", "delete-hardlink", json!({"sessionId":"delete-busy"})).await;
    assert_eq!(refused["error"]["code"], "internal");
    assert_eq!(fs::read(&external_log).unwrap(), original);
    assert_eq!(fs::read(&sentinel).unwrap(), b"outside\0sentinel\xff");
    fs::remove_file(&external_log).unwrap();
    assert_eq!(apply(&origin, "session.delete", json!({"sessionId":"delete-busy"})).await,
        json!({"deleted":true,"sessionIds":["delete-busy"]}));
    assert!(!transcript.parent().unwrap().exists());
    assert_eq!(fs::read(&sentinel).unwrap(), b"outside\0sentinel\xff");
    stop(child).await;
}
