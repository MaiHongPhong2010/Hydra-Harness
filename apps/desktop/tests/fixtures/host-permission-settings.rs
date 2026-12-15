//! Exercise Settings permission broadcasts through the native wire and durable session log.

use super::*;

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, web, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

async fn open(origin: &str, id: &Value) {
    let response = rpc(origin, "session.create", "open", json!({"sessionId":id})).await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn history(origin: &str, id: &Value) -> Value {
    let response = rpc(
        origin,
        "session.history",
        "read",
        json!({"sessionId":id,"limit":256}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response
}

async fn permission(origin: &str, id: &Value) -> Value {
    history(origin, id).await["value"]["projections"]["values"]["permissions"]["currentValue"]
        .clone()
}

fn broadcast(preset: &str) -> Value {
    json!({"ns":"permission","applyPermissionToOpenSessions":true,
        "ops":[{"op":"set","path":["defaultPreset"],"value":preset}]})
}

async fn select(origin: &str, payload: Value) -> Value {
    rpc(origin, "settings.mutate", "select-permission", payload).await
}

fn outcomes(result: &Value) -> Vec<Value> {
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["permissionResults"]
        .as_array()
        .unwrap()
        .clone()
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn permission_settings_save_default_report_each_session_and_retry_without_rewriting_successes(
) {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Permission Settings</title>",
    )
    .unwrap();
    let (endpoint, _) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let mut sessions = Vec::new();
    for _ in 0..4 {
        let response = rpc(
            &origin,
            "session.create",
            "create",
            json!({"cwd":web.path()}),
        )
        .await;
        let id = response["value"]["sessionId"].clone();
        let pinned = rpc(
            &origin,
            "commands/execute",
            "pin",
            json!({"args":{"agentId":id,"line":"/permission danger-full-access","images":[]}}),
        )
        .await;
        assert_eq!(pinned["ok"], true, "{pinned}");
        sessions.push(id);
    }
    let [idle, broken, archived, cold]: [Value; 4] = sessions.try_into().unwrap();
    stop(child).await;

    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    for id in [&idle, &broken, &archived] {
        open(&origin, id).await;
    }
    let archived_response = rpc(
        &origin,
        "workspace.archiveSession",
        "archive",
        json!({"sessionId":archived}),
    )
    .await;
    assert_eq!(archived_response["ok"], true);
    let blank = rpc(
        &origin,
        "session.create",
        "blank",
        json!({"cwd":web.path()}),
    )
    .await["value"]["sessionId"]
        .clone();
    let broken_file = transcript_path(profile.path(), broken.as_str().unwrap());
    let original = fs::read(&broken_file).unwrap();
    let mut corrupt = original.clone();
    *corrupt.last_mut().unwrap() ^= 0x80;
    fs::write(&broken_file, &corrupt).unwrap();
    let selected = select(&origin, broadcast("read-only")).await;
    let results = outcomes(&selected);
    assert_eq!(results.len(), 3);
    for (id, accepted) in [(&idle, true), (&blank, true), (&broken, false)] {
        assert_eq!(
            results.iter().find(|row| row["sessionId"] == *id).unwrap()["ok"],
            accepted
        );
    }
    assert_eq!(selected["value"]["value"]["defaultPreset"], "read-only");
    assert_eq!(fs::read(&broken_file).unwrap(), corrupt);
    let idle_file = transcript_path(profile.path(), idle.as_str().unwrap());
    let blank_file = transcript_path(profile.path(), blank.as_str().unwrap());
    let saved_idle = fs::read(&idle_file).unwrap();
    let saved_blank = fs::read(&blank_file).unwrap();
    assert_eq!(permission(&origin, &idle).await, "read-only");
    assert_eq!(permission(&origin, &blank).await, "read-only");
    assert_eq!(permission(&origin, &archived).await, "danger-full-access");
    assert_eq!(permission(&origin, &cold).await, "danger-full-access");
    fs::write(&broken_file, original).unwrap();
    let mut retry = broadcast("read-only");
    retry["expectedRevision"] = selected["value"]["revision"].clone();
    let retried = select(&origin, retry.clone()).await;
    assert!(outcomes(&retried).iter().all(|result| result["ok"] == true));
    assert_eq!(fs::read(&idle_file).unwrap(), saved_idle);
    assert_eq!(fs::read(&blank_file).unwrap(), saved_blank);
    assert_eq!(retried["value"]["revision"], selected["value"]["revision"]);
    assert_eq!(permission(&origin, &broken).await, "read-only");
    for invalid in [
        json!({"ns":"permission","applyPermissionToOpenSessions":true,"ops":[]}),
        json!({"ns":"permission","applyPermissionToOpenSessions":true,"ops":[{"op":"set","path":[],"value":{}}]}),
        json!({"ns":"permission","workspaceId":"missing","applyPermissionToOpenSessions":true,"ops":[{"op":"unset","path":["defaultPreset"]}]}),
        broadcast("invalid-preset"),
    ] {
        assert_eq!(
            select(&origin, invalid).await["error"]["code"],
            "settings-rejected"
        );
    }
    let missing_origin = reqwest::Client::new().post(format!("{origin}/api/settings.mutate"))
        .json(&json!({"type":"client-request","method":"settings.mutate","rpcId":"no-origin","payload":broadcast("workspace-write")}))
        .send().await.unwrap();
    assert_eq!(missing_origin.status(), reqwest::StatusCode::FORBIDDEN);
    let reset = select(&origin, json!({"ns":"permission","applyPermissionToOpenSessions":true,
        "ops":[{"op":"unset","path":["defaultPreset"]}],"expectedRevision":selected["value"]["revision"]})).await;
    assert_eq!(reset["value"]["value"]["defaultPreset"], "workspace-write");
    assert!(outcomes(&reset).iter().all(|result| result["ok"] == true));
    retry["ops"][0]["value"] = json!("danger-full-access");
    assert_eq!(
        select(&origin, retry).await["error"]["code"],
        "settings-conflict"
    );
    assert_eq!(permission(&origin, &idle).await, "workspace-write");
    let idle_history = history_events(&history(&origin, &idle).await);
    assert_eq!(
        idle_history
            .iter()
            .filter(|event| event["type"] == "command/run")
            .count(),
        1
    );
    let changed: Vec<_> = idle_history
        .iter()
        .filter(|event| event["type"] == "permission/preset")
        .map(|event| event["data"].clone())
        .collect();
    assert_eq!(
        json!({"idleSelections":changed,"archived":permission(&origin,&archived).await,"cold":permission(&origin,&cold).await}),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-permission-settings.json"))
            .unwrap()
    );
    stop(child).await;

    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    for id in [&idle, &blank, &broken] {
        assert_eq!(permission(&origin, id).await, "workspace-write");
    }
    let fresh = rpc(
        &origin,
        "session.create",
        "new-default",
        json!({"cwd":web.path()}),
    )
    .await;
    assert_eq!(
        permission(&origin, &fresh["value"]["sessionId"]).await,
        "workspace-write"
    );
    stop(child).await;
}

#[tokio::test]
async fn permission_settings_revoke_an_open_approval_and_recheck_a_previously_offered_write() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Live permissions</title>",
    )
    .unwrap();
    let (url, mut requests) = mcp::mcp_server().await;
    private_document(&profile.path().join("settings.yaml"), &json!({"mcp-servers":{"servers":[{"name":"fixture","enabled":true,
        "transport":"streamable-http","url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}}).to_string());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let project = rpc(
        &origin,
        "workspace.create",
        "workspace",
        json!({"path":web.path()}),
    )
    .await;
    let opened = rpc(
        &origin,
        "session.create",
        "open",
        json!({"workspaceId":project["value"]["workspace"]["workspaceId"]}),
    )
    .await;
    let session = opened["value"]["sessionId"].clone();
    let id = session.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "prompt",
            prompt(id, "Check the tool permission")
        )
        .await["ok"],
        true
    );
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    mcp::tool_call(
        &first,
        "find",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let found = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    mcp::load_weather(&found).await;
    let loaded = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    mcp::tool_call(&loaded, "external", mcp::TOOL, json!({"city":"Hue"})).await;
    let pending = mcp::pending(&mut mux).await;
    let switched = select(&origin, broadcast("danger-full-access")).await;
    assert_eq!(
        outcomes(&switched),
        vec![json!({"sessionId":session,"ok":true})]
    );
    assert_eq!(
        mcp::approval(&origin, &pending, "allowed-once", &session).await,
        json!({"accepted":false,"reason":"not-pending"})
    );
    let blocked = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        blocked.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"],
        "Session approval policy rejected the tool call"
    );
    assert_eq!(
        outcomes(&select(&origin, broadcast("read-only")).await),
        vec![json!({"sessionId":session,"ok":true})]
    );
    mcp::tool_call(
        &blocked,
        "late-write",
        "write",
        json!({"file_path":"blocked.txt","content":"do not save"}),
    )
    .await;
    let checked = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(checked.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("read-only"));
    assert!(!web.path().join("blocked.txt").exists());
    assert!(!std::iter::from_fn(|| requests.try_recv().ok())
        .any(|request| request["method"] == "tools/call"));
    checked.finish().await;
    ended(&mut mux).await;
    assert_eq!(permission(&origin, &session).await, "read-only");
    stop(child).await;
}
