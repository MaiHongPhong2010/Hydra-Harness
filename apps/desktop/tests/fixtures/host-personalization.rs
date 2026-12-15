//! Exercise public personalization RPCs and their actual durable model context without external providers.

use super::*;

const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const FRIENDLY: &str = "Adopt a warm, encouraging, conversational tone in your responses.";
const PRAGMATIC:&str="Adopt a direct, matter-of-fact tone: prioritize clarity and actionable substance over pleasantries.";
const MEMORY_PLUGIN: &str = "@hydraharness/harness-personalization";

fn digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn launch(
    profile: &Path,
    work: &Path,
    config: Value,
) -> (Child, String, Value, Value, mpsc::Receiver<ModelCall>) {
    fs::write(
        work.join("index.html"),
        "<title>Personalization fixture</title>",
    )
    .unwrap();
    fs::create_dir_all(work.join(".git")).unwrap();
    private_document(&profile.join("settings.yaml"), &config.to_string());
    let (endpoint, calls) = start_model().await;
    let (child, origin) = start_host(profile, work, &endpoint).await;
    let workspace = rpc(
        &origin,
        "workspace.create",
        "personalization-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let workspace = workspace["value"]["workspace"]["workspaceId"].clone();
    let session = rpc(
        &origin,
        "session.create",
        "personalization-open",
        json!({"workspaceId":workspace}),
    )
    .await;
    assert_eq!(session["ok"], true, "{session}");
    (
        child,
        origin,
        session["value"]["sessionId"].clone(),
        workspace,
        calls,
    )
}

async fn submit(origin: &str, session: &Value, text: &str) {
    let response = rpc(
        origin,
        "session.prompt",
        &format!("personalization-human-{}", uuid::Uuid::new_v4()),
        prompt(session.as_str().unwrap(), text),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
}
async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
async fn events(origin: &str, session: &Value) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "personalization-history",
        json!({"sessionId":session,"limit":500}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}
async fn ended(origin: &str, session: &Value, turns: usize, kind: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let recorded = events(origin, session).await;
            let ends = recorded
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect::<Vec<_>>();
            if ends.len() == turns {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], kind);
                return recorded;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
async fn mutate(origin: &str, namespace: &str, section: Value) {
    let ops = section
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| json!({"op":"set","path":[key],"value":value}))
        .collect::<Vec<_>>();
    let result = rpc(
        origin,
        "settings.mutate",
        "personalization-settings",
        json!({"ns":namespace,"ops":ops}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}
async fn command(origin: &str, session: &Value, line: &str) -> Value {
    let result = rpc(
        origin,
        "commands/execute",
        &format!("memory-command-{}", uuid::Uuid::new_v4()),
        json!({"args":{"agentId":session,"line":line,"images":[]}}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["result"].clone()
}
fn user_inputs(call: &ModelCall) -> Vec<String> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && !responses::is_time_context_message(message))
        .map(|message| message["content"].as_str().unwrap().to_owned())
        .collect()
}
async fn assert_system_logged(origin: &str, session: &Value, call: &ModelCall) -> String {
    let recorded = events(origin, session).await;
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        call.payload["messages"][0],
        json!({"role":"system","content":system})
    );
    system
}

#[tokio::test]
async fn instructions_rpc_preserves_raw_utf8_revisions_and_confines_global_shared_and_local_targets(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, _, workspace, _) = launch(profile.path(), work.path(), json!({})).await;
    let empty = rpc(
        &origin,
        "settings.readInstructions",
        "read-empty",
        json!({}),
    )
    .await;
    assert_eq!(empty["value"], json!({"content":"","revision":EMPTY_SHA}));
    let content = "\u{feff}Giữ byte gốc.\r\nDòng tiếp.\r\n";
    let first = rpc(
        &origin,
        "settings.writeInstructions",
        "write-global",
        json!({"content":content,"expectedRevision":EMPTY_SHA}),
    )
    .await;
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(
        first["value"],
        json!({"content":content,"revision":digest(content.as_bytes())})
    );
    assert_eq!(
        fs::read(profile.path().join("AGENTS.md")).unwrap(),
        content.as_bytes()
    );
    assert_eq!(
        rpc(
            &origin,
            "settings.readInstructions",
            "read-global",
            json!({})
        )
        .await["value"],
        first["value"]
    );
    let stale = rpc(
        &origin,
        "settings.writeInstructions",
        "stale",
        json!({"content":"must not replace","expectedRevision":EMPTY_SHA}),
    )
    .await;
    assert_eq!(stale["error"]["code"], "instructions-conflict");
    assert_eq!(
        stale["error"]["details"],
        json!({"expected":EMPTY_SHA,"actual":first["value"]["revision"]})
    );
    assert_eq!(
        fs::read(profile.path().join("AGENTS.md")).unwrap(),
        content.as_bytes()
    );
    let origin_a = origin.clone();
    let origin_b = origin.clone();
    let revision = first["value"]["revision"].clone();
    let other_revision = revision.clone();
    let a = tokio::spawn(async move {
        rpc(
            &origin_a,
            "settings.writeInstructions",
            "cas-a",
            json!({"content":"winner A","expectedRevision":revision}),
        )
        .await
    });
    let b = tokio::spawn(async move {
        rpc(
            &origin_b,
            "settings.writeInstructions",
            "cas-b",
            json!({"content":"winner B","expectedRevision":other_revision}),
        )
        .await
    });
    let replies = [a.await.unwrap(), b.await.unwrap()];
    assert_eq!(
        replies.iter().filter(|reply| reply["ok"] == true).count(),
        1
    );
    assert_eq!(
        replies
            .iter()
            .filter(|reply| reply["error"]["code"] == "instructions-conflict")
            .count(),
        1
    );
    let winner = replies.iter().find(|reply| reply["ok"] == true).unwrap();
    assert_eq!(
        fs::read_to_string(profile.path().join("AGENTS.md")).unwrap(),
        winner["value"]["content"].as_str().unwrap()
    );
    let boundary = "\u{0001}".repeat(65536);
    let maximum = rpc(
        &origin,
        "settings.writeInstructions",
        "maximum-json-escaped-document",
        json!({"content":boundary,"expectedRevision":winner["value"]["revision"]}),
    )
    .await;
    assert_eq!(maximum["ok"], true, "{maximum}");
    assert_eq!(
        fs::read(profile.path().join("AGENTS.md")).unwrap(),
        vec![1; 65536]
    );
    let restored = rpc(
        &origin,
        "settings.writeInstructions",
        "restore-cas-winner",
        json!({"content":winner["value"]["content"],"expectedRevision":maximum["value"]["revision"]}),
    ).await;
    assert_eq!(restored["value"], winner["value"]);
    let oversized = rpc(
        &origin,
        "settings.writeInstructions",
        "byte-limit",
        json!({"content":"é".repeat(32769)}),
    )
    .await;
    assert_eq!(oversized["error"]["code"], "instructions-rejected");
    assert_eq!(
        rpc(
            &origin,
            "settings.readInstructions",
            "after-limit",
            json!({})
        )
        .await["value"],
        winner["value"]
    );
    for (payload, file, layer, text) in [
        (
            json!({"workspaceId":workspace,"content":"Local guidance."}),
            "AGENTS.local.md",
            "local",
            "Local guidance.",
        ),
        (
            json!({"workspaceId":workspace,"layer":"shared","content":"Shared guidance."}),
            "AGENTS.md",
            "shared",
            "Shared guidance.",
        ),
    ] {
        let written = rpc(
            &origin,
            "settings.writeInstructions",
            "write-workspace",
            payload,
        )
        .await;
        assert_eq!(
            written["value"],
            json!({"workspaceId":workspace,"layer":layer,"content":text,"revision":digest(text.as_bytes())})
        );
        assert_eq!(
            fs::read_to_string(work.path().join(".hydra").join(file)).unwrap(),
            text
        );
        assert_eq!(
            rpc(
                &origin,
                "settings.readInstructions",
                "read-workspace",
                json!({"workspaceId":workspace,"layer":layer})
            )
            .await["value"],
            written["value"]
        );
    }
    for invalid in [
        json!({"layer":"local"}),
        json!({"path":"../outside"}),
        json!({"workspaceId":workspace,"layer":"parent"}),
    ] {
        assert_eq!(
            rpc(
                &origin,
                "settings.readInstructions",
                "invalid-target",
                invalid
            )
            .await["error"]["code"],
            "bad-request"
        );
    }
    assert_eq!(
        rpc(
            &origin,
            "settings.readInstructions",
            "unknown-workspace",
            json!({"workspaceId":"missing-workspace"})
        )
        .await["error"]["code"],
        "workspace-not-found"
    );
    let before = fs::read(profile.path().join("AGENTS.md")).unwrap();
    for (method, payload) in [
        ("settings.readInstructions", json!({})),
        ("settings.writeInstructions", json!({"content":"forbidden"})),
        ("settings.listMemories", json!({})),
        (
            "settings.removeMemory",
            json!({"id":"00000000-0000-4000-8000-000000000001"}),
        ),
    ] {
        let untrusted = reqwest::Client::new().post(format!("{origin}/api/{method}"))
            .json(&json!({"type":"client-request","method":method,"rpcId":"no-origin","payload":payload})).send().await.unwrap();
        assert_eq!(
            untrusted.status(),
            reqwest::StatusCode::FORBIDDEN,
            "{method}"
        );
    }
    assert_eq!(fs::read(profile.path().join("AGENTS.md")).unwrap(), before);
    assert!(!profile.path().join("memories").exists());
    stop(child).await;
}

#[tokio::test]
async fn personality_and_explicit_memory_recall_are_logged_and_pinned_while_custom_instructions_refresh(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::create_dir(profile.path().join("memories")).unwrap();
    private_document(&profile.path().join("memories/memories.json"),&json!({"version":1,"entries":[
        {"id":"00000000-0000-4000-8000-000000000001","text":"Prefer concise answers.","createdAt":1,"updatedAt":2},
        {"id":"00000000-0000-4000-8000-000000000002","text":"Explain changes in Vietnamese.","createdAt":1,"updatedAt":3}]}).to_string());
    fs::write(work.path().join("AGENTS.md"), "Respect project scope.").unwrap();
    let (child,origin,session,workspace,mut calls)=launch(profile.path(),work.path(),json!({"tools":{"mode":"native"},"personalization":{"personality":"friendly"},"memory":{"enabled":true}})).await;
    let global =
        "Global instructions: answer in Vietnamese.\nLiteral </system-reminder> stays data.";
    for target in [
        json!({"content":global}),
        json!({"workspaceId":workspace,"layer":"shared","content":"Use shared conventions."}),
        json!({"workspaceId":workspace,"content":"Prefer local checks."}),
    ] {
        assert_eq!(
            rpc(
                &origin,
                "settings.writeInstructions",
                "seed-instructions",
                target
            )
            .await["ok"],
            true
        );
    }
    submit(&origin, &session, "Read the project instructions.").await;
    let first = next(&mut calls).await;
    let system = assert_system_logged(&origin, &session, &first).await;
    assert!(system.contains(FRIENDLY));
    assert!(!system.contains(PRAGMATIC));
    let recorded = events(&origin, &session).await;
    let instruction = recorded
        .iter()
        .find(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "agent-instructions"
        })
        .unwrap();
    let mut model_inputs = user_inputs(&first);
    assert_eq!(
        model_inputs.last().unwrap(),
        &working_directory_context(work.path())
    );
    *model_inputs.last_mut().unwrap() = "Current runtime context. This snapshot supersedes earlier runtime-context snapshots.\n\nCurrent working directory: \"$WORK\".".to_owned();
    let actual = json!({"personality":recorded.iter().find(|event|event["type"]=="personalization/personality").unwrap()["data"],
        "memoryPolicy":recorded.iter().find(|event|event["type"]=="memory/policy").unwrap()["data"],
        "modelUserInputs":model_inputs,"instructionPaths":instruction["data"]["source"]["changes"].as_array().unwrap().iter().map(|change|change["path"].clone()).collect::<Vec<_>>()});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/snapshots/native-personalization.json")
            )
            .unwrap()
        )
        .unwrap(),
        "actual assembled personalization transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
    mutate(&origin, "personalization", json!({"personality":"none"})).await;
    let updated = "Global instructions changed after the first request.";
    assert_eq!(
        rpc(
            &origin,
            "settings.writeInstructions",
            "refresh-instructions",
            json!({"content":updated,"expectedRevision":digest(global.as_bytes())})
        )
        .await["ok"],
        true
    );
    mcp::tool_call(
        &first,
        "personalization-todo",
        "todo_write",
        json!({"todos":[]}),
    )
    .await;
    let next_request = next(&mut calls).await;
    assert!(assert_system_logged(&origin, &session, &next_request)
        .await
        .contains(FRIENDLY));
    assert!(user_inputs(&next_request).iter().any(|input| input
        .contains("Updated instructions from: $HYDRA_HOME/AGENTS.md")
        && input.contains(updated)));
    next_request
        .answer("Instructions and memories were applied.")
        .await;
    let recorded = ended(&origin, &session, 1, "completed").await;
    assert_eq!(
        recorded
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["plugin"] == MEMORY_PLUGIN
                && event["data"]["source"]["form"] == "recall")
            .count(),
        1
    );
    submit(&origin, &session, "Continue the same chat.").await;
    let continued = next(&mut calls).await;
    assert!(assert_system_logged(&origin, &session, &continued)
        .await
        .contains(FRIENDLY));
    continued
        .answer("The original session kept its tone.")
        .await;
    ended(&origin, &session, 2, "completed").await;
    mutate(&origin, "memory", json!({"enabled":false})).await;
    let fresh = rpc(
        &origin,
        "session.create",
        "fresh-personalization",
        json!({"workspaceId":workspace}),
    )
    .await["value"]["sessionId"]
        .clone();
    submit(
        &origin,
        &fresh,
        "Start with the updated global preferences.",
    )
    .await;
    let call = next(&mut calls).await;
    let system = assert_system_logged(&origin, &fresh, &call).await;
    assert!(!system.contains(FRIENDLY) && !system.contains(PRAGMATIC));
    assert!(!user_inputs(&call)
        .iter()
        .any(|input| input.starts_with("Local memories")));
    call.answer("The new chat used the new preferences.").await;
    let fresh_events = ended(&origin, &fresh, 1, "completed").await;
    assert!(fresh_events
        .iter()
        .any(|event| event["type"] == "memory/policy"
            && event["data"] == json!({"useMemories":false,"generateMemories":false})));
    stop(child).await;
}

