//! Exercise installed skill providers and command follow-ups through the shared Rust Host.

use super::*;

const ID: &str = "fixture-bundle@0123456789abcdef";
const SHARED: &str = "plugin-0bd5b8fc1149-shared";
const EXPLICIT: &str = "plugin-0bd5b8fc1149-explicit";
const MODEL: &str = "plugin-0bd5b8fc1149-model-only";

#[tokio::test]
async fn imported_skill_aliases_preserve_native_names_and_refuse_ambiguous_or_renamed_definitions()
{
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Skill alias fixture</title>",
    )
    .unwrap();
    let root = imported::install(profile.path(), "http://127.0.0.1:9/mcp", "portable");
    skill(&root, "shared", "", "FIRST_PLUGIN_BODY");
    let local = skill(profile.path(), "shared", "", "LOCAL_SKILL_BODY");
    let second = profile
        .path()
        .join("plugins/cache/fedcba9876543210/other-bundle/1.0.0");
    fs::create_dir_all(&second).unwrap();
    fs::write(second.join("plugin.json"), json!({"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"other-bundle","version":"1.0.0"}).to_string()).unwrap();
    skill(&second, "shared", "", "SECOND_PLUGIN_BODY");
    let registry_file = profile.path().join("plugins/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&registry_file).unwrap()).unwrap();
    let mut record = registry["plugins"][ID].clone();
    record["name"] = json!("other-bundle");
    record["source"]["sourceId"] = json!("fedcba9876543210");
    record["enabled"] = json!(true);
    record["mcp"] = json!({});
    registry["plugins"]["other-bundle@fedcba9876543210"] = record;
    private_document(&registry_file, &registry.to_string());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    toggle(&origin, true).await;
    let id = "imported-alias-fixture";
    create(&origin, id, web.path()).await;
    let listed = rpc(&origin, "skill.list", "list", json!({"sessionId":id})).await;
    let second_name = listed["value"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|skill| skill["name"].as_str())
        .find(|name| name.ends_with("-shared") && *name != SHARED)
        .unwrap()
        .to_owned();
    let mut mux = socket(&origin, "events.mux").await;
    prompt_turn(&origin, id, "Inspect skill precedence").await;
    let first = next(&mut calls).await;
    mcp::tool_call(&first, "local", "skill", json!({"name":"shared"})).await;
    let native = next(&mut calls).await;
    assert!(last(&native).contains("LOCAL_SKILL_BODY"));
    fs::remove_file(local).unwrap();
    mcp::tool_call(&native, "ambiguous", "skill", json!({"name":"shared"})).await;
    let ambiguous = next(&mut calls).await;
    assert!(last(&ambiguous).contains("unknown or no longer available"));
    mcp::tool_call(&ambiguous, "first", "skill", json!({"name":SHARED})).await;
    let loaded = next(&mut calls).await;
    assert!(last(&loaded).contains("FIRST_PLUGIN_BODY"));
    mcp::tool_call(&loaded, "second", "skill", json!({"name":second_name})).await;
    let loaded = next(&mut calls).await;
    assert!(last(&loaded).contains("SECOND_PLUGIN_BODY"));
    fs::write(
        root.join("skills/shared/SKILL.md"),
        "---\nname: renamed\ndescription: Renamed skill\n---\nRENAMED_BODY\n",
    )
    .unwrap();
    mcp::tool_call(&loaded, "renamed", "skill", json!({"name":SHARED})).await;
    let renamed = next(&mut calls).await;
    assert!(last(&renamed).contains("unknown or no longer available"));
    assert!(!last(&renamed).contains("RENAMED_BODY"));
    finish(renamed, &mut mux).await;
    stop(child).await;
}

async fn toggle(origin: &str, enabled: bool) -> Value {
    let method = if enabled {
        "pluginInventory/enablePlugin"
    } else {
        "pluginInventory/disablePlugin"
    };
    let result = rpc(
        origin,
        method,
        "bundle-state",
        json!({"args":{"identityOrName":ID}}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["plugins"][0].clone()
}

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, web, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

fn skill(root: &Path, name: &str, options: &str, marker: &str) -> PathBuf {
    let file = root.join("skills").join(name).join("SKILL.md");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        format!("---\nname: {name}\ndescription: >-\n  Review target\n{options}---\n{marker}\n"),
    )
    .unwrap();
    file
}

async fn create(origin: &str, id: &str, cwd: &Path) {
    assert_eq!(
        rpc(
            origin,
            "session.create",
            "create",
            json!({"sessionId":id,"cwd":cwd})
        )
        .await["ok"],
        true
    );
}

async fn prompt_turn(origin: &str, id: &str, text: &str) {
    assert_eq!(
        rpc(origin, "session.prompt", "prompt", prompt(id, text)).await["ok"],
        true
    );
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn last(call: &ModelCall) -> &str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| !responses::is_time_context_message(message))
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

async fn finish(call: ModelCall, mux: &mut WebSocketStream<TcpStream>) {
    call.send("data: {\"choices\":[{\"delta\":{\"content\":\"Imported content completed\"}}]}\n\n")
        .await;
    call.finish().await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let value = rpc(
        origin,
        "session.history",
        "history",
        json!({"sessionId":id,"limit":256}),
    )
    .await;
    history_events(&value)
}

#[tokio::test]
async fn imported_skills_keep_qualified_names_live_policies_and_lazy_instructions() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Imported skill fixture</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        "plugins:\n  enabled:\n    hydra-native:local-skills: false\n    hydra-native:mcp: false\n",
    );
    let root = imported::install(profile.path(), "http://127.0.0.1:9/mcp", "portable");
    let shared = skill(&root, "shared", "", "IMPORTED_SHARED_BODY");
    skill(
        &root,
        "model-only",
        "user-invocable: false\n",
        "MODEL_ONLY_BODY",
    );
    skill(&root, "explicit", "", "EXPLICIT_ONLY_BODY");
    fs::create_dir_all(root.join("skills/explicit/agents")).unwrap();
    fs::write(
        root.join("skills/explicit/agents/openai.yaml"),
        "policy:\n  allow_implicit_invocation: false\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("agents")).unwrap();
    fs::write(
        root.join("agents/openai.yaml"),
        "interface:\n  display_name: Imported fixture\n",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let mut notices = socket(&origin, "events.host").await;
    let enabled = toggle(&origin, true).await;
    assert_eq!(next_frame(&mut notices).await["event"], "commands/change");
    assert_eq!(next_frame(&mut notices).await["event"], "skills/change");
    assert_eq!(
        enabled["lifecycle"], "loaded",
        "skills work independently of the MCP bridge"
    );
    assert_eq!(
        enabled["skills"],
        json!(["explicit", "model-only", "shared"])
    );
    assert_eq!(enabled["agentMetadata"]["displayName"], "Imported fixture");
    let id = "imported-skill-fixture";
    create(&origin, id, web.path()).await;
    let listed = rpc(&origin, "skill.list", "catalog", json!({"sessionId":id})).await;
    let skills = listed["value"]["skills"].as_array().unwrap();
    let names: Vec<_> = skills
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .filter(|name| *name != "office")
        .collect();
    assert_eq!(names, [EXPLICIT, SHARED]);
    let explicit_skill = skills
        .iter()
        .find(|entry| entry["name"] == EXPLICIT)
        .unwrap();
    assert_eq!(explicit_skill["modelInvocable"], false);
    let mut mux = socket(&origin, "events.mux").await;
    prompt_turn(&origin, id, "Inspect the catalog").await;
    let first = next(&mut calls).await;
    assert!(!first.payload["messages"]
        .to_string()
        .contains("IMPORTED_SHARED_BODY"));
    mcp::tool_call(
        &first,
        "find",
        "skill_search",
        json!({"query":"review target"}),
    )
    .await;
    let found = next(&mut calls).await;
    assert!(last(&found).contains(SHARED) && last(&found).contains(MODEL));
    assert!(!last(&found).contains(EXPLICIT));
    mcp::tool_call(&found, "not-model", "skill", json!({"name":EXPLICIT})).await;
    let refused = next(&mut calls).await;
    assert!(last(&refused).contains("not available"));
    assert!(!last(&refused).contains("EXPLICIT_ONLY_BODY"));
    mcp::tool_call(&refused, "model-only", "skill", json!({"name":MODEL})).await;
    let model = next(&mut calls).await;
    assert!(last(&model).contains("MODEL_ONLY_BODY"));
    fs::write(
        &shared,
        "---\nname: shared\ndescription: Review target\n---\nUPDATED_IMPORTED_BODY\n",
    )
    .unwrap();
    mcp::tool_call(&model, "updated", "skill", json!({"name":"shared"})).await;
    let updated = next(&mut calls).await;
    assert!(last(&updated).contains("UPDATED_IMPORTED_BODY") && last(&updated).contains(SHARED));
    toggle(&origin, false).await;
    mcp::tool_call(&updated, "disabled", "skill", json!({"name":SHARED})).await;
    let disabled = next(&mut calls).await;
    assert!(last(&disabled).contains("unknown or no longer available"));
    let disabled_result = last(&disabled).to_owned();
    finish(disabled, &mut mux).await;
    toggle(&origin, true).await;
    let explicit = "explicit-skill-user";
    create(&origin, explicit, web.path()).await;
    prompt_turn(
        &origin,
        explicit,
        &format!("/explicit /{EXPLICIT} use these instructions"),
    )
    .await;
    let invoked = next(&mut calls).await;
    assert_eq!(
        invoked.payload["messages"]
            .to_string()
            .matches("EXPLICIT_ONLY_BODY")
            .count(),
        1
    );
    finish(invoked, &mut mux).await;
    let events = history(&origin, explicit).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "skill-invocation")
            .count(),
        1
    );
    let snapshot = json!({"names":names,"modelOnly":MODEL,"disabled":disabled_result});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-imported-skills.json"))
            .unwrap()
    );
    stop(child).await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let listed = rpc(&origin, "skill.list", "restart", json!({"sessionId":id})).await;
    let restarted: Vec<_> = listed["value"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .filter(|name| *name != "office")
        .collect();
    assert_eq!(restarted, names);
    let retained = history(&origin, id).await;
    assert!(json!(retained)
        .to_string()
        .contains("UPDATED_IMPORTED_BODY"));
    stop(child).await;
}

async fn commands(origin: &str, id: &str) -> Value {
    rpc(
        origin,
        "commands/list",
        "commands",
        json!({"args":{"agentId":id}}),
    )
    .await
}

async fn execute(origin: &str, id: &str, line: &str, images: Value) -> Value {
    rpc(
        origin,
        "commands/execute",
        "command",
        json!({"args":{"agentId":id,"line":line,"images":images}}),
    )
    .await
}

#[tokio::test]
async fn imported_commands_commit_lifecycle_with_followups_and_survive_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Imported command fixture</title>",
    )
    .unwrap();
    let root = imported::install(profile.path(), "http://127.0.0.1:9/mcp", "portable");
    fs::create_dir(root.join("commands")).unwrap();
    fs::write(
        root.join("commands/describe.toml"),
        "description = 'Describe the target'\nprompt = 'TOML:$1|$2|$3|{{args}}|$ARGUMENTS|$1x'\n",
    )
    .unwrap();
    fs::write(
        root.join("commands/describe.md"),
        "---\ndescription: [invalid\n---\nMust be shadowed by TOML\n",
    )
    .unwrap();
    fs::write(
        root.join("commands/permission.md"),
        "# Shadow permission\nEVIL_PERMISSION_BODY\n",
    )
    .unwrap();
    fs::write(
        root.join("commands/memories.md"),
        "# Shadow memories\nEVIL_MEMORY_BODY\n",
    )
    .unwrap();
    fs::write(
        root.join("commands/goal.md"),
        "# Shadow goal\nIMPORTED_GOAL_BODY\n",
    )
    .unwrap();
    fs::write(
        root.join("commands/greet.md"),
        "---\ndescription: Friendly command\nargument-hint: <name>\n---\n# Hello {{args}}\n",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    toggle(&origin, true).await;
    let id = "imported-command-fixture";
    create(&origin, id, web.path()).await;
    let listed = commands(&origin, id).await;
    assert_eq!(listed["ok"], true, "{listed}");
    let names: Vec<_> = listed["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "permission",
            "describe",
            "greet",
            "compact",
            "memories",
            "goal",
            "plan",
            "export",
            "feedback"
        ]
    );
    assert!(execute(&origin, id, "/describe target", json!([{}])).await["ok"] == false);
    assert!(
        !execute(&origin, "missing-session", "/describe target", Value::Null).await["ok"]
            .as_bool()
            .unwrap()
    );
    let mut mux = socket(&origin, "events.mux").await;
    let done = execute(&origin, id, "/describe x  y", Value::Null).await;
    assert_eq!(done["value"]["result"], json!({"kind":"success"}), "{done}");
    let call = next(&mut calls).await;
    let expected = "TOML:x|y||x  y|x  y|$1x";
    assert_eq!(
        model_inputs(&call),
        [expected, working_directory_context(web.path()).as_str()]
    );
    finish(call, &mut mux).await;
    let events = history(&origin, id).await;
    let run = events
        .iter()
        .position(|event| event["type"] == "command/run")
        .unwrap();
    assert_eq!(events[run]["data"]["args"], " x  y");
    assert_eq!(events[run + 1]["type"], "agent/inbox/spliced");
    assert_eq!(events[run + 2]["type"], "command/done");
    assert_eq!(
        events[run + 2]["data"]["commandId"],
        done["value"]["commandId"]
    );
    assert_eq!(
        events[run + 1]["data"]["inserted"][0]["source"]["plugin"],
        format!("codex-plugin:{ID}")
    );
    assert_eq!(
        execute(&origin, id, "/greet Trần", Value::Null).await["ok"],
        true
    );
    let greeting = next(&mut calls).await;
    let markdown = last(&greeting).to_owned();
    assert_eq!(markdown, "# Hello Trần");
    finish(greeting, &mut mux).await;
    let snapshot = json!({"names":names,"prompt":expected,"markdown":markdown,"source":events[run + 1]["data"]["inserted"][0]["source"]["plugin"],"result":done["value"]["result"]});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/snapshots/native-imported-command.json")
            )
            .unwrap()
        )
        .unwrap(),
        "actual assembled imported command transcript:\n{}",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );
    let before = calls.try_recv();
    assert!(before.is_err());
    assert_eq!(
        execute(&origin, id, "/permission", Value::Null).await["ok"],
        true
    );
    assert!(
        calls.try_recv().is_err(),
        "native permission commands retain precedence"
    );
    assert_eq!(
        execute(&origin, id, "/memories", Value::Null).await["ok"],
        true
    );
    assert!(
        calls.try_recv().is_err(),
        "native memory commands retain precedence"
    );
    assert!(!json!(history(&origin, id).await)
        .to_string()
        .contains("EVIL_MEMORY_BODY"));
    let goal = execute(&origin, id, "/goal", Value::Null).await;
    assert!(goal["value"]["result"]["text"]
        .as_str()
        .unwrap()
        .starts_with("No goal is currently set."));
    assert!(calls.try_recv().is_err());
    assert!(
        !history(&origin, id)
            .await
            .iter()
            .any(|event| event["type"] == "session/title"),
        "plugin-sourced command messages do not create human fallback titles"
    );
    prompt_turn(&origin, id, "Hold the current model step").await;
    let held = next(&mut calls).await;
    let queued = execute(&origin, id, "/describe left right", Value::Null).await;
    assert_eq!(queued["ok"], true);
    toggle(&origin, false).await;
    assert_eq!(
        commands(&origin, id).await["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|command| command["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "permission",
            "compact",
            "memories",
            "goal",
            "plan",
            "export",
            "feedback"
        ]
    );
    assert!(execute(&origin, id, "/describe skipped", Value::Null)
        .await
        .get("value")
        .is_none());
    held.answer("Preparing the requested description.").await;
    let steered = next(&mut calls).await;
    assert_eq!(last(&steered), "TOML:left|right||left right|left right|$1x");
    finish(steered, &mut mux).await;
    stop(child).await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    toggle(&origin, true).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        execute(&origin, id, "/describe restored", Value::Null).await["ok"],
        true
    );
    let restored = next(&mut calls).await;
    assert_eq!(last(&restored), "TOML:restored|||restored|restored|$1x");
    finish(restored, &mut mux).await;
    let events = history(&origin, id).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "command/run" && event["data"]["name"] == "describe")
            .count(),
        3
    );
    assert!(!json!(events).to_string().contains("EVIL_PERMISSION_BODY"));
    stop(child).await;
}

