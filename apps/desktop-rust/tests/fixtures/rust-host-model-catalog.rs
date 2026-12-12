//! Exercise embedded provider metadata, live settings and wire controls without Node.

use super::*;

const KEY: &str = "HYDRA_CATALOG_FIXTURE_KEY";
const FLASH: &str = "deepseek-v4-flash";

fn seed(profile: &Path, provider: &Value, model: &str) {
    private_document(&profile.join(".env"), &format!("{KEY}=fixture-key\n"));
    private_document(
        &profile.join("settings.yaml"),
        &json!({"llm-pi-ai":{"providers":{"deepseek":provider}},
        "agent-default-model":{"provider":"deepseek","model":model}})
        .to_string(),
    );
    fixture_title_composition(profile);
}

fn command(profile: &Path, cwd: &Path) -> Command {
    let mut command = headless(profile, cwd, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env(KEY, "fixture-key");
    command
}

async fn web(profile: &Path, frontend: &Path) -> (Child, String) {
    let mut command = host_command(profile, frontend, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
        .env(KEY, "fixture-key");
    start_command(command).await
}

#[tokio::test]
async fn native_headless_inherits_installed_models_and_replays_deepseek_reasoning() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[FLASH]).await;
    let provider = json!({"baseURL":endpoint,"apiKeyEnv":KEY,"reasoning":"high","modelOverrides":{FLASH:{"name":"Local Flash","maxTokens":4096}}});
    seed(profile.path(), &provider, FLASH);
    let child = command(profile.path(), project.path())
        .arg("write the note")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(first.authorization.as_deref(), Some("Bearer fixture-key"));
    assert_eq!(first.payload["model"], FLASH);
    assert_eq!(first.payload["max_tokens"], 4096);
    assert_eq!(first.payload["thinking"], json!({"type":"enabled"}));
    assert_eq!(first.payload["reasoning_effort"], "high");
    assert!(first.payload.get("store").is_none());
    first
        .event(json!({"choices":[{"delta":{"reasoning_content":"A durable thought."}}]}))
        .await;
    mcp::tool_call(
        &first,
        "catalog-note",
        "write",
        json!({"file_path":"catalog.txt","content":"catalog works"}),
    )
    .await;
    let second = next_call(&mut calls).await;
    let assistant = second.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "assistant")
        .unwrap()
        .clone();
    assert_eq!(assistant["reasoning_content"], "A durable thought.");
    assert_eq!(
        fs::read_to_string(project.path().join("catalog.txt")).unwrap(),
        "catalog works"
    );
    second
        .event(json!({"choices":[{"delta":{"content":"Catalog configured."}}]}))
        .await;
    second.finish().await;
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"Catalog configured.\n");
    let events = saved_events(profile.path(), &endpoint).await;
    let header = &events
        .iter()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"];
    let rows = json!({"config":header["config"],"defaultReasoning":header["adapterDefaults"]["reasoningEffort"],
        "reasoning":assistant["reasoning_content"],"output":String::from_utf8(output.stdout).unwrap(),
        "toolResults":events.iter().filter(|event|event["type"] == "tool/result").count()});
    assert_eq!(
        rows,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-installed-catalog.json"))
            .unwrap()
    );
    // Reopen the actual chat through stdio; no replacement model catalog or Node package tree is supplied.
    let session = saved_session(profile.path(), &endpoint).await.0;
    let mut peer = super::super::jsonrpc::Peer::configured("jsonrpc", profile.path());
    peer.send(1, "initialize", json!({"cwd":project.path()}))
        .await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(
        2,
        "session/prompt",
        json!({"sessionId":session,"contentBlocks":[{"type":"text","text":"continue"}]}),
    )
    .await;
    let resumed = next_call(&mut calls).await;
    assert!(resumed.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["reasoning_content"] == "A durable thought."));
    resumed
        .event(json!({"choices":[{"delta":{"content":"Continued."}}]}))
        .await;
    resumed.finish().await;
    loop {
        let frame = peer.frame().await;
        assert!(frame.get("error").is_none(), "{frame}");
        if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
            break;
        }
    }
    peer.eof().await;
}