#[tokio::test]
async fn successful_code_and_native_file_touches_admit_nested_instruction_changes_and_removals() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let instruction_path = Path::new("sub").join("AGENTS.md");
    let instruction_display = instruction_path.to_string_lossy();
    fs::create_dir(work.path().join("sub")).unwrap();
    fs::write(work.path().join("sub/AGENTS.md"), "Nested guidance.").unwrap();
    fs::write(work.path().join("sub/module.txt"), "Module evidence.").unwrap();
    let (child, origin, session, _, mut calls) = launch(
        profile.path(),
        work.path(),
        json!({"tools":{"mode":"both"}}),
    )
    .await;
    submit(&origin, &session, "Inspect the nested module.").await;
    let first = next(&mut calls).await;
    assert!(!first.payload.to_string().contains("Nested guidance."));
    mcp::tool_call(&first,"nested-code","run_code",json!({"code":"return await tools.read({file_path:'sub/module.txt'});","description":"Inspect a nested first-party file"})).await;
    let entered = next(&mut calls).await;
    assert!(user_inputs(&entered)
        .iter()
        .any(|text| text.contains(&format!(
            "Additional instructions from: {instruction_display}"
        )) && text.contains("Nested guidance.")));
    fs::write(
        work.path().join("sub/AGENTS.md"),
        "Updated nested guidance.",
    )
    .unwrap();
    mcp::tool_call(
        &entered,
        "nested-refresh",
        "read",
        json!({"file_path":"sub/module.txt"}),
    )
    .await;
    let updated = next(&mut calls).await;
    assert!(user_inputs(&updated).iter().any(|text| text
        .contains(&format!("Updated instructions from: {instruction_display}"))
        && text.contains("Updated nested guidance.")));
    fs::remove_file(work.path().join("sub/AGENTS.md")).unwrap();
    mcp::tool_call(
        &updated,
        "nested-remove",
        "read",
        json!({"file_path":"sub/module.txt"}),
    )
    .await;
    let removed = next(&mut calls).await;
    assert!(user_inputs(&removed).iter().any(|text| text
        .contains(&format!("Instructions removed: {instruction_display}"))
        && text.contains("The previously loaded instructions from this file no longer apply.")));
    removed
        .answer("The nested instruction transitions were retained.")
        .await;
    let recorded = ended(&origin, &session, 1, "completed").await;
    let changes = recorded
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "agent-instructions"
        })
        .flat_map(|event| event["data"]["source"]["changes"].as_array().unwrap())
        .filter(|change| change["path"] == instruction_display.as_ref())
        .map(|change| {
            assert_eq!(change["scope"], "sub\0AGENTS.md");
            change["action"].clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        changes,
        json!(["set", "replace", "remove"])
            .as_array()
            .unwrap()
            .clone()
    );
    assert!(recorded
        .iter()
        .any(|event| event["type"] == "tool/code-dispatch"
            && event["data"]["name"] == "read"
            && event["data"]["isError"] == false));
    stop(child).await;
}

