//! Check native skill lookup, gating, injection, and durable request contents.

use super::*;

fn skill(path: &Path, name: &str, options: &str, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!("---\nname: {name}\ndescription: Release checks\n{options}---\n{body}\n"),
    )
    .unwrap();
}

async fn next_request(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

fn result(call: &ModelCall) -> &str {
    call.payload["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap()
}

#[tokio::test]
async fn local_skills_are_disclosed_only_for_requested_tools_or_claimed_user_invocations() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let cwd = project.path().join("nested");
    fs::create_dir(&cwd).unwrap();
    fs::create_dir(project.path().join(".git")).unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native skill fixture</title>",
    )
    .unwrap();

    let winning = project.path().join(".hydra/skills/release/SKILL.md");
    skill(
        &winning,
        "release-checks",
        "whenToUse: packaging validation\n",
        "Old release instructions",
    );
    skill(
        &project.path().join(".agents/skills/same.md"),
        "release-checks",
        "",
        "Shadowed release instructions",
    );
    let user = profile.path().join("skills");
    skill(
        &user.join("review.md"),
        "private-review",
        "disable-model-invocation: yes\n",
        "User-only review instructions",
    );
    skill(
        &user.join("index.md"),
        "reference",
        "user-invocable: false\n",
        "Model-only reference instructions",
    );
    skill(
        &user.join("invalid.md"),
        "invalid",
        "userInvocable: true\n",
        "Invalid policy instructions",
    );
    let outside = web.path().join("outside.md");
    skill(&outside, "outside", "", "Instructions outside skill roots");
    fs::hard_link(&outside, user.join("linked.md")).unwrap();

    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let mut mux = socket(&origin, "events.mux").await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":cwd})).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["value"]["sessionId"].as_str().unwrap();
    let catalog = rpc(&origin, "skill.list", "catalog", json!({"sessionId":id})).await;
    let local: Vec<_> = catalog["value"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|skill| skill["name"] != "office")
        .collect();
    assert_eq!(
        json!(local),
        json!([
            {"name":"private-review","description":"Release checks","modelInvocable":false},
            {"name":"release-checks","description":"Release checks","whenToUse":"packaging validation","modelInvocable":true}
        ])
    );
    assert_eq!(
        rpc(
            &origin,
            "skill.list",
            "missing",
            json!({"sessionId":"unknown"})
        )
        .await["error"]["code"],
        "session-not-found"
    );

    let initial = "Đừng tự nạp release checks.";
    assert_eq!(
        rpc(&origin, "session.prompt", "search-run", prompt(id, initial)).await["ok"],
        true
    );
    let first = next_request(&mut calls).await;
    assert_eq!(
        model_inputs(&first),
        [initial, working_directory_context(&cwd).as_str()]
    );
    let tools = first.payload["tools"].as_array().unwrap();
    let names = tools
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "todo_write",
            "skill_search",
            "skill",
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
    mcp::tool_call(
        &first,
        "skill-search",
        "skill_search",
        json!({"query":"release checks"}),
    )
    .await;
    let searched = next_request(&mut calls).await;
    let search = result(&searched).to_owned();
    assert!(search.contains("release-checks") && search.contains("reference"));
    for withheld in [
        "private-review",
        "outside",
        "invalid",
        "release instructions",
    ] {
        assert!(!search.contains(withheld), "{search}");
    }
    skill(
        &winning,
        "release-checks",
        "whenToUse: packaging validation\n",
        "Updated release instructions",
    );
    mcp::tool_call(
        &searched,
        "skill-load",
        "skill",
        json!({"name":"release-checks"}),
    )
    .await;
    let loaded = next_request(&mut calls).await;
    let rendering = result(&loaded).to_owned();
    assert!(rendering.contains("Updated release instructions"));
    assert!(
        !rendering.contains("Old release instructions")
            && !rendering.contains("Shadowed release instructions")
    );
    mcp::tool_call(
        &loaded,
        "private-load",
        "skill",
        json!({"name":"private-review"}),
    )
    .await;
    let refused = next_request(&mut calls).await;
    assert_eq!(
        result(&refused),
        "Skill is not available for this invocation"
    );
    refused.finish().await;
    ended(&mut mux).await;

    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "explicit",
            prompt(id, "/private-review")
        )
        .await["ok"],
        true
    );
    let explicit = next_request(&mut calls).await;
    assert!(result(&explicit).contains("User-only review instructions"));
    explicit.finish().await;
    ended(&mut mux).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "autoselect",
            prompt(id, "Perform release checks")
        )
        .await["ok"],
        true
    );
    let automatic = next_request(&mut calls).await;
    assert_eq!(result(&automatic), rendering);
    automatic.finish().await;
    ended(&mut mux).await;

    let request = json!({"sessionId":id,"limit":256});
    let before = history_events(&rpc(&origin, "session.history", "history", request.clone()).await);
    let normalized: Vec<_> = before
        .iter()
        .filter_map(|event| {
            let data = &event["data"];
            match event["type"].as_str()? {
                "user/message" if data["source"]["kind"] == "skill-invocation" => {
                    Some(data["source"].clone())
                }
                "tool/result" => {
                    let call = &data["message"]["source"]["callId"];
                    Some(json!([call, data["message"]["content"][0]["isError"]]))
                }
                _ => None,
            }
        })
        .collect();
    let snapshot = json!(normalized);
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-skill-invocation.json"))
            .unwrap(),
        "ACTUAL native-skill-invocation.json\n{}\nEND ACTUAL native-skill-invocation.json",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );
    stop(child).await;

    skill(
        &winning,
        "renamed",
        "",
        "Instructions changed after restart",
    );
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let catalog = rpc(
        &origin,
        "skill.list",
        "cold-catalog",
        json!({"sessionId":id}),
    )
    .await;
    let names: Vec<_> = catalog["value"]["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|skill| skill["name"].as_str())
        .filter(|name| *name != "office")
        .collect();
    assert_eq!(names[2], "renamed");
    assert_eq!(
        before,
        history_events(&rpc(&origin, "session.history", "cold", request).await)
    );
    stop(child).await;
}
