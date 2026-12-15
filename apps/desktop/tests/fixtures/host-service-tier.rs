//! Exercise processing preferences, materialized headers and provider fallback through the Host.

use super::*;

fn seed(profile: &Path, endpoint: &str, api: &str, tier: &str) {
    private_document(
        &profile.join("settings.yaml"),
        &json!({
            "llm-speed":{"tier":tier},
            "llm-pi-ai":{"providers":{"fixture":{"api":api,"baseURL":endpoint,
                "models":[{"id":MODEL_ID,"maxTokens":256,"contextWindow":1_000_000}],
                "retryPolicy":{"mode":"normal","maxRetries":0}}}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID},
            "compaction-basic":{"auto":false,"maxTokens":64},"sibling":{"keep":"retained"}
        })
        .to_string(),
    );
}

async fn web(profile: &Path, assets: &Path) -> (Child, String) {
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

async fn speed(origin: &str) -> Value {
    rpc(origin, "settings.describe", "describe", json!({})).await["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-speed")
        .unwrap()
        .clone()
}

async fn set_speed(origin: &str, tier: Value) -> Value {
    let current = speed(origin).await;
    rpc(
        origin,
        "settings.mutate",
        "speed",
        json!({"ns":"llm-speed",
        "expectedRevision":current["revision"],"ops":[{"op":"set","path":["tier"],"value":tier}]}),
    )
    .await
}

async fn create(origin: &str, work: &Path) -> String {
    let created = rpc(origin, "session.create", "create", json!({"cwd":work})).await;
    created["value"]["sessionId"].as_str().unwrap().to_owned()
}

async fn submit(origin: &str, id: &str, text: &str) {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            &format!("tier-prompt-{}", uuid::Uuid::new_v4()),
            json!({"sessionId":id,"mode":"queue",
        "content":[{"type":"text","text":text}]})
        )
        .await["ok"],
        true
    );
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    history_events(
        &rpc(
            origin,
            "session.history",
            "history",
            json!({"sessionId":id,"maxMessages":500}),
        )
        .await,
    )
}

async fn terminal(call: &ModelCall, items: &[Value], tier: Value) {
    call.event(
        json!({"type":"response.completed","response":{"status":"completed",
        "output":items,"service_tier":tier,"usage":{"input_tokens":21,"output_tokens":3}}}),
    )
    .await;
}

async fn answer(call: &ModelCall, text: &str, tier: Value) {
    let item = responses::message("tier-answer", text);
    responses::added(call, 0, &item).await;
    responses::done(call, 0, &item).await;
    terminal(call, &[item], tier).await;
}

fn headers(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| event["type"] == "request/header")
        .map(|event| event["data"]["header"].clone())
        .collect()
}

fn reported(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "assistant/chunk" && event["data"]["chunk"]["type"] == "finish"
        })
        .map(|event| event["data"]["chunk"]["serviceTier"].clone())
        .collect()
}

#[tokio::test]
async fn processing_tier_changes_apply_at_the_next_step_and_keep_actual_provider_fallback() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(assets.path().join("index.html"), "<title>Tiers</title>").unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    seed(profile.path(), &endpoint, "openai-responses", "priority");
    let file = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    config["llm-pi-ai"]["providers"]["fixture"]["reasoning"] = json!("low");
    config["llm-pi-ai"]["providers"]["fixture"]["models"][0]["reasoningEfforts"] =
        json!({"off":null,"low":"low"});
    private_document(&file, &config.to_string());
    let (child, origin) = web(profile.path(), assets.path()).await;
    let id = create(&origin, work.path()).await;
    let catalog = rpc(&origin, "session.models", "models", json!({"sessionId":id})).await;
    assert_eq!(
        model_group(&catalog, "fixture")["models"][0]["serviceTiers"],
        json!(["standard", "priority"])
    );
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, &id, "update while streaming").await;
    let first = next_call(&mut calls).await;
    assert_eq!(first.payload["service_tier"], "priority");
    assert_eq!(set_speed(&origin, json!("standard")).await["ok"], true);
    let tool = json!({"id":"fc_todo_tier","type":"function_call","status":"completed",
        "call_id":"tier-todo","name":"todo_write","arguments":"{\"todos\":[]}"});
    responses::added(&first, 0, &tool).await;
    responses::done(&first, 0, &tool).await;
    terminal(&first, &[tool], json!("default")).await;
    drop(first);
    let second = next_call(&mut calls).await;
    assert_eq!(second.payload["service_tier"], "default");
    assert_eq!(second.payload["reasoning"], json!({"effort":"low"}));
    answer(&second, "Saved at the requested tier.", json!("default")).await;
    drop(second);
    ended(&mut mux).await;
    let events = history(&origin, &id).await;
    let requests = headers(&events);
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0]["adapterDefaults"],
        json!({"reasoningEffort":true,"serviceTier":true})
    );
    assert_eq!(
        requests[1]["adapterDefaults"],
        requests[0]["adapterDefaults"]
    );
    let observed = json!({"requests":requests.iter().map(|row|json!({"config":row["config"],"adapterDefaults":row["adapterDefaults"]})).collect::<Vec<_>>(),
        "reportedTiers":reported(&events),"toolResults":events.iter().filter(|event|event["type"]=="tool/result").count()});
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-processing-tier.json"))
            .unwrap()
    );
    let saved: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["sibling"]["keep"], "retained");
    stop(child).await;
}