#[tokio::test]
async fn explicit_memory_commands_redact_secrets_and_public_rpc_removal_respects_chat_policy() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, session, _, mut calls) = launch(
        profile.path(),
        work.path(),
        json!({"memory":{"enabled":true}}),
    )
    .await;
    assert_eq!(
        rpc(&origin, "settings.listMemories", "memory-empty", json!({})).await["value"],
        json!({"entries":[]})
    );
    let added = command(
        &origin,
        &session,
        "/memories add Prefer short replies. token=sk-abcdefghijklmnopqrstuv",
    )
    .await;
    assert_eq!(
        added,
        json!({"kind":"success","text":"Memory saved locally with a secret-like value redacted."})
    );
    let listed = rpc(&origin, "settings.listMemories", "memory-list", json!({})).await;
    assert_eq!(listed["ok"], true, "{listed}");
    let entries = listed["value"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    let id = entry["id"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert_eq!(entry["text"], "Prefer short replies. token= [redacted]");
    assert!(entry["createdAt"].as_u64().unwrap() <= entry["updatedAt"].as_u64().unwrap());
    let vietnamese = "ế".repeat(600);
    assert!(vietnamese.len() > 1024 && vietnamese.encode_utf16().count() <= 2000);
    assert_eq!(
        command(&origin, &session, &format!("/memories add {vietnamese}")).await,
        json!({"kind":"success","text":"Memory saved locally."})
    );
    let expanded = rpc(
        &origin,
        "settings.listMemories",
        "memory-list-vietnamese",
        json!({}),
    )
    .await;
    assert_eq!(expanded["ok"], true, "{expanded}");
    let expanded = expanded["value"]["entries"].as_array().unwrap();
    assert_eq!(expanded.len(), 2);
    assert!(expanded.iter().any(|entry| entry["id"] == id));
    let vietnamese_id = expanded
        .iter()
        .find(|entry| entry["text"] == vietnamese)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let raw = fs::read_to_string(profile.path().join("memories/memories.json")).unwrap();
    assert_eq!(
        command(
            &origin,
            &session,
            &format!("/memories add {}", "ế".repeat(2001))
        )
        .await["kind"],
        "error"
    );
    assert_eq!(
        fs::read_to_string(profile.path().join("memories/memories.json")).unwrap(),
        raw
    );
    assert!(!raw.contains("sk-abcdefghijklmnopqrstuv"));
    assert!(!listed
        .to_string()
        .contains(profile.path().to_str().unwrap()));
    assert_eq!(
        command(&origin, &session, "/memories save off").await["kind"],
        "success"
    );
    assert_eq!(
        command(&origin, &session, "/memories use off").await["kind"],
        "success"
    );
    assert_eq!(
        command(&origin, &session, "/memories add must not save").await,
        json!({"kind":"error","text":"Memory saving is off for this chat."})
    );
    assert_eq!(
        fs::read_to_string(profile.path().join("memories/memories.json")).unwrap(),
        raw
    );
    submit(&origin, &session, "Do not recall memories for this chat.").await;
    let call = next(&mut calls).await;
    assert!(!user_inputs(&call)
        .iter()
        .any(|text| text.starts_with("Local memories")));
    call.answer("Memory use and saving remain off for this chat.")
        .await;
    let recorded = ended(&origin, &session, 1, "completed").await;
    assert!(recorded
        .iter()
        .any(|event| event["type"] == "memory/accepted" && event["data"]["id"] == id));
    assert_eq!(
        recorded
            .iter()
            .filter(|event| event["type"] == "memory/policy")
            .last()
            .unwrap()["data"],
        json!({"useMemories":false,"generateMemories":false})
    );
    assert_eq!(
        rpc(
            &origin,
            "settings.removeMemory",
            "memory-remove",
            json!({"id":id})
        )
        .await["value"],
        json!({"removed":true})
    );
    assert_eq!(
        rpc(
            &origin,
            "settings.removeMemory",
            "memory-remove-again",
            json!({"id":id})
        )
        .await["value"],
        json!({"removed":false})
    );
    assert_eq!(
        rpc(
            &origin,
            "settings.removeMemory",
            "memory-remove-vietnamese",
            json!({"id":vietnamese_id})
        )
        .await["value"],
        json!({"removed":true})
    );
    assert_eq!(
        rpc(
            &origin,
            "settings.listMemories",
            "memory-list-after",
            json!({})
        )
        .await["value"],
        json!({"entries":[]})
    );
    assert_eq!(
        rpc(
            &origin,
            "settings.removeMemory",
            "memory-invalid-id",
            json!({"id":"../../outside"})
        )
        .await["error"]["code"],
        "bad-request"
    );
    stop(child).await;
}

#[tokio::test]
async fn malformed_and_oversized_memory_documents_fail_closed_without_rewriting_or_echoing_them() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, _, _, _) = launch(profile.path(), work.path(), json!({})).await;
    fs::create_dir(profile.path().join("memories")).unwrap();
    let path = profile.path().join("memories/memories.json");
    let entry = json!({"id":"00000000-0000-4000-8000-000000000001","text":"PRIVATE_MEMORY_MUST_NOT_ECHO","createdAt":1,"updatedAt":1});
    for document in [
        json!({"version":2,"entries":[]}).to_string(),
        json!({"version":1,"entries":[entry,entry]}).to_string(),
        json!({"version":1,"entries":[{"id":"opaque","text":"é".repeat(2001),"createdAt":1,"updatedAt":1}]}).to_string(),
        "PRIVATE_MEMORY_MUST_NOT_ECHO".repeat(2000),
    ] {
        private_document(&path,&document);
        for (method,payload) in [("settings.listMemories",json!({})),("settings.removeMemory",json!({"id":"00000000-0000-4000-8000-000000000001"}))] {
            let failed=rpc(&origin,method,"invalid-memory",payload).await;
            assert_eq!(failed["error"]["code"],"internal","{failed}");
            assert!(!failed.to_string().contains("PRIVATE_MEMORY_MUST_NOT_ECHO"));
            assert!(!failed.to_string().contains(profile.path().to_str().unwrap()));
            assert_eq!(fs::read_to_string(&path).unwrap(),document);
        }
    }
    private_document(
        &path,
        &json!({"version":1,"entries":[
        {"id":"00000000-0000-4000-8000-000000000001","text":"Older","createdAt":1,"updatedAt":2},
        {"id":"00000000-0000-4000-8000-000000000002","text":"Newer","createdAt":1,"updatedAt":3}]})
        .to_string(),
    );
    let listed = rpc(&origin, "settings.listMemories", "valid-memory", json!({})).await;
    assert_eq!(
        listed["value"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Newer", "Older"]
    );
    stop(child).await;
}

