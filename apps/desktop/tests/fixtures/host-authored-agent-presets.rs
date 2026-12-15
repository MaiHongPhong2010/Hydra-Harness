//! Exercise authored preset ownership, native composition generations and public authoring RPCs.

use super::*;

const NATIVE_COMPOSITION: &str = "- id: tool-presentation\n  name: '@hydraharness/harness-agent-tool-presentation'\n  config:\n    mode: native\n- id: todo\n  name: 'hydra-native:todo'\n  config:\n    tools: [todo_write]\n";

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await
}
async fn launch(profile: &Path, work: &Path) -> (Child, String, mpsc::Receiver<ModelCall>) {
    fs::write(
        work.join("index.html"),
        "<title>Authored Agent presets</title>",
    )
    .unwrap();
    let (endpoint, calls) = start_model().await;
    let mut command = host_command(profile, work, &endpoint);
    command
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WSL_DISTRO_NAME")
        .env_remove("WSL_INTEROP");
    let (child, origin) = start_command(command).await;
    (child, origin, calls)
}
async fn copy(origin: &str, target: Value, from: &str, id: &str, name: Option<&str>) -> Value {
    let mut payload = target;
    payload["from"] = json!(from);
    payload["agentPreset"] = json!(id);
    if let Some(name) = name {
        payload["name"] = json!(name);
    }
    call(origin, "agentPreset.copy", payload).await
}
async fn read(origin: &str, target: Value, id: &str) -> Value {
    let mut payload = target;
    payload["agentPreset"] = json!(id);
    call(origin, "agentPreset.read", payload).await
}
async fn remove(origin: &str, target: Value, id: &str) -> Value {
    let mut payload = target;
    payload["agentPreset"] = json!(id);
    call(origin, "agentPreset.remove", payload).await
}
async fn list(origin: &str, target: Value) -> Value {
    let response = call(origin, "agentPreset.list", target).await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"].clone()
}
async fn create(origin: &str, payload: Value) -> Value {
    let response = call(origin, "session.create", payload).await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["sessionId"].clone()
}
async fn prompt_turn(origin: &str, session: &Value, text: &str) {
    let result = call(
        origin,
        "session.prompt",
        prompt(session.as_str().unwrap(), text),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}
async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
fn tools(call: &ModelCall) -> Vec<String> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}
async fn history(origin: &str, session: &Value) -> Vec<Value> {
    let response = call(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}
async fn ended(origin: &str, session: &Value, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, session).await;
            let ends = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect::<Vec<_>>();
            if ends.len() == turns {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn authored_presets_copy_all_files_preserve_metadata_and_reject_overwrites_and_unowned_targets(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, _calls) = launch(profile.path(), work.path()).await;
    let roster = list(&origin, json!({})).await;
    assert_eq!(roster["authorable"], true);
    assert_eq!(list(&origin, json!({"layer":"local"})).await, roster);
    assert_eq!(
        read(&origin, json!({"layer":"local"}), "code").await,
        read(&origin, json!({}), "code").await,
    );
    let builtin = read(&origin, json!({}), "code").await;
    let code_composition =
        super::agent_presets::full_builtin_document(&builtin["value"]["content"], "code");
    assert_eq!(
        call(
            &origin,
            "agentPreset.list",
            json!({"workspaceId":42,"layer":"local"})
        )
        .await["error"]["code"],
        "bad-request",
    );
    assert_eq!(
        copy(&origin, json!({}), "code", "source", Some("Source display")).await["value"],
        json!({"agentPreset":"source"})
    );
    let source = profile.path().join(".agent-presets/source");
    assert_eq!(
        fs::read_to_string(source.join("agent.cordis.yml")).unwrap(),
        code_composition
    );
    fs::create_dir(source.join("skills")).unwrap();
    fs::write(
        source.join("skills/guide.md"),
        b"Keep the complete directory.\r\n",
    )
    .unwrap();
    private_document(
        &source.join("preset.yml"),
        "name: Source display\ndescription: Authored description\norder: -100\n",
    );
    assert_eq!(
        copy(&origin, json!({}), "source", "copied", None).await["ok"],
        true
    );
    let copied = profile.path().join(".agent-presets/copied");
    assert_eq!(
        fs::read(copied.join("skills/guide.md")).unwrap(),
        b"Keep the complete directory.\r\n"
    );
    let document = read(&origin, json!({}), "copied").await;
    assert_eq!(
        document["value"],
        json!({"agentPreset":"copied","trust":"user","content":code_composition,"description":"Authored description","canEditCopy":true})
    );
    let metadata = fs::read_to_string(copied.join("preset.yml")).unwrap();
    assert!(!metadata.contains("Source display") && !metadata.contains("order"));
    assert_eq!(builtin["value"]["canEditCopy"], true);
    let edited = call(&origin, "agentPreset.copy", json!({
        "from":"source", "agentPreset":"edited", "name":"Edited copy", "composition":NATIVE_COMPOSITION
    })).await;
    assert_eq!(edited["ok"], true, "{edited}");
    let edited_path = profile.path().join(".agent-presets/edited");
    assert_eq!(
        fs::read_to_string(edited_path.join("agent.cordis.yml")).unwrap(),
        NATIVE_COMPOSITION
    );
    assert_eq!(
        fs::read(edited_path.join("skills/guide.md")).unwrap(),
        b"Keep the complete directory.\r\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("agent.cordis.yml")).unwrap(),
        code_composition
    );
    assert_eq!(
        read(&origin, json!({}), "edited").await["value"]["name"],
        "Edited copy"
    );
    for composition in [json!(null), json!(42), json!("- name: arbitrary-plugin\n")] {
        let refused = call(
            &origin,
            "agentPreset.copy",
            json!({
                "from":"source", "agentPreset":"invalid-edited", "composition":composition
            }),
        )
        .await;
        assert!(
            refused["error"]["code"] == "bad-request"
                || refused["error"]["code"] == "agent-preset-invalid",
            "{refused}"
        );
        assert!(!profile
            .path()
            .join(".agent-presets/invalid-edited")
            .exists());
    }
    let (first, second) = tokio::join!(
        copy(&origin, json!({}), "code", "race", Some("First")),
        copy(&origin, json!({}), "code", "race", Some("Second"))
    );
    assert_eq!(
        [&first, &second]
            .iter()
            .filter(|result| result["ok"] == true)
            .count(),
        1
    );
    assert_eq!(
        [&first, &second]
            .iter()
            .filter(|result| result["error"]["code"] == "agent-preset-invalid")
            .count(),
        1
    );
    assert_eq!(
        copy(&origin, json!({}), "code", "standard", None).await["error"]["code"],
        "agent-preset-invalid"
    );
    for id in [
        "../escape",
        "/absolute",
        "with/slash",
        "with\\slash",
        "CAPS",
        "",
    ] {
        let refused = copy(&origin, json!({}), "code", id, None).await;
        assert!(
            refused["error"]["code"] == "agent-preset-invalid"
                || refused["error"]["code"] == "bad-request",
            "{refused}"
        );
    }
    for method in ["agentPreset.remove", "agentPreset.openDocument"] {
        assert_eq!(
            call(&origin, method, json!({"agentPreset":"standard"})).await["error"]["code"],
            "agent-preset-read-only"
        );
        assert_eq!(
            call(
                &origin,
                method,
                json!({"agentPreset":"copied","path":work.path()})
            )
            .await["error"]["code"],
            "bad-request"
        );
    }
    let no_origin=reqwest::Client::new().post(format!("{origin}/api/agentPreset.copy")).json(&json!({"type":"client-request","method":"agentPreset.copy","rpcId":"no-origin","payload":{"from":"code","agentPreset":"not-authorized"}})).send().await.unwrap();
    assert_eq!(no_origin.status(), reqwest::StatusCode::FORBIDDEN);
    assert!(!profile
        .path()
        .join(".agent-presets/not-authorized")
        .exists());
    assert_eq!(
        remove(&origin, json!({}), "copied").await["value"],
        json!({})
    );
    assert!(!copied.exists());
    assert!(source.is_dir());
    stop(child).await;
}

#[tokio::test]
async fn selected_authored_composition_is_pinned_across_edits_removal_and_later_turns() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, mut calls) = launch(profile.path(), work.path()).await;
    assert_eq!(
        copy(&origin, json!({}), "code", "chosen", Some("My code preset")).await["ok"],
        true
    );
    let session = create(&origin, json!({"cwd":work.path(),"agentPreset":"chosen"})).await;
    let path = profile
        .path()
        .join(".agent-presets/chosen/agent.cordis.yml");
    private_document(&path, NATIVE_COMPOSITION);
    assert_eq!(
        read(&origin, json!({}), "chosen").await["value"]["content"],
        NATIVE_COMPOSITION
    );
    prompt_turn(&origin, &session, "Use the selected composition.").await;
    let first = next(&mut calls).await;
    assert_eq!(tools(&first), ["ask_user_question", "run_code"]);
    mcp::tool_call(&first,"authored-code","run_code",json!({"code":"return 'Authored composition remains selected';","description":"Verify the pinned authored composition"})).await;
    let continued = next(&mut calls).await;
    assert_eq!(tools(&continued), ["ask_user_question", "run_code"]);
    let continued_tools = tools(&continued);
    let result = continued.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "authored-code")
        .unwrap()["content"]
        .clone();
    assert_eq!(result, "Authored composition remains selected");
    let fresh = create(&origin, json!({"cwd":work.path(),"agentPreset":"chosen"})).await;
    assert_eq!(remove(&origin, json!({}), "chosen").await["ok"], true);
    continued
        .answer("The selected code composition was retained.")
        .await;
    ended(&origin, &session, 1).await;
    prompt_turn(&origin, &fresh, "Use the newly read native composition.").await;
    let native = next(&mut calls).await;
    let native_tools = tools(&native);
    assert_eq!(native_tools, ["todo_write"]);
    native
        .answer("The newer session retained its native composition after deletion.")
        .await;
    ended(&origin, &fresh, 1).await;
    prompt_turn(
        &origin,
        &session,
        "Continue after the preset directory was removed.",
    )
    .await;
    let after_delete = next(&mut calls).await;
    assert_eq!(tools(&after_delete), ["ask_user_question", "run_code"]);
    let after_removal_tools = tools(&after_delete);
    after_delete
        .answer("The original selected composition remains usable.")
        .await;
    let events = ended(&origin, &session, 2).await;
    let unavailable = call(
        &origin,
        "session.create",
        json!({"cwd":work.path(),"agentPreset":"chosen"}),
    )
    .await;
    assert_eq!(unavailable["error"]["code"], "agent-preset-not-found");
    let observed = json!({"selectedPreset":"chosen","initialTools":tools(&first),"continuedTools":continued_tools,"result":result,"newGeneration":{"nativeTodoOffered":native_tools.contains(&"todo_write".to_owned()),"codeOffered":native_tools.contains(&"run_code".to_owned())},"afterRemovalTools":after_removal_tools,"newSessionError":unavailable["error"]["code"],"completedTurns":events.iter().filter(|event|event["type"]=="turn/end").count()});
    stop(child).await;
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/snapshots/native-authored-agent-presets.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(observed,expected,"ACTUAL native-authored-agent-presets.json\n{}\nEND ACTUAL native-authored-agent-presets.json",serde_json::to_string_pretty(&observed).unwrap());
}

