//! Verify title-purpose controls on real native provider requests.

use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

fn extend_settings(profile: &Path, extra: Value) {
    let path = profile.join("settings.yaml");
    let mut settings: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    settings
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    private_document(&path, &format!("{settings}\n"));
}

fn generic(api: &str, endpoint: &str, efforts: Value) -> Value {
    let base = endpoint
        .strip_suffix("/chat/completions")
        .or_else(|| endpoint.strip_suffix("/messages"))
        .unwrap();
    json!({"api":api,"baseURL":base,"reasoning":"high",
        "retryPolicy":{"mode":"normal","maxRetries":0},
        "models":[{"id":MODEL_ID,"maxTokens":32768,"reasoningEfforts":efforts}]})
}

async fn configured_host(profile: &Path, web: &Path) -> (Child, String) {
    fs::write(
        web.join("index.html"),
        "<title>Title model controls</title>",
    )
    .unwrap();
    let mut command = host_command(profile, web, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove("DEEPSEEK_BASE_URL")
        .env_remove("HYDRA_TITLE_DEEPSEEK_KEY")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

fn auxiliary(call: &ModelCall) -> bool {
    is_title(call)
        || ["system", "instructions"].into_iter().any(|key| {
            call.payload[key]
                .as_str()
                .is_some_and(|text| text.starts_with("Create a concise title"))
        })
}

async fn wire_pair(calls: &mut mpsc::Receiver<ModelCall>) -> (ModelCall, ModelCall) {
    let a = next(calls).await;
    let b = next(calls).await;
    assert_ne!(auxiliary(&a), auxiliary(&b));
    if auxiliary(&a) {
        (b, a)
    } else {
        (a, b)
    }
}

fn title_call(events: &[Value]) -> &Value {
    let calls: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "llm/call-start" && event["data"]["purpose"] == "session-title"
        })
        .collect();
    assert_eq!(calls.len(), 1);
    let call = calls[0];
    let data = &call["data"];
    assert_eq!(data["maxTokens"], 64);
    assert!(data.get("turn").is_none() && data.get("step").is_none());
    assert_eq!(data["tools"], json!([]));
    data
}

async fn accepted(origin: &str, id: &str) -> Vec<Value> {
    wait_events(origin, id, |events| title_rows(events).len() == 2).await
}

async fn anthropic_answer(call: ModelCall, text: &str, output: u64) {
    call.event(json!({"type":"message_start","message":{"id":"title-model-message","type":"message","role":"assistant","content":[],"usage":{"input_tokens":11,"output_tokens":0}}})).await;
    call.event(
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":text}}),
    )
    .await;
    call.event(json!({"type":"content_block_stop","index":0}))
        .await;
    call.event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":output}})).await;
    call.event(json!({"type":"message_stop"})).await;
}

async fn codex_answer(call: ModelCall, text: &str, output: u64) {
    let item = json!({"id":"title-model-message","type":"message","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":text,"annotations":[]}]});
    call.event(json!({"type":"response.output_item.added","output_index":0,"item":{"id":"title-model-message","type":"message","role":"assistant","content":[]}})).await;
    call.event(json!({"type":"response.output_item.done","output_index":0,"item":item}))
        .await;
    call.event(json!({"type":"response.done","response":{"status":"completed","output":[item],"usage":{"input_tokens":11,"output_tokens":output}}})).await;
}

