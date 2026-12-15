//! Exercise Agent preset selection, profile defaults, and request replay through the native Host.

use super::*;

pub(super) fn full_builtin_document(content: &Value, mode: &str) -> String {
    let content = content.as_str().expect("builtin composition document");
    let document: Value = serde_json::from_str(content).unwrap();
    let entries = document.as_array().expect("direct composition entries");
    assert_eq!(
        entries[0]["name"],
        "@hydraharness/harness-agent-tool-presentation"
    );
    assert_eq!(entries[0]["config"]["mode"], mode);
    for (module, required_tool) in [
        ("hydra-native:runtime", Some("capability_search")),
        ("hydra-native:workspace-files", None),
        ("hydra-native:todo", Some("todo_write")),
    ] {
        let entry = entries
            .iter()
            .find(|entry| entry["name"] == module)
            .expect(module);
        let tools = entry["config"]["tools"].as_array().unwrap();
        assert!(!tools.is_empty());
        if let Some(name) = required_tool {
            assert!(tools.contains(&json!(name)));
        }
    }
    content.into()
}

async fn roster(origin: &str, target: Value) -> Vec<Value> {
    rpc(origin, "agentPreset.list", "presets", target).await["value"]["presets"]
        .as_array()
        .expect("agent preset roster")
        .clone()
}

async fn default_preset(origin: &str, target: Value) -> Value {
    roster(origin, target)
        .await
        .into_iter()
        .find(|preset| preset["isDefault"] == true)
        .expect("default preset")["id"]
        .clone()
}

async fn select(origin: &str, id: &str, preset: &str) -> Value {
    rpc(
        origin,
        "agentPreset.select",
        "select",
        json!({"sessionId":id,"agentPreset":preset}),
    )
    .await
}

async fn next_call(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn tools(call: &ModelCall) -> Value {
    json!(call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| &tool["function"]["name"])
        .collect::<Vec<_>>())
}

async fn end(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

async fn prompt_once(origin: &str, id: &str) {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            "test-turn",
            prompt(id, "Test Agent preset")
        )
        .await["ok"],
        true
    );
}