#[tokio::test]
async fn workspace_authoring_requires_trust_and_cannot_manage_inherited_user_presets() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, _calls) = launch(profile.path(), work.path()).await;
    let builtin = read(&origin, json!({}), "code").await;
    let code_composition =
        super::agent_presets::full_builtin_document(&builtin["value"]["content"], "code");
    assert_eq!(
        copy(&origin, json!({}), "code", "inherited", None).await["ok"],
        true
    );
    let workspace = call(&origin, "workspace.create", json!({"path":work.path()})).await["value"]
        ["workspace"]["workspaceId"]
        .clone();
    let target = json!({"workspaceId":workspace});
    assert_eq!(list(&origin, target.clone()).await["authorable"], false);
    let mut settings_target = target.clone();
    settings_target["layer"] = json!("local");
    assert_eq!(
        list(&origin, settings_target.clone()).await,
        list(&origin, target.clone()).await
    );
    assert_eq!(
        read(&origin, settings_target, "inherited").await,
        read(&origin, target.clone(), "inherited").await,
    );
    assert_eq!(
        copy(&origin, target.clone(), "code", "project-code", None).await["error"]["code"],
        "agent-preset-read-only"
    );
    assert_eq!(
        call(
            &origin,
            "settings.setWorkspaceTrust",
            json!({"workspaceId":workspace,"trusted":true})
        )
        .await["value"]["trusted"],
        true
    );
    assert_eq!(list(&origin, target.clone()).await["authorable"], true);
    assert_eq!(
        copy(
            &origin,
            target.clone(),
            "inherited",
            "project-code",
            Some("Project code")
        )
        .await["ok"],
        true
    );
    let project = work.path().join(".hydra/agent-presets/project-code");
    assert_eq!(
        fs::read_to_string(project.join("agent.cordis.yml")).unwrap(),
        code_composition
    );
    assert_eq!(
        read(&origin, target.clone(), "project-code").await["value"]["trust"],
        "user"
    );
    assert_eq!(
        remove(&origin, target.clone(), "inherited").await["error"]["code"],
        "agent-preset-read-only"
    );
    let mut inherited = target.clone();
    inherited["agentPreset"] = json!("inherited");
    assert_eq!(
        call(&origin, "agentPreset.openDocument", inherited).await["error"]["code"],
        "agent-preset-read-only"
    );
    #[cfg(target_os = "linux")]
    {
        let mut document = target.clone();
        document["agentPreset"] = json!("project-code");
        let opened = call(&origin, "agentPreset.openDocument", document).await;
        assert_eq!(opened["value"], json!({"opened":false,"path":project}));
    }
    let global = call(
        &origin,
        "settings.update",
        json!({"ns":"agent-presets","patch":{"default":"inherited"}}),
    )
    .await;
    assert_eq!(global["ok"], true, "{global}");
    let inherited_default = remove(&origin, target.clone(), "inherited").await;
    assert_eq!(inherited_default["error"]["code"], "agent-preset-read-only");
    assert_eq!(
        remove(&origin, target.clone(), "project-code").await["ok"],
        true
    );
    assert!(!project.exists());
    assert!(profile.path().join(".agent-presets/inherited").is_dir());
    assert_eq!(remove(&origin, json!({}), "inherited").await["ok"], true);
    assert!(!profile.path().join(".agent-presets/inherited").exists());
    let roster = list(&origin, json!({})).await;
    assert_eq!(
        roster["presets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|preset| preset["isDefault"] == true)
            .map(|preset| preset["id"].clone())
            .collect::<Vec<_>>(),
        vec![json!("standard")]
    );
    stop(child).await;
}