#[tokio::test]
async fn completions_titles_choose_off_then_minimal_instead_of_the_conversation_default() {
    for (efforts, wire, level) in [
        (
            json!({"off":null,"minimal":"minimal","high":"high"}),
            Value::Null,
            "off",
        ),
        (
            json!({"minimal":"minimal","high":"high"}),
            json!("minimal"),
            "minimal",
        ),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), false, json!({}));
        extend_settings(
            profile.path(),
            json!({"llm-pi-ai":{"providers":{"fixture":generic("openai-completions",&endpoint,efforts)}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID}}),
        );
        let (child, origin) = configured_host(profile.path(), web.path()).await;
        let id = "title-reasoning-controls";
        create(&origin, web.path(), id).await;
        let mut mux = socket(&origin, "events.mux").await;
        submit(&origin, id, "Build a project index").await;
        let (main, title) = wire_pair(&mut calls).await;
        assert_eq!(main.payload["reasoning_effort"], "high");
        assert_eq!(main.payload["max_tokens"], 32768);
        assert_eq!(
            title.payload.get("reasoning_effort"),
            if wire.is_null() { None } else { Some(&wire) }
        );
        assert_eq!(title.payload["max_tokens"], 64);
        main.answer("Main conversation remains high.").await;
        ended(&mut mux).await;
        title.answer("Project index title").await;
        let events = accepted(&origin, id).await;
        assert_eq!(title_call(&events)["reasoningEffort"], level);
        let header = &events
            .iter()
            .find(|event| event["type"] == "request/header")
            .unwrap()["data"]["header"];
        assert_eq!(header["config"]["reasoningEffort"], "high");
        assert_eq!(header["adapterDefaults"]["reasoningEffort"], true);
        stop(child).await;
    }
}