#[tokio::test]
async fn unsupported_priority_falls_back_but_explicit_tiers_refuse_before_saving_or_network() {
    for (api, path) in [
        ("openai-completions", "/v1/chat/completions"),
        ("anthropic-messages", "/v1/messages"),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        fs::write(
            assets.path().join("index.html"),
            "<title>Unsupported tiers</title>",
        )
        .unwrap();
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], path).await;
        seed(profile.path(), &endpoint, api, "priority");
        let (child, origin) = web(profile.path(), assets.path()).await;
        let id = create(&origin, work.path()).await;
        let mut mux = socket(&origin, "events.mux").await;
        let before = fs::read(profile.path().join("settings.yaml")).unwrap();
        for tier in ["standard", "priority"] {
            let refused = rpc(
                &origin,
                "session.selectModel",
                tier,
                json!({"sessionId":id,"provider":"fixture","model":MODEL_ID,"serviceTier":tier}),
            )
            .await;
            assert_eq!(refused["error"]["code"], "model-unavailable", "{refused}");
            assert_eq!(
                fs::read(profile.path().join("settings.yaml")).unwrap(),
                before
            );
            assert!(calls.try_recv().is_err());
        }
        for (index, tier) in ["priority", "standard"].into_iter().enumerate() {
            if index > 0 {
                assert_eq!(set_speed(&origin, json!(tier)).await["ok"], true);
            }
            submit(&origin, &id, tier).await;
            let call = next_call(&mut calls).await;
            assert!(call.payload.get("service_tier").is_none());
            if api == "openai-completions" {
                call.answer("Ordinary processing.").await;
            } else {
                call.event(json!({"type":"message_start","message":{"id":"anthropic-tier","type":"message","role":"assistant","content":[]}})).await;
                call.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Ordinary processing."}})).await;
                call.event(json!({"type":"content_block_stop","index":0}))
                    .await;
                call.event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}))
                    .await;
                call.event(json!({"type":"message_stop"})).await;
                drop(call);
            }
            ended(&mut mux).await;
        }
        let events = history(&origin, &id).await;
        let requests = headers(&events);
        assert_eq!(requests.len(), 2);
        assert!(requests[0]["config"].get("serviceTier").is_none());
        assert_eq!(requests[0]["config"]["requestedServiceTier"], "priority");
        assert_eq!(requests[0]["adapterDefaults"]["serviceTier"], true);
        assert!(requests[1]["config"].get("requestedServiceTier").is_none());
        assert!(requests[1].get("adapterDefaults").is_none());
        assert_eq!(reported(&events), vec![Value::Null, Value::Null]);
        stop(child).await;
    }
}

#[tokio::test]
async fn a_new_agent_resolves_current_preference_instead_of_promoting_historical_call_tiers() {
    for explicit in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        fs::write(
            assets.path().join("index.html"),
            "<title>Restored tier</title>",
        )
        .unwrap();
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
        seed(profile.path(), &endpoint, "openai-responses", "priority");
        let (child, origin) = web(profile.path(), assets.path()).await;
        let id = create(&origin, work.path()).await;
        let mut mux = socket(&origin, "events.mux").await;
        if explicit {
            assert_eq!(rpc(&origin,"session.selectModel","pin",json!({"sessionId":id,"provider":"fixture","model":MODEL_ID,"serviceTier":"priority"})).await["ok"],true);
        }
        submit(&origin, &id, "first request").await;
        let first = next_call(&mut calls).await;
        assert_eq!(first.payload["service_tier"], "priority");
        answer(&first, "Remember this.", json!("priority")).await;
        drop(first);
        ended(&mut mux).await;
        let original = headers(&history(&origin, &id).await).pop().unwrap();
        assert_eq!(
            original["adapterDefaults"]["serviceTier"] == true,
            !explicit
        );
        assert_eq!(set_speed(&origin, json!("standard")).await["ok"], true);
        stop(child).await;
        let mut peer = responses::initialized(profile.path(), work.path()).await;
        responses::prompt(&mut peer, &id).await;
        let resumed = next_call(&mut calls).await;
        assert_eq!(resumed.payload["service_tier"], "default");
        answer(&resumed, "Resumed.", Value::Null).await;
        drop(resumed);
        let events = responses::idle(&mut peer).await;
        let request = headers(&events).pop().unwrap();
        assert_eq!(request["config"]["serviceTier"], "standard");
        assert_eq!(request["adapterDefaults"]["serviceTier"], true);
        assert_eq!(reported(&events), vec![Value::Null]);
        peer.eof().await;
    }
}

