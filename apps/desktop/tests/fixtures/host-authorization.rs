//! Drive API-key sign-in, its live events, persistence and refusal paths without Node.

use super::*;

const KEY: &str = "llm-pi-ai/deepseek";
const SECRET: &str = "fixture-native-login-key";

async fn web(profile: &Path, frontend: &Path) -> (Child, String) {
    let mut command = host_command(profile, frontend, "unused");
    command
        .current_dir(frontend)
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove("DEEPSEEK_API_KEY");
    start_command(command).await
}

fn frontend() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("index.html"),
        "<title>Native authorization</title>",
    )
    .unwrap();
    dir
}

async fn begin(origin: &str, key: &str) -> String {
    let response = rpc(
        origin,
        "authorization.begin",
        "begin",
        json!({"key":key,"method":"api-key"}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["attemptId"].as_str().unwrap().to_owned()
}

async fn state(origin: &str, id: &str) -> Value {
    let response = rpc(
        origin,
        "authorization.state",
        "state",
        json!({"attemptId":id}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["attempt"].clone()
}

async fn answer(origin: &str, id: &str, value: &str) -> Value {
    let current = state(origin, id).await;
    rpc(
        origin,
        "authorization.answer",
        "answer",
        json!({"attemptId":id,"promptId":current["prompt"]["id"],"value":value}),
    )
    .await
}

#[tokio::test]
async fn api_key_login_is_value_free_and_its_record_drives_a_restarted_headless_tool_turn() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = frontend();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({
        "llm-pi-ai":{"providers":{"deepseek":{"baseURL":endpoint,"models":[{"id":MODEL_ID}]}}},
        "agent-default-model":{"provider":"deepseek","model":MODEL_ID}})
        .to_string(),
    );
    let credentials = profile.path().join(".credentials.yaml");
    private_document(&credentials, "# keep credential header\nversion: 1\nrefs:\n  HYDRA_LOGIN_SIBLING: sibling-value # keep reference\nrecords:\n  other/fixture: {kind: grant, payload: {token: sibling-token}} # keep record\n");
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let mut events = socket(&origin, "events.host").await;
    let entries = rpc(&origin, "authorization.list", "list", json!({})).await;
    assert!(entries["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["key"] == "llm-pi-ai/radius"));
    let entry = entries["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == KEY)
        .unwrap();
    assert_eq!(entry["methods"][0]["id"], "api-key");
    assert_eq!(entry["accounts"], json!([]));
    assert_eq!(entry["inFlight"], false);
    let id = begin(&origin, KEY).await;
    let pending = state(&origin, &id).await;
    assert_eq!(pending["prompt"]["kind"], "secret");
    let busy = rpc(&origin, "authorization.list", "busy", json!({})).await;
    assert_eq!(
        busy["value"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == KEY)
            .unwrap()["inFlight"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.begin",
            "duplicate",
            json!({"key":KEY})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "busy-logout",
            json!({"key":KEY})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.answer",
            "stale",
            json!({"attemptId":id,"promptId":uuid::Uuid::new_v4(),"value":SECRET})
        )
        .await["ok"],
        false
    );
    assert_eq!(state(&origin, &id).await, pending);
    let external = fs::read_to_string(&credentials).unwrap().replace(
        "refs:\n",
        "refs:\n  HYDRA_EXTERNAL_EDIT: external-reference\n",
    );
    private_document(&credentials, &external);
    assert_eq!(answer(&origin, &id, SECRET).await["ok"], true);
    let committed = state(&origin, &id).await;
    assert_eq!(committed, json!({"id":id,"status":"authorized"}));
    let record_event = next_frame(&mut events).await;
    let settled = next_frame(&mut events).await;
    assert_eq!(record_event["event"], "credentials/record-updated");
    assert_eq!(record_event["args"], json!([KEY]));
    assert_eq!(settled["event"], "authorization/settled");
    assert_eq!(settled["args"], json!([KEY, "authorized"]));
    for value in [
        &entries,
        &busy,
        &pending,
        &committed,
        &record_event,
        &settled,
    ] {
        assert!(!value.to_string().contains(SECRET));
        assert!(!value.to_string().contains("sibling-token"));
    }
    let saved = fs::read_to_string(&credentials).unwrap();
    for comment in ["keep credential header", "keep reference", "keep record"] {
        assert!(saved.contains(comment), "{saved}")
    }
    assert_eq!(
        rpc(
            &origin,
            "credentials.set",
            "managed-ref",
            json!({"ref":"HYDRA_LOGIN_SECOND","value":"second-value"})
        )
        .await["ok"],
        true
    );
    stop(child).await;

    let mut command = headless(profile.path(), project.path(), &endpoint);
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove("DEEPSEEK_API_KEY");
    let headless = command.arg("Write the login proof").spawn().unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(
        first.authorization.as_deref(),
        Some("Bearer fixture-native-login-key")
    );
    mcp::tool_call(
        &first,
        "login-proof",
        "write",
        json!({"file_path":"proof.txt","content":"Native login survived restart."}),
    )
    .await;
    let second = next_call(&mut calls).await;
    assert_eq!(second.authorization, first.authorization);
    second
        .event(json!({"choices":[{"delta":{"content":"Login proof saved."}}]}))
        .await;
    second.finish().await;
    let output = finish(headless).await;
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"Login proof saved.\n");
    let events = saved_events(profile.path(), &endpoint).await;
    assert!(!json!(events).to_string().contains(SECRET));
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(
        rpc(
            &origin,
            "authorization.state",
            "old-attempt",
            json!({"attemptId":id})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "logout",
            json!({"key":KEY})
        )
        .await["ok"],
        true
    );
    let saved = fs::read_to_string(&credentials).unwrap();
    assert!(!saved.contains(SECRET));
    for retained in [
        "external-reference",
        "sibling-value",
        "sibling-token",
        "second-value",
        "keep record",
    ] {
        assert!(saved.contains(retained), "{saved}")
    }
    stop(child).await;
    let mut command = super::headless(profile.path(), project.path(), &endpoint);
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove("DEEPSEEK_API_KEY");
    let refused = finish(command.arg("Cannot use the forgotten key").spawn().unwrap()).await;
    assert!(!refused.status.success());
    assert!(calls.try_recv().is_err());
    assert_eq!(
        json!({"prompt":pending["prompt"]["message"],"kind":pending["prompt"]["kind"],
        "status":committed["status"],"events":[record_event["event"],settled["event"]],
        "answer":String::from_utf8(output.stdout).unwrap(),"file":fs::read_to_string(project.path().join("proof.txt")).unwrap(),
        "logout":"saved provider record removed; sibling references and records retained"}),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-authorization.json"))
            .unwrap()
    );
}

#[tokio::test]
async fn cancellation_failed_writes_and_orphan_signout_keep_other_credentials() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = frontend();
    let credentials = profile.path().join(".credentials.yaml");
    let original = "version: 1\nrefs: {HYDRA_LOGIN_SIBLING: retained}\nrecords: {orphan/removed: {kind: grant, payload: {secret: retained-until-forgotten}}}\n";
    private_document(&credentials, original);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let mut events = socket(&origin, "events.host").await;
    for payload in [
        json!({"key":"../escape"}),
        json!({"key":"llm-pi-ai/missing"}),
        json!({"key":KEY,"method":"oauth"}),
        json!({"key":KEY,"method":1}),
    ] {
        assert_eq!(
            rpc(&origin, "authorization.begin", "invalid", payload).await["ok"],
            false
        );
    }
    let id = begin(&origin, KEY).await;
    let prompt = state(&origin, &id).await["prompt"]["id"].clone();
    assert_eq!(
        rpc(
            &origin,
            "authorization.cancel",
            "cancel",
            json!({"attemptId":id})
        )
        .await["ok"],
        true
    );
    assert_eq!(state(&origin, &id).await["status"], "cancelled");
    assert_eq!(
        rpc(
            &origin,
            "authorization.answer",
            "late",
            json!({"attemptId":id,"promptId":prompt,"value":SECRET})
        )
        .await["ok"],
        false
    );
    assert_eq!(fs::read_to_string(&credentials).unwrap(), original);
    assert_eq!(
        next_frame(&mut events).await["args"],
        json!([KEY, "cancelled"])
    );
    let empty = begin(&origin, KEY).await;
    assert_eq!(answer(&origin, &empty, "").await["ok"], true);
    assert_eq!(state(&origin, &empty).await["status"], "failed");
    assert_eq!(fs::read_to_string(&credentials).unwrap(), original);
    assert_eq!(
        next_frame(&mut events).await["args"],
        json!([KEY, "failed"])
    );
    let broken = begin(&origin, KEY).await;
    private_document(
        &credentials,
        "version: 99\nsecret: fixture-external-error-secret\n",
    );
    assert_eq!(answer(&origin, &broken, SECRET).await["ok"], true);
    let failed = state(&origin, &broken).await;
    assert_eq!(
        failed,
        json!({"id":broken,"status":"failed","error":"authorization failed"})
    );
    assert!(!failed.to_string().contains(SECRET));
    assert_eq!(
        next_frame(&mut events).await["args"],
        json!([KEY, "failed"])
    );
    assert!(fs::read_to_string(&credentials)
        .unwrap()
        .contains("fixture-external-error-secret"));
    private_document(&credentials, original);
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "account",
            json!({"key":KEY,"accountId":"unavailable"})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.usage",
            "usage",
            json!({"key":KEY,"accountId":"unavailable"})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "orphan",
            json!({"key":"orphan/removed"})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        next_frame(&mut events).await["args"],
        json!(["orphan/removed"])
    );
    let saved = fs::read_to_string(&credentials).unwrap();
    assert!(saved.contains("HYDRA_LOGIN_SIBLING"));
    assert!(!saved.contains("retained-until-forgotten"));
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "absent",
            json!({"key":"orphan/removed"})
        )
        .await["ok"],
        true
    );
    stop(child).await;
}