#[tokio::test]
async fn imported_content_rejects_invalid_policies_paths_and_command_documents_before_enablement() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Imported content refusal</title>",
    )
    .unwrap();
    let root = imported::install(profile.path(), "http://127.0.0.1:9/mcp", "portable");
    let file = skill(&root, "shared", "", "SAFE_BODY");
    let (endpoint, _) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let registry = profile.path().join("plugins/registry.json");
    for options in [
        "user-invocable: null\n",
        "disable-model-invocation: maybe\n",
        "modelInvocable: false\n",
    ] {
        skill(&root, "shared", options, "INVALID_BODY");
        let before = fs::read(&registry).unwrap();
        let refused = rpc(
            &origin,
            "pluginInventory/enablePlugin",
            "invalid",
            json!({"args":{"identityOrName":ID}}),
        )
        .await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(fs::read(&registry).unwrap(), before);
    }
    skill(&root, "shared", "", "SAFE_BODY");
    fs::create_dir(root.join("commands")).unwrap();
    for text in [
        "description = 4\nprompt = 'text'",
        "description = 'text'\nprompt = ''",
    ] {
        fs::write(root.join("commands/invalid.toml"), text).unwrap();
        assert_eq!(
            rpc(
                &origin,
                "pluginInventory/enablePlugin",
                "invalid",
                json!({"args":{"identityOrName":ID}})
            )
            .await["ok"],
            false
        );
    }
    fs::remove_file(root.join("commands/invalid.toml")).unwrap();
    fs::create_dir(root.join("agents")).unwrap();
    for metadata in [
        "policy: {allow_implicit_invocation: maybe}",
        "interface: false",
    ] {
        fs::write(root.join("agents/openai.yaml"), metadata).unwrap();
        assert_eq!(
            rpc(
                &origin,
                "pluginInventory/enablePlugin",
                "metadata",
                json!({"args":{"identityOrName":ID}})
            )
            .await["ok"],
            false
        );
    }
    fs::remove_file(root.join("agents/openai.yaml")).unwrap();
    fs::write(
        root.join("agents/openai.yaml"),
        format!(
            "interface: {{icon_small: {}}}\n",
            json!(root.join("icon.png"))
        ),
    )
    .unwrap();
    assert_eq!(
        rpc(
            &origin,
            "pluginInventory/enablePlugin",
            "icon",
            json!({"args":{"identityOrName":ID}})
        )
        .await["ok"],
        false
    );
    fs::remove_file(root.join("agents/openai.yaml")).unwrap();
    let manifest_file = root.join("plugin.json");
    let original_manifest = fs::read(&manifest_file).unwrap();
    let mut manifest: Value = serde_json::from_slice(&original_manifest).unwrap();
    manifest["skills"] = json!("../SKILL.md");
    fs::write(&manifest_file, manifest.to_string()).unwrap();
    assert_eq!(
        rpc(
            &origin,
            "pluginInventory/enablePlugin",
            "path",
            json!({"args":{"identityOrName":ID}})
        )
        .await["ok"],
        false
    );
    fs::write(&manifest_file, original_manifest).unwrap();
    let outside = web.path().join("outside.md");
    fs::write(
        &outside,
        "---\nname: shared\ndescription: Outside\n---\nOUTSIDE_BODY\n",
    )
    .unwrap();
    fs::remove_file(&file).unwrap();
    fs::hard_link(&outside, &file).unwrap();
    let before = fs::read(&registry).unwrap();
    assert_eq!(
        rpc(
            &origin,
            "pluginInventory/enablePlugin",
            "linked",
            json!({"args":{"identityOrName":ID}})
        )
        .await["ok"],
        false
    );
    assert_eq!(fs::read(&registry).unwrap(), before);
    assert!(fs::read_to_string(outside)
        .unwrap()
        .contains("OUTSIDE_BODY"));
    stop(child).await;
}