#[tokio::test]
async fn broken_compositions_remain_manageable_and_linked_assets_are_not_copied() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let (child, origin, _calls) = launch(profile.path(), work.path()).await;
    assert_eq!(
        copy(&origin, json!({}), "code", "broken", None).await["ok"],
        true
    );
    let directory = profile.path().join(".agent-presets/broken");
    let unknown =
        "- id: unsupported\n  name: private-unsupported-plugin\n  config:\n    preserved: true\n";
    private_document(&directory.join("agent.cordis.yml"), unknown);
    let roster = list(&origin, json!({})).await;
    assert!(roster["presets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|preset| preset["id"] == "broken"
            && preset["broken"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty())));
    assert_eq!(
        read(&origin, json!({}), "broken").await["value"]["content"],
        unknown
    );
    let refused = call(
        &origin,
        "session.create",
        json!({"cwd":work.path(),"agentPreset":"broken"}),
    )
    .await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(!refused.to_string().contains("private-unsupported-plugin"));
    assert_eq!(remove(&origin, json!({}), "broken").await["ok"], true);
    assert!(!directory.exists());
    assert_eq!(
        copy(&origin, json!({}), "code", "linked", None).await["ok"],
        true
    );
    let secret = outside.path().join("private-asset");
    fs::write(&secret, "PRIVATE_AUTHORED_PRESET_SENTINEL").unwrap();
    fs::hard_link(&secret, profile.path().join(".agent-presets/linked/asset")).unwrap();
    let copied = copy(&origin, json!({}), "linked", "must-not-exist", None).await;
    assert_eq!(copied["ok"], false, "{copied}");
    assert!(!copied
        .to_string()
        .contains("PRIVATE_AUTHORED_PRESET_SENTINEL"));
    assert!(!copied
        .to_string()
        .contains(outside.path().to_str().unwrap()));
    assert!(!profile
        .path()
        .join(".agent-presets/must-not-exist")
        .exists());
    let composition = profile
        .path()
        .join(".agent-presets/linked/agent.cordis.yml");
    fs::remove_file(&composition).unwrap();
    fs::hard_link(&secret, &composition).unwrap();
    let opened = call(
        &origin,
        "agentPreset.openDocument",
        json!({"agentPreset":"linked"}),
    )
    .await;
    assert_eq!(opened["error"]["code"], "agent-preset-read-only");
    assert!(!opened
        .to_string()
        .contains("PRIVATE_AUTHORED_PRESET_SENTINEL"));
    assert_eq!(
        fs::read_to_string(secret).unwrap(),
        "PRIVATE_AUTHORED_PRESET_SENTINEL"
    );
    stop(child).await;
}