#[tokio::test]
async fn high_only_title_models_reject_before_http_without_failing_or_retrying_the_main_chat() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), false, json!({}));
    extend_settings(
        profile.path(),
        json!({"llm-pi-ai":{"providers":{"fixture":generic("openai-completions",&endpoint,json!({"high":"high"}))}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID}}),
    );
    let (mut child, origin) = configured_host(profile.path(), web.path()).await;
    let mut warnings = BufReader::new(child.stderr.take().unwrap()).lines();
    let id = "title-no-low-mode";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "First human input").await;
    let main = next(&mut calls).await;
    assert!(!auxiliary(&main));
    wait_events(&origin, id, |events| {
        events
            .iter()
            .any(|event| event["type"] == "session/title-llm-request")
    })
    .await;
    let warning = timeout(WAIT, warnings.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        warning.contains("UNSUPPORTED_REASONING_EFFORT"),
        "{warning}"
    );
    main.answer("Main reply succeeds.").await;
    ended(&mut mux).await;
    submit(&origin, id, "Later input does not retry the first title").await;
    let main = next(&mut calls).await;
    assert!(!auxiliary(&main));
    main.answer("Continued normally.").await;
    ended(&mut mux).await;
    let events = history_events(&read(&origin, id).await);
    assert_eq!(title_rows(&events).len(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "session/title-llm-request")
            .count(),
        1
    );
    assert!(!events
        .iter()
        .any(|event| event["type"] == "llm/call-start"
            && event["data"]["purpose"] == "session-title"));
    stop(child).await;
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn dedicated_deepseek_titles_disable_thinking_without_changing_main_defaults_or_attribution()
{
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), false, json!({}));
    private_document(
        &profile.path().join(".env"),
        "HYDRA_TITLE_DEEPSEEK_KEY=title-deepseek-fixture\n",
    );
    extend_settings(
        profile.path(),
        json!({"llm-deepseek":{"baseURL":endpoint.strip_suffix("/chat/completions").unwrap(),
        "apiKeyEnv":"HYDRA_TITLE_DEEPSEEK_KEY","models":[],"thinking":"enabled","reasoningEffort":"high","maxTokens":12345,
        "retryPolicy":{"mode":"normal","maxRetries":0}},"agent-default-model":{"provider":"deepseek-official","model":MODEL_ID}}),
    );
    let (child, origin) = configured_host(profile.path(), web.path()).await;
    let id = "deepseek-title-controls";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "Inspect this project").await;
    let (main, title) = wire_pair(&mut calls).await;
    assert_eq!(main.payload["thinking"], json!({"type":"enabled"}));
    assert_eq!(main.payload["reasoning_effort"], "high");
    assert_eq!(main.payload["max_tokens"], 12345);
    assert_eq!(title.payload["thinking"], json!({"type":"disabled"}));
    assert!(title.payload.get("reasoning_effort").is_none());
    assert_eq!(title.payload["max_tokens"], 64);
    assert!(!main.headers.contains_key("x-hydra-harness-compact"));
    assert!(!title.headers.contains_key("x-hydra-harness-compact"));
    assert_eq!(
        main.headers["x-hydra-harness-user-id"],
        title.headers["x-hydra-harness-user-id"]
    );
    assert_eq!(
        main.headers["x-hydra-harness-session-id"],
        title.headers["x-hydra-harness-session-id"]
    );
    main.answer("Main DeepSeek response.").await;
    ended(&mut mux).await;
    title.answer("Native DeepSeek title").await;
    let events = accepted(&origin, id).await;
    assert_eq!(title_call(&events)["reasoningEffort"], "off");
    let request = &events
        .iter()
        .find(|event| event["type"] == "session/title-llm-request")
        .unwrap()["data"];
    assert_eq!(request["maxTokens"], 64);
    assert!(request.get("adapterDefaults").is_none());
    let header = &events
        .iter()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"];
    assert_eq!(header["adapterDefaults"]["maxTokens"], true);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "request/header")
            .count(),
        1
    );
    submit(&origin, id, "Continue the main conversation").await;
    let main = next(&mut calls).await;
    assert!(!auxiliary(&main));
    assert_eq!(main.payload["max_tokens"], 12345);
    assert_eq!(main.payload["thinking"], json!({"type":"enabled"}));
    assert!(!main.payload.to_string().contains("Native DeepSeek title"));
    main.answer("Main defaults retained.").await;
    ended(&mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn anthropic_title_off_and_minimal_use_their_adapter_wire_caps_and_requested_diagnostics() {
    for (efforts, thinking, cap, level) in [
        (json!({"off":null,"high":"high"}), Value::Null, 64, "off"),
        (
            json!({"off":"disabled","high":"high"}),
            json!({"type":"disabled"}),
            64,
            "off",
        ),
        (
            json!({"minimal":"minimal","high":"high"}),
            json!({"type":"enabled","budget_tokens":64}),
            1088,
            "minimal",
        ),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
        configure(profile.path(), false, json!({}));
        extend_settings(
            profile.path(),
            json!({"llm-pi-ai":{"providers":{"fixture":generic("anthropic-messages",&endpoint,efforts)}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID}}),
        );
        let (child, origin) = configured_host(profile.path(), web.path()).await;
        let id = "anthropic-title-controls";
        create(&origin, web.path(), id).await;
        let mut mux = socket(&origin, "events.mux").await;
        submit(&origin, id, "Explain the repository").await;
        let (main, title) = wire_pair(&mut calls).await;
        assert_eq!(
            main.payload["thinking"],
            json!({"type":"enabled","budget_tokens":16384})
        );
        assert_eq!(main.payload["max_tokens"], 32768);
        assert_eq!(
            title.payload.get("thinking"),
            if thinking.is_null() {
                None
            } else {
                Some(&thinking)
            }
        );
        assert_eq!(title.payload["max_tokens"], cap);
        assert_eq!(title.payload["system"], TITLE_SYSTEM);
        assert_eq!(title.payload["tools"], json!([]));
        anthropic_answer(main, "Main Anthropic reply.", 3).await;
        ended(&mut mux).await;
        anthropic_answer(title, "Anthropic title", 99).await;
        let events = accepted(&origin, id).await;
        assert_eq!(title_call(&events)["reasoningEffort"], level);
        assert_eq!(
            read(&origin, id).await["value"]["projections"]["values"]["tokenUsage"],
            json!({"uncachedInputTokens":11,"outputTokens":3,"cacheReadTokens":0,"cacheWriteTokens":0})
        );
        stop(child).await;
    }
}

#[tokio::test]
async fn codex_title_off_is_explicit_and_omits_the_unsupported_wire_output_cap() {
    const CODEX_MODEL: &str = "gpt-5.4-mini";
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[CODEX_MODEL], "/codex/responses").await;
    configure(profile.path(), false, json!({}));
    let issuer = "http://127.0.0.1:1";
    let access=format!("e30.{}.fixture",URL_SAFE_NO_PAD.encode(json!({"sub":"title-user","email":"title@fixture.invalid",
        "https://api.openai.com/auth":{"chatgpt_account_id":"workspace","chatgpt_user_id":"title-user"}}).to_string()));
    private_document(&profile.path().join(".credentials.yaml"),&json!({"version":1,"refs":{},"records":{
        "llm-account-auth/chatgpt":{"kind":"grant","payload":{"version":1,"accounts":[{"id":"workspace:title-user","label":"Title fixture","credential":{
            "type":"oauth","access":access,"refresh":"fixture-refresh","expires":9000000000000u64,"accountId":"workspace",
            "hydraNativeAuth":{"issuerURL":issuer,"usageURL":format!("{issuer}/wham"),"clientId":"app_EMoamEEZ73f0CkXaXp7hrann"}}}]}}}}).to_string());
    extend_settings(
        profile.path(),
        json!({"llm-account-auth":{"providers":{"chatgpt":{
        "endpoint":endpoint.strip_suffix("/codex/responses").unwrap(),"transport":"sse","reasoning":"high",
        "retryPolicy":{"mode":"normal","maxRetries":0},"models":[{"id":CODEX_MODEL,"maxTokens":32768}]}}},
        "authorization":{"chatgpt":{"issuerURL":issuer,"usageURL":format!("{issuer}/wham")}},
        "agent-default-model":{"provider":"chatgpt","model":CODEX_MODEL}}),
    );
    let credentials = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let (child, origin) = configured_host(profile.path(), web.path()).await;
    let id = "codex-title-controls";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "Summarize the repository").await;
    let (main, title) = wire_pair(&mut calls).await;
    assert_eq!(
        main.payload["reasoning"],
        json!({"effort":"high","summary":"auto"})
    );
    assert_eq!(
        title.payload["reasoning"],
        json!({"effort":"none","summary":"off"})
    );
    assert!(main.payload.get("max_output_tokens").is_none());
    assert!(title.payload.get("max_output_tokens").is_none());
    assert!(title.payload.get("tools").is_none());
    assert_eq!(title.payload["instructions"], TITLE_SYSTEM);
    codex_answer(main, "Main Codex reply.", 3).await;
    ended(&mut mux).await;
    codex_answer(title, "Codex title", 99).await;
    let events = accepted(&origin, id).await;
    assert_eq!(title_call(&events)["reasoningEffort"], "off");
    assert_eq!(
        read(&origin, id).await["value"]["projections"]["values"]["tokenUsage"],
        json!({"uncachedInputTokens":11,"outputTokens":3,"cacheReadTokens":0,"cacheWriteTokens":0})
    );
    stop(child).await;
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        credentials
    );
}