#[tokio::test]
async fn auxiliary_compaction_uses_current_preference_without_inheriting_a_pinned_tier() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Auxiliary tier</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    seed(profile.path(), &endpoint, "openai-responses", "standard");
    let (child, origin) = web(profile.path(), assets.path()).await;
    let id = create(&origin, work.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "pin",
            json!({"sessionId":id,"provider":"fixture","model":MODEL_ID,"serviceTier":"priority"})
        )
        .await["ok"],
        true
    );
    submit(&origin, &id, &"OLD_BACKGROUND ".repeat(800)).await;
    let first = next_call(&mut calls).await;
    assert_eq!(first.payload["service_tier"], "priority");
    answer(&first, "Established.", json!("priority")).await;
    drop(first);
    ended(&mut mux).await;
    let compact = tokio::spawn({
        let origin = origin.clone();
        let id = id.clone();
        async move {
            rpc(
                &origin,
                "commands/execute",
                "compact",
                json!({"args":{"agentId":id,"line":"/compact"}}),
            )
            .await
        }
    });
    let summary = next_call(&mut calls).await;
    assert_eq!(summary.payload["service_tier"], "default");
    assert_eq!(summary.payload["max_output_tokens"], 64);
    answer(&summary, "Keep the task.", json!("default")).await;
    drop(summary);
    let receipt = compact.await.unwrap();
    assert_eq!(receipt["value"]["result"]["kind"], "success", "{receipt}");
    let events = history(&origin, &id).await;
    assert!(events
        .iter()
        .any(|event| event["type"] == "compaction/summary"));
    assert_eq!(reported(&events), vec![json!("priority")]);
    assert_eq!(headers(&events).len(), 1);
    stop(child).await;
}

