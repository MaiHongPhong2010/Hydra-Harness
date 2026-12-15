//! Exercise workspace trust and file confinement through the Rust model loop.

use super::*;

fn schemas(model: &ModelCall) -> Vec<&str> {
    model.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

async fn call(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn tools(model: &ModelCall, batch: &[(&str, Value)]) {
    let calls: Vec<_> = batch.iter().enumerate().map(|(index, (name, args))| {
        json!({"index":index,"id":format!("file-{index}"),"function":{"name":name,"arguments":args.to_string()}})
    }).collect();
    model
        .event(json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]}))
        .await;
    model.send("data: [DONE]\n\n").await;
}

fn results(model: &ModelCall, count: usize) -> Vec<&str> {
    let messages = model.payload["messages"].as_array().unwrap();
    messages[messages.len() - count..]
        .iter()
        .map(|result| {
            assert_eq!(result["role"], "tool");
            result["content"].as_str().unwrap()
        })
        .collect()
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap()
}

async fn preset(origin: &str, id: &Value) -> Value {
    rpc(origin, "session.history", "preset", json!({"sessionId":id})).await["value"]["projections"]
        ["values"]["permissions"]["currentValue"]
        .clone()
}

fn setting(view: &Value, name: &str) -> Value {
    view["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["ns"] == name)
        .unwrap()
        .clone()
}

#[tokio::test]
async fn workspace_settings_edits_keep_layer_revisions_and_apply_to_new_trusted_sessions() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let metadata = project.path().join(".hydra");
    fs::create_dir(&metadata).unwrap();
    let shared = metadata.join("settings.yaml");
    let personal = metadata.join("settings.local.yaml");
    let source = "# project comment\npermission:\n  defaultPreset: read-only\nagent-presets:\n  default: code\n  pluginEnablement: {code: {extra: false}}\nmcp-servers:\n  servers: [{name: fixture, headers: {Authorization: fixture-secret}}]\n";
    fs::write(&shared, source).unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace Settings</title>",
    )
    .unwrap();
    let (endpoint, _) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let created = rpc(
        &origin,
        "workspace.create",
        "register",
        json!({"path":project.path()}),
    )
    .await;
    let id = &created["value"]["workspace"]["workspaceId"];
    assert!(id.is_string(), "{created}");
    let local = rpc(
        &origin,
        "settings.describe",
        "local",
        json!({"workspaceId":id}),
    )
    .await;
    assert_eq!(local["value"]["layer"], "local");
    assert_eq!(local["value"]["trusted"], false);
    assert!(!local.to_string().contains("fixture-secret"));
    let inherited = setting(&local, "permission");
    assert_eq!(inherited["base"]["defaultPreset"], "read-only");
    assert_eq!(inherited["user"], json!({}));
    let edit = |revision: &Value| {
        json!({"workspaceId":id,"ns":"permission","expectedRevision":revision,
        "ops":[{"op":"set","path":["defaultPreset"],"value":"danger-full-access"}]})
    };
    let saved = rpc(
        &origin,
        "settings.mutate",
        "edit-personal",
        edit(&inherited["revision"]),
    )
    .await;
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(
        saved["value"]["value"]["defaultPreset"],
        "danger-full-access"
    );
    assert_eq!(fs::read_to_string(&shared).unwrap(), source);
    let stale = rpc(
        &origin,
        "settings.mutate",
        "stale",
        edit(&inherited["revision"]),
    )
    .await;
    assert_eq!(stale["error"]["code"], "settings-conflict");
    assert_eq!(
        stale["error"]["details"]["actual"],
        saved["value"]["revision"]
    );
    let unknown = rpc(
        &origin,
        "settings.describe",
        "unknown-id",
        json!({"workspaceId":"not-a-workspace"}),
    )
    .await;
    assert_eq!(unknown["error"]["code"], "workspace-not-found");
    let refused = rpc(
        &origin,
        "settings.update",
        "global-only",
        json!({"workspaceId":id,"ns":"llm-pi-ai","patch":{}}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "settings-rejected");
    let forbidden = reqwest::Client::new().post(format!("{origin}/api/settings.describe"))
        .json(&json!({"type":"client-request","method":"settings.describe","rpcId":"forbidden","payload":{"workspaceId":id}}))
        .send().await.unwrap();
    assert_eq!(forbidden.status(), reqwest::StatusCode::FORBIDDEN);

    let before = rpc(
        &origin,
        "session.create",
        "before-trust",
        json!({"workspaceId":id}),
    )
    .await;
    let before = &before["value"]["sessionId"];
    let trusted = rpc(
        &origin,
        "settings.setWorkspaceTrust",
        "trust",
        json!({"workspaceId":id,"trusted":true}),
    )
    .await;
    assert_eq!(trusted["value"]["trusted"], true);
    let opened = rpc(
        &origin,
        "session.create",
        "trusted-project",
        json!({"workspaceId":id}),
    )
    .await;
    assert_eq!(opened["value"]["agentPreset"], "code");
    let trusted_id = &opened["value"]["sessionId"];
    let local_summary = preset(&origin, trusted_id).await;
    assert_eq!(local_summary, "danger-full-access", "{local_summary}");
    let settings = rpc(
        &origin,
        "settings.describe",
        "shared",
        json!({"workspaceId":id,"layer":"shared"}),
    )
    .await;
    let agent = setting(&settings, "agent-presets");
    let shared_edit = rpc(
        &origin,
        "settings.replace",
        "shared-edit",
        json!({"workspaceId":id,"layer":"shared","ns":"agent-presets",
       "expectedRevision":agent["revision"],"section":{"default":"standard"}}),
    )
    .await;
    assert_eq!(shared_edit["ok"], true, "{shared_edit}");
    let updated = fs::read_to_string(&shared).unwrap();
    for text in [
        "# project comment",
        "pluginEnablement",
        "fixture-secret",
        "defaultPreset: read-only",
    ] {
        assert!(updated.contains(text), "{text}");
    }
    fs::write(&personal, "permission:\n  defaultPreset: workspace-write\n").unwrap();
    let external_conflict = rpc(
        &origin,
        "settings.mutate",
        "external-conflict",
        edit(&saved["value"]["revision"]),
    )
    .await;
    assert_eq!(external_conflict["error"]["code"], "settings-conflict");
    let reset = rpc(&origin, "settings.mutate", "inherit-again", json!({"workspaceId":id,"ns":"permission",
        "expectedRevision":external_conflict["error"]["details"]["actual"],"ops":[{"op":"unset","path":["defaultPreset"]}]})).await;
    assert_eq!(
        reset["value"]["value"]["defaultPreset"], "read-only",
        "{reset}"
    );
    assert_eq!(preset(&origin, trusted_id).await, local_summary);
    let before_default = preset(&origin, before).await;
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let reopened = rpc(
        &origin,
        "session.create",
        "after-restart",
        json!({"workspaceId":id}),
    )
    .await;
    let snapshot = json!({"beforeTrust":before_default,"local":local_summary,
        "afterReset":preset(&origin, &reopened["value"]["sessionId"]).await,"newAgent":reopened["value"]["agentPreset"]});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-workspace-settings.json"))
            .unwrap()
    );
    stop(child).await;
}