#[tokio::test]
async fn agent_preset_selection_is_durable_before_the_first_turn_and_locks_after_it() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Agent preset fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let offered = roster(&origin, json!({})).await;
    assert_eq!(
        offered
            .iter()
            .map(|preset| preset["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["standard", "chat", "code", "minimal", "cordis"]
    );
    assert_eq!(offered[0]["isDefault"], true);
    let document = rpc(
        &origin,
        "agentPreset.read",
        "read",
        json!({"agentPreset":"code"}),
    )
    .await;
    full_builtin_document(&document["value"]["content"], "code");
    let mut host = socket(&origin, "events.host").await;
    let id = "preset-fixture";
    let create = rpc(
        &origin,
        "session.create",
        "create",
        json!({"sessionId":id,"cwd":web.path()}),
    )
    .await;
    assert_eq!(create["value"]["agentPreset"], "standard");
    assert_eq!(next_frame(&mut host).await["agentPreset"], "standard");
    assert_eq!(
        select(&origin, id, "unsupported-preset").await["error"]["code"],
        "agent-preset-not-found"
    );
    assert_eq!(
        select(&origin, id, "code").await["value"],
        json!({"agentPreset":"code"})
    );
    let notification = next_frame(&mut host).await;
    assert_eq!(
        notification["event"], "agent-preset/selected",
        "{notification}"
    );
    assert_eq!(notification["args"], json!([id, "code"]));
    assert_eq!(select(&origin, id, "code").await["ok"], true);
    let blank = rpc(&origin, "session.list", "list-blank", json!({})).await;
    let blank = &blank["value"]["items"][0];
    assert_eq!(blank["blank"], true);
    assert_eq!(blank["agentPreset"], "code");
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let reopened = rpc(&origin, "session.create", "reopen", json!({"sessionId":id})).await;
    assert_eq!(reopened["value"]["agentPreset"], "code");
    let conflict = rpc(
        &origin,
        "session.create",
        "conflict",
        json!({"sessionId":id,"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(conflict["error"]["code"], "agent-preset-conflict");
    prompt_once(&origin, id).await;
    let first = next_call(&mut calls).await;
    assert_eq!(tools(&first), json!(["ask_user_question", "run_code"]));
    assert_eq!(
        select(&origin, id, "standard").await["error"]["code"],
        "agent-preset-locked"
    );
    mcp::tool_call(&first, "preset-code", "run_code", json!({"code":"const status: string = 'PTC selected'; return status;","description":"Verify the selected Agent preset"})).await;
    let second = next_call(&mut calls).await;
    let result = second.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .clone();
    assert_eq!(result, "PTC selected");
    second.finish().await;
    end(&mut mux).await;
    assert_eq!(
        select(&origin, id, "standard").await["error"]["code"],
        "agent-preset-locked"
    );
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":id}),
    )
    .await;
    let events = history_events(&history);
    let selections = events
        .iter()
        .filter(|event| event["type"] == "agent-preset/selected")
        .map(|event| &event["data"])
        .collect::<Vec<_>>();
    let snapshot = json!({"selections":selections,"requestTools":tools(&first),"result":result});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-agent-preset.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn agent_preset_defaults_affect_new_sessions_and_require_workspace_trust() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let settings_dir = project.path().join(".hydra");
    fs::create_dir(&settings_dir).unwrap();
    fs::write(
        settings_dir.join("settings.yaml"),
        "agent-presets:\n  default: code\n",
    )
    .unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Agent preset defaults</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let workspace = rpc(
        &origin,
        "workspace.create",
        "create-workspace",
        json!({"path":project.path()}),
    )
    .await["value"]["workspace"]["workspaceId"]
        .clone();
    let target = json!({"workspaceId":workspace});
    assert_eq!(default_preset(&origin, target.clone()).await, "standard");
    let earlier = rpc(&origin, "session.create", "earlier", target.clone()).await;
    let earlier_id = earlier["value"]["sessionId"].as_str().unwrap();
    assert_eq!(earlier["value"]["agentPreset"], "standard");
    let trusted = rpc(
        &origin,
        "settings.setWorkspaceTrust",
        "trust",
        json!({"workspaceId":workspace,"trusted":true}),
    )
    .await;
    assert_eq!(trusted["value"]["trusted"], true);
    assert_eq!(default_preset(&origin, target.clone()).await, "code");
    assert_eq!(
        rpc(&origin, "session.create", "trusted-default", target.clone()).await["value"]
            ["agentPreset"],
        "code"
    );
    fs::write(
        settings_dir.join("settings.local.yaml"),
        "agent-presets:\n  default: standard\n",
    )
    .unwrap();
    assert_eq!(default_preset(&origin, target.clone()).await, "standard");
    let updated = rpc(
        &origin,
        "settings.update",
        "default-update",
        json!({"ns":"agent-presets","patch":{"default":"code"}}),
    )
    .await;
    assert_eq!(updated["value"]["value"]["default"], "code");
    assert_eq!(default_preset(&origin, json!({})).await, "code");
    assert_eq!(default_preset(&origin, target.clone()).await, "standard");
    let explicit = rpc(
        &origin,
        "session.create",
        "explicit",
        json!({"workspaceId":workspace,"agentPreset":"code"}),
    )
    .await;
    assert_eq!(explicit["value"]["agentPreset"], "code");
    let rejected = rpc(
        &origin,
        "settings.update",
        "unsupported",
        json!({"ns":"agent-presets","patch":{"default":"invalid-profile"}}),
    )
    .await;
    assert_eq!(rejected["error"]["code"], "settings-rejected");
    assert_eq!(default_preset(&origin, json!({})).await, "code");
    let mut mux = socket(&origin, "events.mux").await;
    prompt_once(&origin, earlier_id).await;
    let original = next_call(&mut calls).await;
    let native_tools = tools(&original);
    assert!(native_tools
        .as_array()
        .unwrap()
        .contains(&json!("todo_write")));
    assert!(!native_tools
        .as_array()
        .unwrap()
        .contains(&json!("run_code")));
    original.finish().await;
    end(&mut mux).await;
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(default_preset(&origin, json!({})).await, "code");
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "fresh",
            json!({"projectless":true})
        )
        .await["value"]["agentPreset"],
        "code"
    );
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "previous",
            json!({"sessionId":earlier_id})
        )
        .await["value"]["agentPreset"],
        "standard"
    );
    stop(child).await;
}