#[tokio::test]
async fn processing_preferences_validate_schema_and_revisions_without_mutating_bad_edits() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Tier settings</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    seed(profile.path(), &endpoint, "openai-responses", "standard");
    let (child, origin) = web(profile.path(), assets.path()).await;
    let current = speed(&origin).await;
    assert_eq!(current["value"]["tier"], "standard");
    let schema = &current["schema"];
    let node = |reference: &Value| &schema["refs"][reference.to_string()];
    let root = node(&schema["uid"]);
    let choices = node(&root["dict"]["tier"]);
    assert_eq!(
        choices["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reference| node(reference)["value"].clone())
            .collect::<Vec<_>>(),
        vec![json!("standard"), json!("priority")]
    );
    let path = profile.path().join("settings.yaml");
    let before = fs::read(&path).unwrap();
    for invalid in [
        Value::Null,
        json!(true),
        json!(7),
        json!("default"),
        json!("flex"),
        json!({"tier":"priority"}),
    ] {
        assert_ne!(set_speed(&origin, invalid).await["ok"], true);
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    assert_eq!(set_speed(&origin, json!("priority")).await["ok"], true);
    let changed = fs::read(&path).unwrap();
    assert_ne!(rpc(&origin,"settings.mutate","stale",json!({"ns":"llm-speed","expectedRevision":current["revision"],"ops":[{"op":"set","path":["tier"],"value":"standard"}]})).await["ok"],true);
    assert_eq!(fs::read(&path).unwrap(), changed);
    assert!(calls.try_recv().is_err());
    let id = create(&origin, work.path()).await;
    assert_ne!(
        rpc(
            &origin,
            "settings.mutate",
            "unknown",
            json!({"ns":"llm-speed","ops":[{"op":"set","path":["other"],"value":true}]})
        )
        .await["ok"],
        true
    );
    assert_eq!(fs::read(&path).unwrap(), changed);
    assert!(!id.is_empty());
    for (namespace, field, value) in [
        ("compaction-basic", "auto", json!(true)),
        ("compaction-tool-result-pruner", "headChars", json!(16)),
    ] {
        let description = rpc(&origin, "settings.describe", "revision-before", json!({})).await;
        let old = description["value"]["namespaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["ns"] == namespace)
            .unwrap();
        let update = json!({"ns":namespace,"expectedRevision":old["revision"],"ops":[{"op":"set","path":[field],"value":value}]});
        let receipt = rpc(&origin, "settings.mutate", "revision-write", update.clone()).await;
        assert_eq!(receipt["ok"], true, "{receipt}");
        let accepted = fs::read(&path).unwrap();
        let conflict = rpc(&origin, "settings.mutate", "revision-stale", update).await;
        assert_ne!(conflict["ok"], true, "{conflict}");
        assert_eq!(fs::read(&path).unwrap(), accepted);
    }
    stop(child).await;
}

#[tokio::test]
async fn invalid_reported_tiers_are_protocol_failures_and_never_become_finish_metadata() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    seed(profile.path(), &endpoint, "openai-responses", "priority");
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    responses::prompt(&mut peer, "invalid-tier").await;
    let call = next_call(&mut calls).await;
    answer(&call, "Text before an invalid terminal.", json!(17)).await;
    drop(call);
    let events = responses::idle(&mut peer).await;
    let finish = events
        .iter()
        .find(|event| {
            event["type"] == "assistant/chunk" && event["data"]["chunk"]["type"] == "finish"
        })
        .unwrap();
    assert_eq!(
        finish["data"]["chunk"]["reason"]["failure"]["code"],
        "PROTOCOL"
    );
    assert!(finish["data"]["chunk"].get("serviceTier").is_none());
    assert!(!events
        .iter()
        .any(|event| event["type"] == "assistant/message"));
    peer.eof().await;
}

#[tokio::test]
async fn a_pinned_tier_rejects_a_later_incompatible_route_before_network_with_its_typed_code() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Tier route change</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    seed(profile.path(), &endpoint, "openai-responses", "standard");
    let (child, origin) = web(profile.path(), assets.path()).await;
    let id = create(&origin, work.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "pin",
            json!({"sessionId":id,"provider":"fixture","model":MODEL_ID,"serviceTier":"priority"})
        )
        .await["ok"],
        true
    );
    submit(&origin, &id, "Change the protocol during this request.").await;
    let first = next_call(&mut calls).await;
    assert_eq!(first.payload["service_tier"], "priority");
    let edited=rpc(&origin,"settings.mutate","protocol",json!({"ns":"llm-pi-ai","ops":[{"op":"set","path":["providers","fixture","api"],"value":"openai-completions"}]})).await;
    assert_eq!(edited["ok"], true, "{edited}");
    let tool = json!({"id":"fc_before_change","type":"function_call","status":"completed","call_id":"todo_before_change","name":"todo_write","arguments":"{\"todos\":[]}"});
    responses::added(&first, 0, &tool).await;
    responses::done(&first, 0, &tool).await;
    terminal(&first, &[tool], json!("default")).await;
    drop(first);
    ended(&mut mux).await;
    let events = history(&origin, &id).await;
    assert!(calls.try_recv().is_err());
    assert_eq!(
        events.last().unwrap()["data"]["reason"]["error"]["code"],
        "UNSUPPORTED_SERVICE_TIER"
    );
    assert_eq!(headers(&events).len(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "llm/call-start")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "tool/result")
            .count(),
        1
    );
    stop(child).await;
}

#[tokio::test]
async fn restored_tier_metadata_refuses_invalid_complete_headers_without_tail_repair() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Tier replay</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    seed(profile.path(), &endpoint, "openai-responses", "priority");
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    responses::prompt(&mut peer, "tier-corruption").await;
    let call = next_call(&mut calls).await;
    answer(&call, "Saved.", json!("default")).await;
    drop(call);
    responses::idle(&mut peer).await;
    peer.eof().await;
    let path = transcript_path(profile.path(), "tier-corruption");
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let rows: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for mutation in 0..4 {
        let mut invalid = rows.clone();
        let header = &mut invalid
            .iter_mut()
            .find(|row| row["type"] == "request/header")
            .unwrap()["data"]["header"];
        match mutation {
            0 => header["config"]["serviceTier"] = Value::Null,
            1 => header["config"]["requestedServiceTier"] = json!("flex"),
            2 => header["adapterDefaults"]["serviceTier"] = json!(false),
            _ => {
                header["config"]
                    .as_object_mut()
                    .unwrap()
                    .remove("serviceTier");
                header["config"]
                    .as_object_mut()
                    .unwrap()
                    .remove("requestedServiceTier");
            }
        }
        let bytes: Vec<_> = invalid.into_iter().flat_map(checksummed_frame).collect();
        fs::write(&path, &bytes).unwrap();
        let (child, origin) = web(profile.path(), assets.path()).await;
        let refused = rpc(
            &origin,
            "session.history",
            "invalid",
            json!({"sessionId":"tier-corruption"}),
        )
        .await;
        assert_ne!(refused["ok"], true, "mutation {mutation}: {refused}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
        stop(child).await;
    }
}