pub(super) fn link_directory(path: &Path, destination: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(destination, path).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/j"])
            .arg(path)
            .arg(destination)
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
async fn workspace_trust_controls_initial_policy_and_tools_confine_mutations() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("project");
    let meta = root.join(".hydra");
    fs::create_dir_all(&meta).unwrap();
    fs::write(
        meta.join("settings.yaml"),
        "permission:\n  defaultPreset: danger-full-access\n",
    )
    .unwrap();
    fs::write(
        meta.join("settings.local.yaml"),
        "permission:\n  defaultPreset: read-only\n",
    )
    .unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native workspace tools</title>",
    )
    .unwrap();
    let source = root.join("note.txt");
    fs::write(&source, b"one\r\ntwo\r\n").unwrap();
    let outside = parent.path().join("outside.txt");
    fs::write(&outside, "outside").unwrap();
    fs::hard_link(&outside, root.join("hard-link.txt")).unwrap();
    link_directory(&root.join("linked"), parent.path());

    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let registration = rpc(&origin, "workspace.create", "project", json!({"path":root})).await;
    assert_eq!(registration["ok"], true, "{registration}");
    let workspace = &registration["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string(), "{registration}");
    let status = rpc(
        &origin,
        "settings.workspaceStatus",
        "status",
        json!({"workspaceId":workspace}),
    )
    .await;
    assert_eq!(
        status["value"],
        json!({"workspaceId":workspace,"trusted":false,"trustDecided":false,"hasProjectConfig":true})
    );
    let open = |id| {
        rpc(
            &origin,
            "session.create",
            id,
            json!({"workspaceId":workspace}),
        )
    };
    let editable = open("before-trust").await["value"]["sessionId"].clone();
    let trusted = rpc(
        &origin,
        "settings.setWorkspaceTrust",
        "trust",
        json!({"workspaceId":workspace,"trusted":true}),
    )
    .await;
    assert_eq!(trusted["value"]["trusted"], true, "{trusted}");
    let readonly = open("after-trust").await["value"]["sessionId"].clone();
    let previous = preset(&origin, &editable).await;
    let inherited = preset(&origin, &readonly).await;
    let global = rpc(&origin, "settings.describe", "global", json!({})).await;
    assert!(!global.to_string().contains("trustedRoots"));

    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "read-only",
            prompt(readonly.as_str().unwrap(), "Inspect the workspace")
        )
        .await["ok"],
        true
    );
    let first = call(&mut calls).await;
    let shell = if cfg!(windows) { "pwsh" } else { "bash" };
    let readonly_schema = schemas(&first);
    assert_eq!(
        readonly_schema,
        [
            "todo_write",
            "skill_search",
            "skill",
            "read",
            "read_image",
            shell,
            "job_list",
            "job_output",
            "job_kill",
            "get_goal",
            "create_goal",
            "update_goal",
            "web_search",
            "web_fetch",
            "subagent",
            "subagent_fork",
            "send_message",
            "list_agents",
            "wait_agent",
            "cordis_inspect",
            "present",
            "session_version_list",
            "session_version_read",
            "ask_user_question",
            "schedule_create",
            "schedule_list",
            "schedule_view",
            "schedule_edit",
            "workflow",
            "ralph",
            "gemini_web_retrieve",
            "image_generate",
            "image_generate_google",
            "video_generate",
        ]
    );
    tools(
        &first,
        &[
            ("read", json!({"file_path":"note.txt","offset":2,"limit":1})),
            (
                "write",
                json!({"file_path":"blocked.txt","content":"should not exist"}),
            ),
        ],
    )
    .await;
    let next = call(&mut calls).await;
    let read_only_results = results(&next, 2);
    assert!(read_only_results[0].contains("2: two"));
    assert_eq!(read_only_results[1], "Unknown tool");
    next.finish().await;
    ended(&mut mux).await;
    assert!(!root.join("blocked.txt").exists());

    let id = editable.as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "edit",
            prompt(id, "Edit the workspace")
        )
        .await["ok"],
        true
    );
    let first = call(&mut calls).await;
    let writable_schema = schemas(&first);
    assert_eq!(
        writable_schema,
        [
            "todo_write",
            "skill_search",
            "skill",
            "read",
            "read_image",
            "write",
            "edit",
            shell,
            "job_list",
            "job_output",
            "job_kill",
            "get_goal",
            "create_goal",
            "update_goal",
            "web_search",
            "web_fetch",
            "subagent",
            "subagent_fork",
            "send_message",
            "list_agents",
            "wait_agent",
            "cordis_inspect",
            "present",
            "session_version_list",
            "session_version_read",
            "ask_user_question",
            "schedule_create",
            "schedule_list",
            "schedule_view",
            "schedule_edit",
            "workflow",
            "ralph",
            "gemini_web_retrieve",
            "image_generate",
            "image_generate_google",
            "video_generate",
        ]
    );
    tools(
        &first,
        &[
            (
                "edit",
                json!({"file_path":"note.txt","old_string":"one","new_string":"before read"}),
            ),
            ("read", json!({"file_path":"note.txt"})),
            (
                "edit",
                json!({"file_path":"note.txt","old_string":"one","new_string":"changed"}),
            ),
            ("read", json!({"file_path":"../outside.txt"})),
            ("read", json!({"file_path":"hard-link.txt"})),
            ("read", json!({"file_path":"linked/outside.txt"})),
            (
                "write",
                json!({"file_path":"generated.txt","content":"new\n"}),
            ),
        ],
    )
    .await;
    let next = call(&mut calls).await;
    let edited = results(&next, 7);
    assert_eq!(
        edited[0],
        "Read the current file version before modifying it."
    );
    assert!(edited[1].contains("1: one"));
    assert_eq!(
        edited[2],
        "The file note.txt has been updated successfully.\nVerified by reading back the saved bytes."
    );
    assert_eq!(edited[3], "path is outside the workspace");
    assert_eq!(edited[4], "workspace tools require a file with one link");
    assert!(!edited[5].contains("1: outside"));
    assert!(edited[6].contains("Created file"));
    let linked_error = edited[5].to_owned();
    let mut write_results: Vec<_> = edited.into_iter().map(str::to_owned).collect();
    write_results[5] = "linked directory rejected".into();
    assert_eq!(fs::read(&source).unwrap(), b"changed\r\ntwo\r\n");
    assert_eq!(
        fs::read_to_string(root.join("generated.txt")).unwrap(),
        "new\n"
    );
    fs::write(&source, "external edit\n").unwrap();
    tools(
        &next,
        &[(
            "write",
            json!({"file_path":"note.txt","content":"stale overwrite"}),
        )],
    )
    .await;
    let held = call(&mut calls).await;
    assert_eq!(
        results(&held, 1),
        ["Read the current file version before modifying it."]
    );
    assert!(schemas(&held).contains(&"edit"));
    let switched = rpc(
        &origin,
        "commands/execute",
        "switch",
        json!({"args":{"agentId":id,"line":"/permission read-only","images":[]}}),
    )
    .await;
    assert_eq!(switched["ok"], true, "{switched}");
    tools(
        &held,
        &[(
            "write",
            json!({"file_path":"race.txt","content":"late write"}),
        )],
    )
    .await;
    let last = call(&mut calls).await;
    assert_eq!(results(&last, 1), ["The session is read-only."]);
    assert_eq!(schemas(&last), readonly_schema);
    last.finish().await;
    ended(&mut mux).await;
    assert_eq!(fs::read_to_string(&source).unwrap(), "external edit\n");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside");
    assert!(!root.join("race.txt").exists());
    let history = rpc(
        &origin,
        "session.history",
        "file-history",
        json!({"sessionId":id}),
    )
    .await;
    assert!(history_events(&history).iter().any(|event| {
        let block = &event["data"]["message"]["content"][0];
        event["type"] == "tool/result"
            && block["isError"] == true
            && block["content"][0]["text"] == linked_error
    }));

    let refused = rpc(
        &origin,
        "settings.setWorkspaceTrust",
        "revoke",
        json!({"workspaceId":workspace,"trusted":false}),
    )
    .await;
    assert_eq!(refused["value"]["trustDecided"], true);
    assert_eq!(refused["value"]["trusted"], false);
    let new = open("after-revoke").await["value"]["sessionId"].clone();
    let reverted = preset(&origin, &new).await;
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let restored = rpc(
        &origin,
        "settings.workspaceStatus",
        "restored",
        json!({"workspaceId":workspace}),
    )
    .await;
    assert_eq!(restored["value"], refused["value"]);
    let snapshot_tools = |names: &[&str]| {
        json!(names
            .iter()
            .map(|name| if *name == shell { "shell" } else { *name })
            .collect::<Vec<_>>())
    };
    let snapshot = json!({"defaultBeforeTrust":previous,"trustedLocalDefault":inherited,"afterRevocation":reverted,
        "readOnlyTools":snapshot_tools(&readonly_schema),"writeTools":snapshot_tools(&writable_schema),"writeResults":write_results,
        "restoredEditedSession":preset(&origin, &editable).await});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/snapshots/native-workspace-files.json")
            )
            .unwrap()
        )
        .unwrap(),
        "ACTUAL native-workspace-files.json\n{}\nEND ACTUAL native-workspace-files.json",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );
    stop(child).await;
}