#[tokio::test]
async fn native_installed_catalog_overrides_validate_and_preserve_unedited_models() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Catalog fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[FLASH]).await;
    let provider = json!({"baseURL":endpoint,"apiKeyEnv":KEY,"models":[],"modelOverrides":{FLASH:{"name":"Edited Flash","reasoningEfforts":false}}});
    seed(profile.path(), &provider, FLASH);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let catalog = rpc(&origin, "llm.models", "catalog", json!({})).await;
    assert_eq!(catalog["value"]["failures"], json!([]), "{catalog}");
    let models = model_group(&catalog, "deepseek")["models"]
        .as_array()
        .unwrap();
    assert_eq!(models.len(), 2);
    let flash = models.iter().find(|model| model["id"] == FLASH).unwrap();
    assert_eq!(flash["name"], "Edited Flash");
    assert!(flash.get("reasoning").is_none());
    let pro = models
        .iter()
        .find(|model| model["id"] == "deepseek-v4-pro")
        .unwrap();
    assert_eq!(
        pro["reasoning"]["efforts"],
        json!([{"id":"off","name":"Off"},{"id":"high","name":"High"},{"id":"max","name":"Max"}])
    );
    let described = rpc(&origin, "settings.describe", "describe", json!({})).await;
    let revision = described["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap()["revision"]
        .clone();
    let before = fs::read(profile.path().join("settings.yaml")).unwrap();
    for invalid in [
        json!({"modelOverrides":{"missing":{"name":"typo"}}}),
        json!({"modelOverrides":{FLASH:{"id":"renamed"}}}),
        json!({"models":[{"id":FLASH}],"modelOverrides":{FLASH:{}}}),
        json!({"modelOverrides":{FLASH:{"maxTokens":0}}}),
        json!({"modelOverrides":{FLASH:{"outputCapacity":100}}}),
        json!({"defaultContextWindow":0}),
        json!({"defaultMaxTokens":9007199254740992u64}),
        json!({"compat":{"supportsStore":null}}),
        json!({"compat":{"maxTokensField":"unknown"}}),
        json!({"compat":{"thinkingFormat":"unimplemented"}}),
        json!({"api":"unimplemented"}),
    ] {
        let mut candidate = json!({"baseURL":endpoint,"apiKeyEnv":KEY});
        candidate
            .as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        let result = rpc(&origin,"settings.mutate","refuse",json!({"ns":"llm-pi-ai","expectedRevision":revision,"ops":[{"op":"set","path":["providers","deepseek"],"value":candidate}]})).await;
        assert_eq!(result["error"]["code"], "settings-rejected", "{result}");
        assert_eq!(
            fs::read(profile.path().join("settings.yaml")).unwrap(),
            before
        );
    }
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn native_headless_keeps_capabilities_out_of_optional_request_caps() {
    let project = tempfile::tempdir().unwrap();
    const CASES: &[(&str, &[&str], &str, &str, Option<u64>)] = &[
        (
            "deepseek",
            &[FLASH],
            "openai-completions",
            "/v1/chat/completions",
            None,
        ),
        (
            "openai",
            &["gpt-4.1"],
            "openai-responses",
            "/v1/responses",
            None,
        ),
        (
            "anthropic",
            &["claude-sonnet-4-5"],
            "anthropic-messages",
            "/v1/messages",
            Some(64000),
        ),
    ];
    for &(provider, models, api, path, cap) in CASES {
        let model = models[0];
        let profile = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(models, path).await;
        private_document(&profile.path().join("settings.yaml"),&json!({"llm-pi-ai":{"providers":{provider:{"baseURL":endpoint,"apiKeyEnv":KEY,"models":[{"id":model}]}}},"agent-default-model":{"provider":provider,"model":model}}).to_string());
        let child = command(profile.path(), project.path())
            .arg("read catalog defaults")
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        let field = if api == "openai-responses" {
            "max_output_tokens"
        } else {
            "max_tokens"
        };
        assert_eq!(
            call.payload.get(field).and_then(Value::as_u64),
            cap,
            "{}",
            call.payload
        );
        super::reasoning::reply(&call, api).await;
        drop(call);
        assert_eq!(finish(child).await.status.code(), Some(0));
    }
}

#[tokio::test]
async fn native_protocol_applies_completions_controls_to_real_tool_history() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("note.txt"), "note content").unwrap();
    let frontend = tempfile::tempdir().unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Completions fixture</title>",
    )
    .unwrap();
    let mut rows = Vec::new();
    for as_text in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        private_document(&profile.path().join("settings.yaml"),&json!({
            "tools":{"mode":"both"},
            "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,"reasoning":"high",
                "compat":{"supportsStore":true,"supportsDeveloperRole":true,"supportsReasoningEffort":false,
                    "supportsUsageInStreaming":true,"maxTokensField":"max_completion_tokens","requiresToolResultName":true,
                    "requiresAssistantAfterToolResult":true,"requiresThinkingAsText":as_text,"requiresReasoningContentOnAssistantMessages":true},
                "models":[{"id":MODEL_ID,"maxTokens":2048,"input":["text","image"],"reasoningEfforts":{"high":"high"},
                    "compat":{"supportsStore":!as_text,"supportsDeveloperRole":!as_text}}]}}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID}}).to_string());
        let (child, origin) = web(profile.path(), frontend.path()).await;
        let registration = rpc(
            &origin,
            "workspace.create",
            "project",
            json!({"path":project.path()}),
        )
        .await;
        assert_eq!(registration["ok"], true, "{registration}");
        let workspace = &registration["value"]["workspace"]["workspaceId"];
        let created = rpc(
            &origin,
            "session.create",
            "create",
            json!({"workspaceId":workspace}),
        )
        .await;
        assert_eq!(created["ok"], true, "{created}");
        let session = created["value"]["sessionId"].as_str().unwrap();
        assert_eq!(rpc(&origin,"session.prompt","first",json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":"read the note"}]})).await["ok"],true);
        let first = next_call(&mut calls).await;
        assert!(first.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "read"));
        assert_eq!(
            first.payload.get("store"),
            (!as_text).then_some(&Value::Bool(false))
        );
        assert_eq!(first.payload["max_completion_tokens"], 2048);
        assert!(first.payload.get("max_tokens").is_none());
        assert!(first.payload.get("reasoning_effort").is_none());
        assert_eq!(
            first.payload["stream_options"],
            json!({"include_usage":true})
        );
        first
            .event(json!({"choices":[{"delta":{"reasoning_content":"Inspect the note."}}]}))
            .await;
        // Steering supplies next-step input; SDK queue submissions wait for a new turn.
        assert_eq!(rpc(&origin,"session.prompt","steer",json!({"sessionId":session,"mode":"steer","content":[{"type":"text","text":"also describe the note"}]})).await["ok"],true);
        mcp::tool_call(&first, "read-note", "read", json!({"file_path":"note.txt"})).await;
        let second = next_call(&mut calls).await;
        let messages = responses::without_time_context(&second.payload["messages"]);
        assert_eq!(messages[2], responses::working_directory_message(project.path()));
        let assistant = messages
            .iter()
            .find(|message| message.get("tool_calls").is_some())
            .unwrap();
        assert_eq!(
            assistant["reasoning_content"],
            if as_text { "" } else { "Inspect the note." }
        );
        if as_text {
            assert_eq!(assistant["content"], "Inspect the note.");
        }
        let result = messages
            .iter()
            .find(|message| message["role"] == "tool")
            .unwrap();
        assert_eq!(result["name"], "read");
        assert!(
            result["content"].as_str().unwrap().contains("note content"),
            "{result}"
        );
        let roles: Vec<_> = messages
            .iter()
            .map(|message| message["role"].clone())
            .collect();
        assert_eq!(roles[0], if as_text { "system" } else { "developer" });
        assert_eq!(
            &roles[roles.len() - 3..],
            &[json!("tool"), json!("assistant"), json!("user")]
        );
        assert_eq!(messages[messages.len() - 2]["content"], "Done.");
        rows.push(json!({"asText":as_text,"store":first.payload.get("store"),"cap":first.payload["max_completion_tokens"],
            "usage":first.payload["stream_options"],"reasoningParameter":first.payload.get("reasoning_effort"),
            "roles":roles,"thinkingText":assistant["content"],"reasoningContent":assistant["reasoning_content"],
            "toolName":result["name"],"insertedAssistant":messages[messages.len()-2]["content"]}));
        second
            .event(json!({"choices":[{"delta":{"content":"Note inspected."}}]}))
            .await;
        second.finish().await;
        let events = timeout(WAIT, async {
            loop {
                let events = history_events(
                    &rpc(
                        &origin,
                        "session.history",
                        "history",
                        json!({"sessionId":session}),
                    )
                    .await,
                );
                if events
                    .last()
                    .is_some_and(|event| event["type"] == "turn/end")
                {
                    break events;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let answer = events
            .iter()
            .rev()
            .find(|event| event["type"] == "assistant/message")
            .unwrap();
        assert_eq!(
            answer["data"]["message"]["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|part| part["type"] == "text")
                .map(|part| part["text"].as_str().unwrap())
                .collect::<String>(),
            "Note inspected."
        );
        stop(child).await;
    }
    assert_eq!(
        json!(rows),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-completions-compat.json"))
            .unwrap()
    );
}

#[tokio::test]
async fn native_sdk_bounds_an_explicit_cap_by_model_capacity() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    private_document(&profile.path().join("settings.yaml"),&json!({"llm-pi-ai":{"providers":{"fixture":{
        "api":"openai-completions","baseURL":endpoint,"defaultContextWindow":8192,"defaultMaxTokens":4096,
        "models":[{"id":MODEL_ID}]}}},"agent-default-model":{"provider":"fixture","model":MODEL_ID}}).to_string());
    let mut peer = super::super::jsonrpc::Peer::configured("jsonrpc", profile.path());
    peer.send(
        1,
        "initialize",
        json!({"cwd":project.path(),"maxTokens":10000}),
    )
    .await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(2,"session/prompt",json!({"sessionId":"capacity-fixture","contentBlocks":[{"type":"text","text":"check capacity"}]})).await;
    let call = next_call(&mut calls).await;
    assert_eq!(call.payload["max_tokens"], 4096);
    super::reasoning::reply(&call, "openai-completions").await;
    drop(call);
    loop {
        let frame = peer.frame().await;
        assert!(frame.get("error").is_none(), "{frame}");
        if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
            break;
        }
    }
    peer.eof().await;
}
