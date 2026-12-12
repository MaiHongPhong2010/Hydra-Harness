//! Exercise Agent-owned tool selection and settings through the native HTTP chat runtime.

use super::*;

const PRESENTATION: &str = "- id: presentation\n  name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n";

fn preset(profile: &Path, id: &str, parallel: Option<bool>) {
    let directory = profile.join(".agent-presets").join(id);
    fs::create_dir_all(&directory).unwrap();
    let mut composition = PRESENTATION.to_owned();
    if let Some(parallel) = parallel {
        composition.push_str(&format!("- id: todo\n  name: 'hydra-native:todo'\n  config:\n    namespaces:\n      tool-todo: {{allowParallelInProgress: {parallel}}}\n    tools: [todo_write]\n"));
    }
    private_document(&directory.join("agent.cordis.yml"), &composition);
}

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn send_prompt(origin: &str, id: &str, text: &str) {
    let response = call(origin, "session.prompt", prompt(id, text)).await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn history(origin: &str, id: &str) -> Value {
    let response = call(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    response
}

async fn completed(origin: &str, id: &str, turns: usize) -> Value {
    timeout(WAIT, async {
        loop {
            let response = history(origin, id).await;
            let rows = history_events(&response);
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == turns {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return response;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn wire_schemas(model: &ModelCall) -> Vec<Value> {
    match model.payload.get("tools") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(tools)) => tools
            .iter()
            .map(|tool| {
                assert_eq!(tool["type"], "function");
                assert!(tool["function"].is_object());
                tool["function"].clone()
            })
            .collect(),
        Some(other) => panic!("invalid model tools: {other}"),
    }
}

fn todo_schema(model: &ModelCall) -> Value {
    let schemas = wire_schemas(model);
    assert_eq!(schemas.len(), 1, "unexpected native tools: {schemas:?}");
    assert_eq!(schemas[0]["name"], "todo_write");
    schemas[0].clone()
}

fn result(model: &ModelCall, id: &str) -> String {
    model.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn logged_schemas(rows: &[Value], expected: &[Value]) {
    let headers: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "request/header")
        .collect();
    assert!(!headers.is_empty());
    for header in headers {
        assert_eq!(header["data"]["header"]["tools"], json!(expected));
    }
}

fn tool_error(rows: &[Value], id: &str) -> bool {
    rows.iter()
        .find(|row| {
            row["type"] == "tool/result" && row["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .unwrap()["data"]["message"]["content"][0]["isError"]
        .as_bool()
        .unwrap()
}

fn baseline() -> Value {
    json!([{"content":"Preserve this task","status":"in_progress"}])
}

fn parallel() -> Value {
    json!([
        {"content":"First concurrent task","status":"in_progress"},
        {"content":"Second concurrent task","status":"in_progress"}
    ])
}

fn snapshot(observed: Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/native-scoped-composition.json");
    let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        observed,
        expected,
        "ACTUAL native-scoped-composition.json\n{}\nEND ACTUAL native-scoped-composition.json",
        serde_json::to_string_pretty(&observed).unwrap()
    );
}

#[tokio::test]
async fn scoped_todo_compositions_isolate_policy_tool_dispatch_and_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Scoped Agent composition</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tool-todo":{"allowParallelInProgress":false}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (initial, _) = start_host(profile.path(), web.path(), &endpoint).await;
    stop(initial).await;
    preset(profile.path(), "serial", Some(false));
    preset(profile.path(), "parallel", Some(true));
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut saved = Vec::new();
    let mut observed = Vec::new();
    for (id, enabled) in [("serial", false), ("parallel", true)] {
        let created = call(
            &origin,
            "session.create",
            json!({"sessionId":id,"cwd":web.path(),"agentPreset":id}),
        )
        .await;
        assert_eq!(created["ok"], true, "{created}");
        send_prompt(&origin, id, "Apply this Agent's own checklist policy.").await;
        let first = next(&mut calls).await;
        let schema = todo_schema(&first);
        let description = schema["description"].as_str().unwrap();
        assert_eq!(
            description.contains("several only for concurrent work"),
            enabled
        );
        assert_eq!(
            description.contains("keep exactly one todo `in_progress`"),
            !enabled
        );
        mcp::tool_call(
            &first,
            "baseline",
            "todo_write",
            json!({"todos":baseline()}),
        )
        .await;
        let second = next(&mut calls).await;
        assert_eq!(todo_schema(&second), schema);
        let baseline_result = result(&second, "baseline");
        assert_eq!(
            baseline_result,
            "Updated todo list: 0 pending, 1 in progress, 0 completed."
        );
        mcp::tool_call(
            &second,
            "parallel",
            "todo_write",
            json!({"todos":parallel()}),
        )
        .await;
        let third = next(&mut calls).await;
        assert_eq!(todo_schema(&third), schema);
        let parallel_result = result(&third, "parallel");
        assert_eq!(
            parallel_result,
            if enabled {
                "Updated todo list: 0 pending, 2 in progress, 0 completed."
            } else {
                "At most one task can be in_progress"
            }
        );
        let unselected_path = web.path().join(format!("must-not-write-{id}.txt"));
        mcp::tool_call(&third, "unselected-write", "write", json!({"file_path":unselected_path,"content":"UNSELECTED_WRITE_SENTINEL","todos":[{"content":"Must not dispatch Todo","status":"completed"}]})).await;
        let fourth = next(&mut calls).await;
        assert_eq!(todo_schema(&fourth), schema);
        let refused = result(&fourth, "unselected-write");
        assert!(!refused.is_empty());
        assert!(!unselected_path.exists());
        fourth
            .answer("The Agent's selected checklist policy was applied.")
            .await;
        let response = completed(&origin, id, 1).await;
        let expected = if enabled { parallel() } else { baseline() };
        assert_eq!(
            response["value"]["projections"]["values"]["todos"],
            expected
        );
        let rows = history_events(&response);
        logged_schemas(&rows, std::slice::from_ref(&schema));
        assert_eq!(tool_error(&rows, "parallel"), !enabled);
        assert!(tool_error(&rows, "unselected-write"));
        let writes = rows
            .iter()
            .filter(|row| row["type"] == "todo/write")
            .count();
        assert_eq!(writes, if enabled { 2 } else { 1 });
        assert!(!rows.iter().any(|row| row["type"] == "approval/asked"));
        observed.push(json!({"agentPreset":id,"offeredTools":[schema.clone()],"baselineResult":baseline_result,"parallelResult":parallel_result,"unselectedWriteError":refused,"unselectedWriteIsError":true,"fileCreated":false,"todos":expected,"todoWrites":writes}));
        saved.push((id, enabled, rows, schema));
    }
    assert!(calls.try_recv().is_err());
    stop(child).await;
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tool-todo":{"allowParallelInProgress":true}}).to_string(),
    );
    let (child, reopened) = start_host(profile.path(), web.path(), &endpoint).await;
    for (index, (id, enabled, rows, schema)) in saved.into_iter().enumerate() {
        let recovered = history(&reopened, id).await;
        assert_eq!(history_events(&recovered), rows);
        assert_eq!(
            recovered["value"]["projections"]["values"]["todos"],
            if enabled { parallel() } else { baseline() }
        );
        send_prompt(
            &reopened,
            id,
            "Keep the selected policy after restarting the Host.",
        )
        .await;
        let first = next(&mut calls).await;
        assert_eq!(todo_schema(&first), schema);
        mcp::tool_call(
            &first,
            "baseline-after-restart",
            "todo_write",
            json!({"todos":baseline()}),
        )
        .await;
        let replacement = next(&mut calls).await;
        assert_eq!(todo_schema(&replacement), schema);
        assert_eq!(
            result(&replacement, "baseline-after-restart"),
            "Updated todo list: 0 pending, 1 in progress, 0 completed."
        );
        mcp::tool_call(
            &replacement,
            "parallel-after-restart",
            "todo_write",
            json!({"todos":parallel()}),
        )
        .await;
        let second = next(&mut calls).await;
        assert_eq!(todo_schema(&second), schema);
        let continued = result(&second, "parallel-after-restart");
        assert_eq!(
            continued,
            if enabled {
                "Updated todo list: 0 pending, 2 in progress, 0 completed."
            } else {
                "At most one task can be in_progress"
            }
        );
        second
            .answer("The selected Agent policy survived the restart.")
            .await;
        let response = completed(&reopened, id, 2).await;
        assert_eq!(
            response["value"]["projections"]["values"]["todos"],
            if enabled { parallel() } else { baseline() }
        );
        let replayed = history_events(&response);
        logged_schemas(&replayed, std::slice::from_ref(&schema));
        assert!(!tool_error(&replayed, "baseline-after-restart"));
        assert_eq!(tool_error(&replayed, "parallel-after-restart"), !enabled);
        assert_eq!(
            replayed
                .iter()
                .filter(|row| row["type"] == "todo/write")
                .count(),
            if enabled { 4 } else { 2 }
        );
        observed[index]["restart"] = json!({"priorEventsReplayedExactly":true,"schemaRetained":true,"parallelResult":continued,"todos":response["value"]["projections"]["values"]["todos"]});
    }
    assert!(calls.try_recv().is_err());
    stop(child).await;
    snapshot(json!({"agents":observed}));
}

#[tokio::test]
async fn authored_preset_omits_disabled_plugins_and_keeps_enabled_tools_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Optional plugins</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (initial, _) = start_host(profile.path(), web.path(), &endpoint).await;
    stop(initial).await;
    let id = "optional-plugins";
    let directory = profile.path().join(".agent-presets").join(id);
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("agent.cordis.yml");
    let consumers = "- name: '@hydraharness/harness-tool-todo'\n  config: {allowParallelInProgress: false}\n\
- name: 'hydra-native:obsidian-knowledge'\n  config:\n    tools: [obsidian_knowledge_read, obsidian_knowledge_recall, obsidian_knowledge_save_approved]\n\
- name: 'hydra-native:session-version-tools'\n  config: {tools: [session_version_list]}\n";
    let source = format!("{PRESENTATION}{consumers}");
    private_document(&path, &source);
    private_document(
        &profile.path().join(".env"),
        "OBSIDIAN_API_KEY=fixture-only\n",
    );
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let created = call(
        &origin,
        "session.create",
        json!({"sessionId":id,"cwd":web.path(),"agentPreset":id}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let names = |model: &ModelCall| {
        wire_schemas(model)
            .iter()
            .map(|schema| schema["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    send_prompt(&origin, id, "List the tools for this Agent.").await;
    let first = next(&mut calls).await;
    let before = names(&first);
    assert_eq!(before.len(), 5);
    assert!(first.payload["messages"]
        .to_string()
        .contains("Use Obsidian tools"));
    first.answer("The selected tools are available.").await;
    completed(&origin, id, 1).await;

    for entry in ["hydra-native:todo", "hydra-native:obsidian-knowledge"] {
        let saved = call(
            &origin,
            "pluginInventory/setEnabled",
            json!({"args":{"request":{"entryId":entry,"enabled":false}}}),
        )
        .await;
        assert_eq!(saved["value"]["restartRequired"], true, "{saved}");
    }
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let prior = history(&origin, id).await;
    assert_eq!(
        history_events(&prior)
            .iter()
            .filter(|row| row["type"] == "turn/end")
            .count(),
        1
    );
    send_prompt(&origin, id, "Continue with the enabled tools.").await;
    let next_request = next(&mut calls).await;
    let after = names(&next_request);
    assert_eq!(after, ["session_version_list"]);
    assert!(!next_request.payload["messages"]
        .to_string()
        .contains("Use Obsidian tools"));
    mcp::tool_call(
        &next_request,
        "disabled-todo",
        "todo_write",
        json!({"todos":[]}),
    )
    .await;
    let followup = next(&mut calls).await;
    let refusal = result(&followup, "disabled-todo");
    assert_eq!(refusal, "Unknown tool");
    assert_eq!(names(&followup), after);
    followup.answer("The conversation can continue.").await;
    completed(&origin, id, 2).await;
    assert_eq!(fs::read_to_string(path).unwrap(), source);
    stop(child).await;

    let observed = json!({"beforeRestart":before,"afterRestart":after,"disabledCall":refusal});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-disabled-preset.json")).unwrap();
    assert_eq!(
        observed, expected,
        "Observed disabled-preset transcript: {observed:#}"
    );
}

#[tokio::test]
async fn presentation_only_composition_has_no_tools_and_replays_chat() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Presentation-only Agent</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (initial, _) = start_host(profile.path(), web.path(), &endpoint).await;
    stop(initial).await;
    preset(profile.path(), "conversation", None);
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "presentation-only";
    let created = call(
        &origin,
        "session.create",
        json!({"sessionId":id,"cwd":web.path(),"agentPreset":"conversation"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let listed = call(&origin, "commands/list", json!({"args":{"agentId":id}})).await;
    assert!(listed["value"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["name"] != "goal"));
    send_prompt(&origin, id, "Keep this conversation without loading tools.").await;
    let first = next(&mut calls).await;
    assert!(wire_schemas(&first).is_empty());
    first
        .answer("A conversation with no selected tools was saved.")
        .await;
    let response = completed(&origin, id, 1).await;
    let rows = history_events(&response);
    logged_schemas(&rows, &[]);
    assert!(!rows.iter().any(|row| matches!(
        row["type"].as_str(),
        Some("tool/call" | "tool/result" | "todo/write")
    )));
    assert!(rows.iter().any(|row| row["type"] == "assistant/message"
        && row["data"]
            .to_string()
            .contains("A conversation with no selected tools was saved.")));
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (child, reopened) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history_events(&history(&reopened, id).await), rows);
    let listed = call(&reopened, "commands/list", json!({"args":{"agentId":id}})).await;
    assert!(listed["value"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["name"] != "goal"));
    let submitted = call(
        &reopened,
        "commands/execute",
        json!({"args":{"agentId":id,"line":"/goal Unexpected goal"}}),
    )
    .await;
    assert_eq!(submitted, json!({"ok":true}));
    send_prompt(
        &reopened,
        id,
        "Continue the saved conversation without tools.",
    )
    .await;
    let second = next(&mut calls).await;
    assert!(wire_schemas(&second).is_empty());
    assert!(second.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "assistant"
            && message["content"]
                .to_string()
                .contains("A conversation with no selected tools was saved.")));
    second
        .answer("The tool-free conversation survives restarting the Host.")
        .await;
    let replayed = completed(&reopened, id, 2).await;
    let replayed = history_events(&replayed);
    logged_schemas(&replayed, &[]);
    assert!(!replayed.iter().any(|row| matches!(
        row["type"].as_str(),
        Some("tool/call" | "tool/result" | "todo/write")
    )));
    assert!(replayed.iter().any(|row| row["type"] == "assistant/message"
        && row["data"]
            .to_string()
            .contains("The tool-free conversation survives restarting the Host.")));
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
