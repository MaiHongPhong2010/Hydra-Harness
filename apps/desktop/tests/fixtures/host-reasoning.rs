//! Resolve configured reasoning through native CLI, settings, transcript and stdio paths.

use super::super::jsonrpc::Peer;
use super::*;

fn provider(api: &str, endpoint: &str) -> Value {
    json!({"api":api,"baseURL":endpoint,"models":[{"id":MODEL_ID,"maxTokens":32768,
        "reasoningEfforts":{"off":null,"low":"low","high":"high","max":"max"}}]})
}

fn seed(profile: &Path, provider: &Value, selected: Option<&str>) {
    let mut selection = json!({"provider":"fixture","model":MODEL_ID});
    if let Some(effort) = selected {
        selection["reasoningEffort"] = json!(effort);
    }
    private_document(
        &profile.join("settings.yaml"),
        &json!({"llm-pi-ai":{"providers":{"fixture":provider}},"agent-default-model":selection})
            .to_string(),
    );
    fixture_title_composition(profile);
}

fn command(profile: &Path, cwd: &Path) -> Command {
    let mut command = headless(profile, cwd, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}

async fn web(profile: &Path, frontend: &Path) -> (Child, String) {
    let mut command = host_command(profile, frontend, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

pub(super) async fn reply(call: &ModelCall, api: &str) {
    match api {
        "openai-completions" => {
            call.event(json!({"choices":[{"delta":{"content":"Reasoning configured."}}]}))
                .await;
            call.send("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await;
        }
        "openai-responses" => {
            let item = json!({"id":"msg_reasoning","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Reasoning configured.","annotations":[]}]});
            call.event(json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg_reasoning","type":"message","role":"assistant","content":[]}})).await;
            call.event(json!({"type":"response.output_item.done","output_index":0,"item":item}))
                .await;
            call.event(json!({"type":"response.completed","response":{"status":"completed","output":[item]}})).await;
        }
        "anthropic-messages" => {
            call.event(json!({"type":"message_start","message":{"id":"msg_reasoning","type":"message","role":"assistant","content":[]}})).await;
            call.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Reasoning configured."}})).await;
            call.event(json!({"type":"content_block_stop","index":0}))
                .await;
            call.event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}))
                .await;
            call.event(json!({"type":"message_stop"})).await;
        }
        _ => unreachable!(),
    }
}

fn controls(call: &ModelCall) -> Value {
    let mut parameters = serde_json::Map::new();
    for field in ["reasoning_effort", "reasoning", "thinking", "output_config"] {
        if let Some(value) = call.payload.get(field) {
            parameters.insert(field.into(), value.clone());
        }
    }
    json!(parameters)
}

async fn completed(origin: &str, session: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let history = rpc(
                origin,
                "session.history",
                "history",
                json!({"sessionId":session}),
            )
            .await;
            let events = history_events(&history);
            if events
                .last()
                .is_some_and(|event| event["type"] == "turn/end")
            {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn send_prompt(origin: &str, session: &str, request: &str) {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            request,
            json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":request}]})
        )
        .await["ok"],
        true
    );
}