#[tokio::test]
async fn linked_personalization_documents_cannot_expose_or_overwrite_an_outside_file() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let instruction = outside.path().join("private-instructions");
    fs::write(&instruction, "OUTSIDE_INSTRUCTIONS_MUST_NOT_LEAK").unwrap();
    fs::hard_link(&instruction, profile.path().join("AGENTS.md")).unwrap();
    let memory = outside.path().join("private-memory");
    let document=json!({"version":1,"entries":[{"id":"00000000-0000-4000-8000-000000000001","text":"OUTSIDE_MEMORY_MUST_NOT_LEAK","createdAt":1,"updatedAt":1}]}).to_string();
    fs::write(&memory, &document).unwrap();
    fs::create_dir(profile.path().join("memories")).unwrap();
    fs::hard_link(&memory, profile.path().join("memories/memories.json")).unwrap();
    let (child, origin, session, _, mut calls) =
        launch(profile.path(), work.path(), json!({})).await;
    for (method, payload, code) in [
        (
            "settings.readInstructions",
            json!({}),
            "instructions-rejected",
        ),
        (
            "settings.writeInstructions",
            json!({"content":"must not overwrite"}),
            "instructions-rejected",
        ),
        ("settings.listMemories", json!({}), "internal"),
        (
            "settings.removeMemory",
            json!({"id":"00000000-0000-4000-8000-000000000001"}),
            "internal",
        ),
    ] {
        let rejected = rpc(&origin, method, "linked-personalization", payload).await;
        assert_eq!(rejected["error"]["code"], code, "{rejected}");
        assert!(!rejected.to_string().contains("MUST_NOT_LEAK"));
        assert!(!rejected
            .to_string()
            .contains(outside.path().to_str().unwrap()));
    }
    submit(
        &origin,
        &session,
        "Proceed without unsafe linked instruction files.",
    )
    .await;
    let call = next(&mut calls).await;
    assert!(!call.payload.to_string().contains("MUST_NOT_LEAK"));
    call.answer("Unsafe linked personalization was not loaded.")
        .await;
    let recorded = ended(&origin, &session, 1, "completed").await;
    assert!(!serde_json::to_string(&recorded)
        .unwrap()
        .contains("MUST_NOT_LEAK"));
    assert_eq!(
        fs::read_to_string(&instruction).unwrap(),
        "OUTSIDE_INSTRUCTIONS_MUST_NOT_LEAK"
    );
    assert_eq!(fs::read_to_string(&memory).unwrap(), document);
    stop(child).await;
}