#[tokio::test]
async fn attempts_are_bounded_without_evicting_a_different_pending_flow() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = frontend();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let pending = begin(&origin, "llm-pi-ai/openai").await;
    let oldest = begin(&origin, KEY).await;
    assert_eq!(
        rpc(
            &origin,
            "authorization.cancel",
            "oldest",
            json!({"attemptId":oldest})
        )
        .await["ok"],
        true
    );
    let mut latest = String::new();
    for _ in 0..129 {
        latest = begin(&origin, KEY).await;
        assert_eq!(
            rpc(
                &origin,
                "authorization.cancel",
                "bounded",
                json!({"attemptId":latest})
            )
            .await["ok"],
            true
        );
    }
    assert_eq!(
        rpc(
            &origin,
            "authorization.state",
            "evicted",
            json!({"attemptId":oldest})
        )
        .await["ok"],
        false
    );
    assert_eq!(state(&origin, &latest).await["status"], "cancelled");
    assert_eq!(state(&origin, &pending).await["status"], "running");
    assert!(!profile.path().join(".credentials.yaml").exists());
    stop(child).await;
}

#[tokio::test]
async fn a_disconnected_answer_commits_and_repeating_the_key_emits_only_settlement() {
    use tokio::io::AsyncWriteExt;

    let profile = tempfile::tempdir().unwrap();
    let frontend = frontend();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let mut events = socket(&origin, "events.host").await;
    let id = begin(&origin, KEY).await;
    let prompt = state(&origin, &id).await["prompt"]["id"].clone();
    let body =
        json!({"type":"client-request","rpcId":"disconnected","method":"authorization.answer",
        "payload":{"attemptId":id,"promptId":prompt,"value":SECRET}})
        .to_string();
    let authority = origin.strip_prefix("http://").unwrap();
    let mut carrier = TcpStream::connect(authority).await.unwrap();
    carrier.write_all(format!("POST /api/authorization.answer HTTP/1.1\r\nHost: {authority}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
    carrier.shutdown().await.unwrap();
    drop(carrier);
    assert_eq!(
        next_frame(&mut events).await["event"],
        "credentials/record-updated"
    );
    assert_eq!(
        next_frame(&mut events).await["args"],
        json!([KEY, "authorized"])
    );
    assert_eq!(state(&origin, &id).await["status"], "authorized");
    let committed = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let repeated = begin(&origin, KEY).await;
    assert_eq!(answer(&origin, &repeated, SECRET).await["ok"], true);
    assert_eq!(
        next_frame(&mut events).await["event"],
        "authorization/settled"
    );
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        committed
    );
    stop(child).await;
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(
        rpc(
            &origin,
            "authorization.state",
            "transient",
            json!({"attemptId":id})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        committed
    );
    stop(child).await;
}