async fn mutate(origin: &str, provider: &Value) -> Value {
    let describe = rpc(origin, "settings.describe", "describe", json!({})).await;
    let namespace = describe["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap();
    rpc(
        origin,
        "settings.mutate",
        "update",
        json!({"ns":"llm-pi-ai","expectedRevision":namespace["revision"],"ops":[
            {"op":"set","path":["providers","fixture"],"value":provider}
        ]}),
    )
    .await
}

#[tokio::test]
async fn native_headless_resolves_reasoning_parameters_and_records_their_origin() {
    let work = tempfile::tempdir().unwrap();
    let mut rows = Vec::new();
    for (api, path, mode, selected) in [
        ("openai-completions", "/v1/chat/completions", "mapped", None),
        ("openai-responses", "/v1/responses", "mapped", Some("max")),
        ("anthropic-messages", "/v1/messages", "adaptive", None),
        ("anthropic-messages", "/v1/messages", "budget", None),
        (
            "openai-completions",
            "/v1/chat/completions",
            "off",
            Some("off"),
        ),
        ("openai-responses", "/v1/responses", "off-wire", Some("off")),
        (
            "openai-responses",
            "/v1/responses",
            "provider-default",
            None,
        ),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], path).await;
        let mut config = provider(api, &endpoint);
        config["reasoning"] = json!(if mode == "budget" { "low" } else { "high" });
        if mode == "mapped" {
            config["models"][0]["reasoningEfforts"]["high"] = json!("mapped-high");
            config["models"][0]["reasoningEfforts"]["max"] = json!("ultra");
        } else if mode == "adaptive" {
            config["compat"] = json!({"forceAdaptiveThinking":true});
        } else if mode == "budget" {
            config["thinkingBudgets"] = json!({"low":1500,"high":3000});
            config["models"][0]["maxTokens"] = json!(4096);
        } else if mode == "off-wire" {
            config["models"][0]["reasoningEfforts"]["off"] = json!("none");
        } else if mode == "provider-default" {
            config.as_object_mut().unwrap().remove("reasoning");
        }
        seed(profile.path(), &config, selected);
        let child = command(profile.path(), work.path())
            .arg("reason about this")
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        let parameters = controls(&call);
        reply(&call, api).await;
        drop(call);
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        assert_eq!(output.stdout, b"Reasoning configured.\n");
        let events = saved_events(profile.path(), &endpoint).await;
        let header = &events
            .iter()
            .find(|event| event["type"] == "request/header")
            .unwrap()["data"]["header"];
        if header["config"].get("reasoningEffort").is_some() {
            assert_eq!(
                header["config"]["nativeReasoning"]["parameters"],
                parameters
            );
            assert_eq!(header["config"]["nativeReasoning"]["api"], api);
        } else {
            assert!(header["config"].get("nativeReasoning").is_none());
            assert_eq!(parameters, json!({}));
        }
        rows.push(json!([
            mode,
            api,
            header["config"]["reasoningEffort"],
            parameters,
            header["adapterDefaults"]["reasoningEffort"] == true
        ]));
    }
    assert_eq!(
        json!(rows),
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-reasoning-parameters.json"
        ))
        .unwrap()
    );
}

#[tokio::test]
async fn native_reasoning_changes_log_wire_values_and_restore_defaults_without_pinning_them() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Reasoning protocol fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut config = provider("openai-completions", &endpoint);
    config["reasoning"] = json!("low");
    config["models"][0]["reasoningEfforts"]["high"] = json!("wire-first");
    seed(profile.path(), &config, None);
    let (child, origin) = web(profile.path(), work.path()).await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":work.path()}),
    )
    .await;
    let session = created["value"]["sessionId"].as_str().unwrap().to_owned();
    let directory = rpc(
        &origin,
        "session.models",
        "directory",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(
        model_group(&directory, "fixture")["models"][0]["reasoning"],
        json!({"efforts":[
        {"id":"off","name":"Off"},{"id":"low","name":"Low"},{"id":"high","name":"High"},{"id":"max","name":"Max"}
    ],"defaultEffort":"low"})
    );
    let selection = |effort: Option<&str>| {
        let mut value = json!({"sessionId":session,"provider":"fixture","model":MODEL_ID});
        if let Some(effort) = effort {
            value["reasoningEffort"] = json!(effort);
        }
        value
    };
    let before = fs::read(profile.path().join("settings.yaml")).unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "unsupported",
            selection(Some("minimal"))
        )
        .await["error"]["code"],
        "model-unavailable"
    );
    assert_eq!(
        fs::read(profile.path().join("settings.yaml")).unwrap(),
        before
    );
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "choose",
            selection(Some("high"))
        )
        .await["ok"],
        true
    );
    send_prompt(&origin, &session, "first").await;
    let first = next_call(&mut calls).await;
    assert_eq!(controls(&first), json!({"reasoning_effort":"wire-first"}));
    config["models"][0]["reasoningEfforts"]["high"] = json!("wire-second");
    assert_eq!(mutate(&origin, &config).await["ok"], true);
    mcp::tool_call(&first, "todo_reasoning", "todo_write", json!({"todos":[]})).await;
    drop(first);
    let next = next_call(&mut calls).await;
    assert_eq!(controls(&next), json!({"reasoning_effort":"wire-second"}));
    reply(&next, "openai-completions").await;
    drop(next);
    completed(&origin, &session).await;
    stop(child).await;

    config["reasoning"] = json!("max");
    seed(profile.path(), &config, Some("high"));
    let (child, origin) = web(profile.path(), work.path()).await;
    let current = rpc(
        &origin,
        "session.models",
        "explicit",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(current["value"]["current"]["reasoningEffort"], "high");
    assert_eq!(
        rpc(&origin, "session.selectModel", "reset", selection(None)).await["ok"],
        true
    );
    send_prompt(&origin, &session, "default-max").await;
    let call = next_call(&mut calls).await;
    assert_eq!(controls(&call), json!({"reasoning_effort":"max"}));
    reply(&call, "openai-completions").await;
    drop(call);
    completed(&origin, &session).await;
    stop(child).await;

    config["reasoning"] = json!("low");
    seed(profile.path(), &config, None);
    let (child, origin) = web(profile.path(), work.path()).await;
    let current = rpc(
        &origin,
        "session.models",
        "inherited",
        json!({"sessionId":session}),
    )
    .await;
    assert!(current["value"]["current"].get("reasoningEffort").is_none());
    send_prompt(&origin, &session, "default-low").await;
    let call = next_call(&mut calls).await;
    assert_eq!(controls(&call), json!({"reasoning_effort":"low"}));
    reply(&call, "openai-completions").await;
    drop(call);
    let events = completed(&origin, &session).await;
    stop(child).await;
    let headers: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "request/header")
        .map(|event| {
            let header = &event["data"]["header"];
            json!([
                event["data"]["reason"],
                header["config"]["reasoningEffort"],
                header["config"]["nativeReasoning"]["parameters"],
                header["adapterDefaults"]["reasoningEffort"] == true
            ])
        })
        .collect();
    assert_eq!(
        json!(headers),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-reasoning-selection.json"))
            .unwrap()
    );
}

