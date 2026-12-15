//! Exercise hook administration, trust and command decisions through the packaged native Host.

use super::*;

fn configure_shell(profile: &Path) {
    let field = if cfg!(windows) {
        "pwshPath"
    } else {
        "bashPath"
    };
    private_document(
        &profile.join("settings.yaml"),
        &json!({"shell":{field:shell::shell_path()}}).to_string(),
    );
}

async fn inventory(origin: &str, method: &str, args: Value) -> Value {
    let result = rpc(
        origin,
        &format!("pluginInventory/{method}"),
        "hooks",
        json!({"args":args}),
    )
    .await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

fn deny() -> String {
    if cfg!(windows) {
        "[Console]::Error.WriteLine('HOOK_DENIED'); exit 2".to_owned()
    } else {
        "printf '%s\\n' HOOK_DENIED >&2; exit 2".to_owned()
    }
}

fn context(event: &str, marker: &str) -> String {
    let output = json!({"hookSpecificOutput":{"hookEventName":event,"additionalContext":marker}});
    if cfg!(windows) {
        format!("Write-Output '{output}'")
    } else {
        format!("printf '%s\\n' '{output}'")
    }
}

fn definition(event: &str, command: &str) -> Value {
    json!({"hooks":{event:[{"matcher":"todo_write","hooks":[{"type":"command","command":command,"timeout":10}]}]}})
}

async fn define(origin: &str, name: &str, dialect: &str, event: &str, command: &str) -> Value {
    inventory(origin, "defineHookRecord", json!({"request":{"name":name,"mode":"create","dialect":dialect,"config":definition(event,command)}})).await
}

async fn enable(origin: &str, name: &str, enabled: bool) -> Value {
    inventory(
        origin,
        "setHookRecordEnabled",
        json!({"request":{"name":name,"enabled":enabled}}),
    )
    .await
}

fn records(snapshot: &Value) -> Vec<Value> {
    let mut rows: Vec<_> = snapshot["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| json!({"name":row["name"],"enabled":row["enabled"],"status":row["status"]}))
        .collect();
    rows.sort_by_key(|row| row["name"].as_str().unwrap().to_owned());
    rows
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn create(origin: &str, id: &str, cwd: &Path) {
    let registered = rpc(
        origin,
        "workspace.create",
        "hook-workspace",
        json!({"path":cwd}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let workspace = &registered["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string(), "{registered}");
    assert_eq!(
        rpc(
            origin,
            "session.create",
            "create",
            json!({"sessionId":id,"workspaceId":workspace})
        )
        .await["ok"],
        true
    );
}

async fn begin(origin: &str, id: &str, calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            "prompt",
            prompt(id, "Track the hook fixture")
        )
        .await["value"]["accepted"],
        true
    );
    next(calls).await
}

async fn finish(call: ModelCall, mux: &mut WebSocketStream<TcpStream>) {
    call.event(json!({"choices":[{"delta":{"content":"Hook fixture complete"}}]}))
        .await;
    call.finish().await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

async fn history(origin: &str, id: &str) -> Value {
    rpc(
        origin,
        "session.history",
        "history",
        json!({"sessionId":id,"limit":256}),
    )
    .await
}

fn has_event(events: &[Value], name: &str) -> bool {
    events.iter().any(|event| event["type"] == name)
}

#[tokio::test]
async fn native_hook_records_persist_and_change_real_prompt_and_tool_decisions() {
    let profile = tempfile::tempdir().unwrap();
    configure_shell(profile.path());
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Hooks</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(
        inventory(&origin, "listHookRecords", json!({})).await,
        json!({"records":[]})
    );
    define(&origin, "deny-tools", "claude-code", "PreToolUse", &deny()).await;
    define(
        &origin,
        "prompt-context",
        "claude-code",
        "UserPromptSubmit",
        &context("UserPromptSubmit", "USER_HOOK_CONTEXT"),
    )
    .await;
    let added = define(
        &origin,
        "post-context",
        "codex",
        "PostToolUse",
        &context("PostToolUse", "POST_HOOK_CONTEXT"),
    )
    .await;
    assert!(added["records"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["enabled"] == false));
    for request in [
        json!({"name":"deny-tools","mode":"create","dialect":"claude-code","config":definition("PreToolUse",&deny())}),
        json!({"name":"empty","mode":"create","dialect":"claude-code","config":{"hooks":{}}}),
        json!({"name":"relative","mode":"create","dialect":"claude-code","configPath":"hooks.json"}),
    ] {
        assert_eq!(
            rpc(
                &origin,
                "pluginInventory/defineHookRecord",
                "reject",
                json!({"args":{"request":request}})
            )
            .await["ok"],
            false
        );
    }
    for name in ["deny-tools", "prompt-context", "post-context"] {
        enable(&origin, name, true).await;
    }
    let id = "hook-blocked";
    create(&origin, id, web.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    let first = begin(&origin, id, &mut calls).await;
    assert!(
        first.payload["messages"]
            .to_string()
            .contains("USER_HOOK_CONTEXT"),
        "{}",
        first.payload
    );
    mcp::tool_call(
        &first,
        "blocked",
        "todo_write",
        json!({"todos":[{"content":"MUST_NOT_APPEAR","status":"pending"}]}),
    )
    .await;
    let blocked = next(&mut calls).await;
    assert!(
        blocked.payload["messages"]
            .to_string()
            .contains("HOOK_DENIED"),
        "{}",
        blocked.payload
    );
    finish(blocked, &mut mux).await;
    let blocked_history = history(&origin, id).await;
    assert!(!blocked_history["value"]["projections"]["values"]["todos"]
        .to_string()
        .contains("MUST_NOT_APPEAR"));
    let events = history_events(&blocked_history);
    assert!(has_event(&events, "hook/invoked") && has_event(&events, "hook/result"));
    assert!(events
        .iter()
        .any(|event| event.to_string().contains("USER_HOOK_CONTEXT")));
    enable(&origin, "deny-tools", false).await;
    let id = "hook-allowed";
    create(&origin, id, web.path()).await;
    let first = begin(&origin, id, &mut calls).await;
    mcp::tool_call(
        &first,
        "allowed",
        "todo_write",
        json!({"todos":[{"content":"ALLOWED_TODO","status":"pending"}]}),
    )
    .await;
    let allowed = next(&mut calls).await;
    assert!(
        allowed.payload["messages"]
            .to_string()
            .contains("POST_HOOK_CONTEXT"),
        "{}",
        allowed.payload
    );
    finish(allowed, &mut mux).await;
    let allowed_history = history(&origin, id).await;
    assert!(allowed_history["value"]["projections"]["values"]["todos"]
        .to_string()
        .contains("ALLOWED_TODO"));
    assert!(history_events(&allowed_history)
        .iter()
        .any(|event| event.to_string().contains("POST_HOOK_CONTEXT")));
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let reopened = inventory(&origin, "listHookRecords", json!({})).await;
    assert_eq!(
        records(&reopened),
        json!([
            {"name":"deny-tools","enabled":false,"status":"stopped"},
            {"name":"post-context","enabled":true,"status":"started"},
            {"name":"prompt-context","enabled":true,"status":"started"}
        ])
        .as_array()
        .unwrap()
        .to_vec()
    );
    for name in ["deny-tools", "prompt-context", "post-context"] {
        inventory(
            &origin,
            "removeHookRecord",
            json!({"request":{"name":name}}),
        )
        .await;
    }
    let remaining = inventory(&origin, "listHookRecords", json!({})).await;
    let actual = json!({"created":records(&added),"restart":records(&reopened),"removed":remaining["records"],"promptContextLogged":true,"preToolBlocked":true,"postToolContextLogged":true,"hookAuditLogged":true});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-hooks.json")).unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn native_imported_hook_trust_is_digest_bound_and_revoke_stops_commands() {
    const ID: &str = "fixture-bundle@0123456789abcdef";
    let profile = tempfile::tempdir().unwrap();
    configure_shell(profile.path());
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Imported hooks</title>",
    )
    .unwrap();
    let root = imported::install(profile.path(), "http://127.0.0.1:9/mcp", "portable");
    fs::write(
        root.join("hooks.json"),
        definition("PreToolUse", &deny()).to_string(),
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let pending = inventory(&origin, "infoPlugin", json!({"identityOrName":ID})).await;
    assert_eq!(pending["hookTrustState"], "pending");
    assert!(!pending["hooks"].as_array().unwrap().is_empty());
    inventory(&origin, "enablePlugin", json!({"identityOrName":ID})).await;
    let trusted = inventory(&origin, "trustPlugin", json!({"identityOrName":ID})).await;
    assert_eq!(trusted["plugins"][0]["hookTrustState"], "trusted");
    let digest = trusted["plugins"][0]["hookDefinitionDigest"].clone();
    assert!(digest.as_str().is_some_and(|value| !value.is_empty()));
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let restarted = inventory(&origin, "infoPlugin", json!({"identityOrName":ID})).await;
    assert_eq!(restarted["hookTrustState"], "trusted");
    assert_eq!(restarted["hookDefinitionDigest"], digest);
    let mut mux = socket(&origin, "events.mux").await;
    let id = "imported-hook-blocked";
    create(&origin, id, web.path()).await;
    let first = begin(&origin, id, &mut calls).await;
    mcp::tool_call(
        &first,
        "blocked",
        "todo_write",
        json!({"todos":[{"content":"TRUSTED_MUST_BLOCK","status":"pending"}]}),
    )
    .await;
    let blocked = next(&mut calls).await;
    assert!(blocked.payload["messages"]
        .to_string()
        .contains("HOOK_DENIED"));
    finish(blocked, &mut mux).await;
    assert!(
        !history(&origin, id).await["value"]["projections"]["values"]["todos"]
            .to_string()
            .contains("TRUSTED_MUST_BLOCK")
    );
    let revoked = inventory(&origin, "untrustPlugin", json!({"identityOrName":ID})).await;
    assert_eq!(revoked["plugins"][0]["hookTrustState"], "pending");
    assert_eq!(revoked["plugins"][0]["enabled"], true);
    let id = "imported-hook-revoked";
    create(&origin, id, web.path()).await;
    let first = begin(&origin, id, &mut calls).await;
    mcp::tool_call(
        &first,
        "allowed",
        "todo_write",
        json!({"todos":[{"content":"REVOKED_ALLOWED","status":"pending"}]}),
    )
    .await;
    let allowed = next(&mut calls).await;
    assert!(!allowed.payload["messages"]
        .to_string()
        .contains("HOOK_DENIED"));
    finish(allowed, &mut mux).await;
    assert!(
        history(&origin, id).await["value"]["projections"]["values"]["todos"]
            .to_string()
            .contains("REVOKED_ALLOWED")
    );
    inventory(&origin, "trustPlugin", json!({"identityOrName":ID})).await;
    fs::write(
        root.join("hooks.json"),
        definition("PreToolUse", &context("PreToolUse", "CHANGED_HOOK")).to_string(),
    )
    .unwrap();
    let changed = inventory(&origin, "infoPlugin", json!({"identityOrName":ID})).await;
    assert_eq!(changed["hookTrustState"], "pending");
    assert_ne!(changed["hookDefinitionDigest"], digest);
    stop(child).await;
}

#[tokio::test]
async fn native_hook_session_start_context_and_stop_continuation_use_the_turn_guard() {
    let profile = tempfile::tempdir().unwrap();
    configure_shell(profile.path());
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Hook lifecycle</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let start_command = context("SessionStart", "SESSION_HOOK_CONTEXT");
    inventory(&origin, "defineHookRecord", json!({"request":{
        "name":"session-context","mode":"create","dialect":"claude-code",
        "config":{"hooks":{"SessionStart":[{"matcher":"*","hooks":[{"type":"command","command":start_command,"timeout":10}]}]}}
    }})).await;
    let stop_command = if cfg!(windows) {
        "$payload = [Console]::In.ReadToEnd() | ConvertFrom-Json; if ($payload.stop_hook_active) { [Console]::Error.WriteLine('STOP_ACTIVE'); exit 0 }; [Console]::Error.WriteLine('STOP_FIRST'); exit 2"
    } else {
        "IFS= read -r payload || true; case \"$payload\" in *'\"stop_hook_active\":true'*) printf '%s\\n' STOP_ACTIVE >&2;; *) printf '%s\\n' STOP_FIRST >&2; exit 2;; esac"
    };
    define(&origin, "stop-review", "claude-code", "Stop", stop_command).await;
    enable(&origin, "session-context", true).await;
    enable(&origin, "stop-review", true).await;
    let id = "hook-session-stop";
    create(&origin, id, web.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    let first = begin(&origin, id, &mut calls).await;
    assert!(first.payload["messages"]
        .to_string()
        .contains("SESSION_HOOK_CONTEXT"));
    first
        .event(json!({"choices":[{"delta":{"content":"Initial answer"}}]}))
        .await;
    first.finish().await;
    let continued = next(&mut calls).await;
    assert!(continued.payload["messages"]
        .to_string()
        .contains("STOP_FIRST"));
    finish(continued, &mut mux).await;
    assert!(
        calls.try_recv().is_err(),
        "Stop must allow the continued answer to end its turn"
    );
    let rows = history_events(&history(&origin, id).await);
    assert_eq!(
        rows.iter().filter(|row| row["type"] == "turn/end").count(),
        1
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["type"] == "hook/invoked" && row["data"]["point"] == "SessionStart")
            .count(),
        1
    );
    let stops: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "hook/result" && row["data"]["point"] == "Stop")
        .collect();
    assert_eq!(stops.len(), 2, "{rows:?}");
    assert!(stops[0].to_string().contains("STOP_FIRST"));
    assert!(stops[1].to_string().contains("STOP_ACTIVE"));
    assert!(rows
        .iter()
        .any(|row| row.to_string().contains("SESSION_HOOK_CONTEXT")));
    stop(child).await;
}

#[tokio::test]
async fn native_hook_blocked_prompt_never_reaches_a_later_provider_request() {
    let profile = tempfile::tempdir().unwrap();
    configure_shell(profile.path());
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Prompt rejection</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    define(
        &origin,
        "prompt-denial",
        "claude-code",
        "UserPromptSubmit",
        &deny(),
    )
    .await;
    enable(&origin, "prompt-denial", true).await;
    let id = "hook-prompt-rejected";
    create(&origin, id, web.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    let accepted = rpc(
        &origin,
        "session.prompt",
        "rejected",
        prompt(id, "REJECTED_PROMPT_MUST_NEVER_REACH_MODEL"),
    )
    .await;
    assert_eq!(accepted["value"]["accepted"], true);
    timeout(WAIT, async {
        while next_event(&mut mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
    assert!(
        calls.try_recv().is_err(),
        "Rejected prompt must end without calling the provider"
    );
    let rejected = history_events(&history(&origin, id).await);
    assert!(
        rejected
            .iter()
            .any(|row| row.to_string().contains("HOOK_BLOCKED")),
        "{rejected:?}"
    );
    assert!(has_event(&rejected, "hook/invoked") && has_event(&rejected, "hook/result"));
    enable(&origin, "prompt-denial", false).await;
    let allowed = begin(&origin, id, &mut calls).await;
    assert!(
        !allowed.payload["messages"]
            .to_string()
            .contains("REJECTED_PROMPT_MUST_NEVER_REACH_MODEL"),
        "{}",
        allowed.payload
    );
    finish(allowed, &mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn native_hook_subagent_context_and_completion_are_logged_in_the_child() {
    let profile = tempfile::tempdir().unwrap();
    configure_shell(profile.path());
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Child hooks</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    for (name, event) in [
        ("child-start", "SubagentStart"),
        ("child-stop", "SubagentStop"),
    ] {
        let command = context(event, "SUBAGENT_HOOK_CONTEXT");
        inventory(&origin, "defineHookRecord", json!({"request":{
            "name":name,"mode":"create","dialect":"claude-code",
            "config":{"hooks":{event:[{"matcher":"general-purpose","hooks":[{"type":"command","command":command,"timeout":10}]}]}}
        }})).await;
        enable(&origin, name, true).await;
    }
    let parent = "hook-child-parent";
    create(&origin, parent, web.path()).await;
    let first = begin(&origin, parent, &mut calls).await;
    assert!(!first.payload["messages"]
        .to_string()
        .contains("SUBAGENT_HOOK_CONTEXT"));
    mcp::tool_call(&first, "child-hook", "subagent", json!({"description":"Hook child fixture","prompt":"Answer from the hook child","run_in_background":false})).await;
    let delegated = next(&mut calls).await;
    assert!(
        delegated.payload["messages"]
            .to_string()
            .contains("SUBAGENT_HOOK_CONTEXT"),
        "{}",
        delegated.payload
    );
    delegated.answer("Child hook completed").await;
    let resumed = next(&mut calls).await;
    let listed = rpc(
        &origin,
        "subagent.list",
        "children",
        json!({"parentSessionId":parent}),
    )
    .await;
    assert_eq!(listed["ok"], true, "{listed}");
    let entry = listed["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["label"] == "Hook child fixture")
        .unwrap();
    let logged = rpc(&origin, "subagent.history", "child-hooks", json!({"parentSessionId":parent,"childSessionId":entry["id"],"mode":entry["mode"],"maxMessages":256})).await;
    assert_eq!(logged["ok"], true, "{logged}");
    let rows = history_events(&logged);
    for event in ["SubagentStart", "SubagentStop"] {
        assert!(
            rows.iter()
                .any(|row| row["type"] == "hook/invoked" && row["data"]["point"] == event),
            "{rows:?}"
        );
        assert!(
            rows.iter()
                .any(|row| row["type"] == "hook/result" && row["data"]["point"] == event),
            "{rows:?}"
        );
    }
    assert!(rows
        .iter()
        .any(|row| row.to_string().contains("SUBAGENT_HOOK_CONTEXT")));
    let mut mux = socket(&origin, "events.mux").await;
    finish(resumed, &mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn native_hook_code_mode_cannot_bypass_nested_tool_denial() {
    let profile = tempfile::tempdir().unwrap();
    configure_shell(profile.path());
    let settings = profile.path().join("settings.yaml");
    let mut document: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    document["tools"] = json!({"mode":"code"});
    private_document(&settings, &document.to_string());
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Nested hook</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    define(&origin, "nested-deny", "claude-code", "PreToolUse", &deny()).await;
    enable(&origin, "nested-deny", true).await;
    let id = "hook-code-nested";
    create(&origin, id, web.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    let first = begin(&origin, id, &mut calls).await;
    assert!(first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "run_code"));
    mcp::tool_call(&first, "nested", "run_code", json!({"code":"try { return await tools.todo_write({todos:[{content:'NESTED_MUST_NOT_APPEAR',status:'pending'}]}); } catch (error) { return String(error); }","description":"Verify nested tool hook enforcement"})).await;
    let rejected = next(&mut calls).await;
    assert!(
        rejected.payload["messages"]
            .to_string()
            .contains("HOOK_DENIED"),
        "{}",
        rejected.payload
    );
    finish(rejected, &mut mux).await;
    let logged = history(&origin, id).await;
    assert!(!logged["value"]["projections"]["values"]["todos"]
        .to_string()
        .contains("NESTED_MUST_NOT_APPEAR"));
    let rows = history_events(&logged);
    assert!(rows
        .iter()
        .any(|row| row["type"] == "hook/invoked" && row["data"]["point"] == "PreToolUse"));
    assert!(rows
        .iter()
        .any(|row| row["type"] == "hook/result" && row["data"]["point"] == "PreToolUse"));
    stop(child).await;
}