#[tokio::test]
async fn an_explicit_title_route_uses_its_own_provider_and_records_that_exact_route() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (main_endpoint, mut main_calls) = start_model().await;
    let (title_endpoint, mut title_calls) = start_model().await;
    configure(
        profile.path(),
        false,
        json!({"provider":"title-fixture","model":MODEL_ID}),
    );
    let provider = |endpoint: &str| {
        generic(
            "openai-completions",
            endpoint,
            json!({"off":null,"high":"high"}),
        )
    };
    extend_settings(
        profile.path(),
        json!({"llm-pi-ai":{"providers":{"main-fixture":provider(&main_endpoint),"title-fixture":provider(&title_endpoint)}},
        "agent-default-model":{"provider":"main-fixture","model":MODEL_ID}}),
    );
    let (child, origin) = configured_host(profile.path(), web.path()).await;
    let id = "title-route-override";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "Inspect this code").await;
    let main = next(&mut main_calls).await;
    let title = next(&mut title_calls).await;
    assert!(!auxiliary(&main));
    assert!(auxiliary(&title));
    assert_eq!(title.payload["max_tokens"], 64);
    main.answer("Main route response.").await;
    ended(&mut mux).await;
    title.answer("Independent provider title").await;
    let events = accepted(&origin, id).await;
    let route = json!({"provider":"title-fixture","model":MODEL_ID});
    assert_eq!(
        events
            .iter()
            .find(|event| event["type"] == "session/title-llm-request")
            .unwrap()["data"]["route"],
        route
    );
    assert_eq!(title_rows(&events)[1]["data"]["source"]["model"], route);
    assert_eq!(title_call(&events)["provider"], "title-fixture");
    assert!(main_calls.try_recv().is_err() && title_calls.try_recv().is_err());
    stop(child).await;
}