fn node<'a>(schema: &'a Value, reference: &Value) -> &'a Value {
    &schema["refs"][reference.to_string()]
}

#[tokio::test]
async fn native_reasoning_schema_and_validation_match_explicit_provider_capabilities() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Reasoning schema fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let config = provider("openai-completions", &endpoint);
    seed(profile.path(), &config, None);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let described = rpc(&origin, "settings.describe", "schema", json!({})).await;
    let namespace = described["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap();
    let schema = &namespace["schema"];
    let root = node(schema, &schema["uid"]);
    let providers = node(schema, &root["dict"]["providers"]);
    let provider_schema = node(schema, &providers["inner"]);
    let api = node(schema, &provider_schema["dict"]["api"]);
    assert_eq!(
        api["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reference| node(schema, reference)["value"].clone())
            .collect::<Vec<_>>(),
        json!([
            "openai-completions",
            "openai-responses",
            "anthropic-messages",
            "google-generative-ai"
        ])
        .as_array()
        .unwrap()
        .clone()
    );
    let models = node(schema, &provider_schema["dict"]["models"]);
    let model_schema = node(schema, &models["inner"]);
    let efforts = node(schema, &model_schema["dict"]["reasoningEfforts"]);
    assert_eq!(node(schema, &efforts["list"][0])["value"], false);
    let map = node(schema, &efforts["list"][1]);
    let key = node(schema, &map["sKey"]);
    assert_eq!(key["list"].as_array().unwrap().len(), 7);

    let before = fs::read(profile.path().join("settings.yaml")).unwrap();
    for invalid in [
        json!(true),
        json!({}),
        Value::Null,
        json!([]),
        json!({"off":null}),
        json!({"high":null}),
        json!({"high":""}),
        json!({"extreme":"extreme"}),
    ] {
        let mut candidate = config.clone();
        candidate["models"][0]["reasoningEfforts"] = invalid;
        assert_eq!(
            mutate(&origin, &candidate).await["error"]["code"],
            "settings-rejected"
        );
        assert_eq!(
            fs::read(profile.path().join("settings.yaml")).unwrap(),
            before
        );
    }
    for (field, value) in [
        ("maxTokens", json!(9007199254740992u64)),
        ("contextWindow", json!(9007199254740992u64)),
        ("maxTokens", json!(1.5)),
    ] {
        let mut candidate = config.clone();
        candidate["models"][0][field] = value;
        assert_eq!(
            mutate(&origin, &candidate).await["error"]["code"],
            "settings-rejected"
        );
    }
    let mut candidate = config.clone();
    candidate["compat"] = json!({"forceAdaptiveThinking":true});
    assert_eq!(
        mutate(&origin, &candidate).await["error"]["code"],
        "settings-rejected"
    );
    candidate = config.clone();
    candidate["thinkingBudgets"] = json!({"low":2048});
    assert_eq!(
        mutate(&origin, &candidate).await["error"]["code"],
        "settings-rejected"
    );
    assert!(calls.try_recv().is_err());

    let mut manual = provider("anthropic-messages", &endpoint);
    manual["thinkingBudgets"] = json!({"low":1500,"high":3000});
    manual["models"][0]["maxTokens"] = json!(4096);
    let mut empty_invalid = manual.clone();
    empty_invalid["models"] = json!([]);
    empty_invalid["thinkingBudgets"]["low"] = json!(1023);
    assert_eq!(
        mutate(&origin, &empty_invalid).await["error"]["code"],
        "settings-rejected"
    );
    for budget in [json!(1023), json!(1500.5), Value::Null, json!(-1)] {
        let mut candidate = manual.clone();
        candidate["thinkingBudgets"]["low"] = budget;
        assert_eq!(
            mutate(&origin, &candidate).await["error"]["code"],
            "settings-rejected"
        );
    }
    for (field, value) in [("low", json!("renamed")), ("off", json!("none"))] {
        let mut candidate = manual.clone();
        candidate["models"][0]["reasoningEfforts"][field] = value;
        assert_eq!(
            mutate(&origin, &candidate).await["error"]["code"],
            "settings-rejected"
        );
    }
    let mut too_small = manual.clone();
    too_small["models"][0]["maxTokens"] = json!(1500);
    assert_eq!(
        mutate(&origin, &too_small).await["error"]["code"],
        "settings-rejected"
    );
    let mut adaptive = manual.clone();
    adaptive["compat"] = json!({"forceAdaptiveThinking":false});
    adaptive["models"][0]["compat"] = json!({"forceAdaptiveThinking":true});
    adaptive["models"][0]["maxTokens"] = json!(256);
    assert_eq!(mutate(&origin, &adaptive).await["ok"], true);
    adaptive["compat"] = json!({"forceAdaptiveThinking":true});
    adaptive["models"][0]["compat"] = json!({"forceAdaptiveThinking":false});
    assert_eq!(
        mutate(&origin, &adaptive).await["error"]["code"],
        "settings-rejected"
    );

    let mut invalid_default = config.clone();
    invalid_default["reasoning"] = json!("minimal");
    assert_eq!(mutate(&origin, &invalid_default).await["ok"], true);
    let catalog = rpc(&origin, "llm.models", "catalog", json!({})).await;
    assert!(catalog["value"]["failures"].as_array().unwrap().is_empty());
    assert!(model_group(&catalog, "fixture")["models"][0]["reasoning"]
        .get("defaultEffort")
        .is_none());
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":frontend.path()}),
    )
    .await;
    let session = &created["value"]["sessionId"];
    let refused = rpc(&origin,"session.prompt","bad-default",json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":"must not dispatch"}]})).await;
    assert_eq!(refused["error"]["code"], "model-unavailable");
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn native_thinking_budget_respects_the_effective_sdk_output_cap() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
    let mut config = provider("anthropic-messages", &endpoint);
    config["reasoning"] = json!("low");
    config["models"][0]["reasoningEfforts"] = json!({"off":null,"low":"low","high":"high"});
    config["models"][0]["maxTokens"] = json!(4096);
    config["thinkingBudgets"] = json!({"low":1500,"high":3000});
    seed(profile.path(), &config, None);
    let session = "native-budget-cap";
    for (cap, expected) in [(1400, "error"), (2000, "completed")] {
        let mut peer = Peer::configured("jsonrpc", profile.path());
        peer.send(1, "initialize", json!({"cwd":work.path(),"maxTokens":cap}))
            .await;
        assert!(peer.frame().await.get("error").is_none());
        peer.send(
            2,
            "session/prompt",
            json!({"sessionId":session,"contentBlocks":[{"type":"text","text":"continue"}]}),
        )
        .await;
        if expected == "completed" {
            let call = next_call(&mut calls).await;
            assert_eq!(call.payload["max_tokens"], cap);
            assert_eq!(
                controls(&call),
                json!({"thinking":{"type":"enabled","budget_tokens":1500}})
            );
            reply(&call, "anthropic-messages").await;
            drop(call);
        }
        let mut events = Vec::new();
        loop {
            let frame = peer.frame().await;
            assert!(frame.get("error").is_none(), "{frame}");
            if frame["method"] == "session.event" {
                events.push(frame["params"]["event"].clone());
            }
            if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
                break;
            }
        }
        assert_eq!(events.last().unwrap()["data"]["reason"]["kind"], expected);
        assert!(calls.try_recv().is_err());
        peer.eof().await;
    }
}
