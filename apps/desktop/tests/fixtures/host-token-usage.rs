//! Verify reported billing, conservative context anchors and replay through native transports.

use super::super::jsonrpc::Peer;
use super::*;

fn configure(profile: &Path, endpoint: &str, api: &str, capacity: u64, compaction: Value) {
    private_document(&profile.join("settings.yaml"),&json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":api,"baseURL":endpoint,
            "models":[{"id":MODEL_ID,"contextWindow":capacity},{"id":"alternate","contextWindow":capacity}],
            "retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},"compaction-basic":compaction,
    }).to_string());
}
fn command(profile: &Path, work: &Path) -> Command {
    let mut command = headless(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}
async fn web(profile: &Path, endpoint: &str) -> (tempfile::TempDir, Child, String, String) {
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Token usage fixture</title>",
    )
    .unwrap();
    let (child, origin) = start_host(profile, assets.path(), endpoint).await;
    let list = rpc(&origin, "session.list", "list", json!({})).await;
    let id = list["value"]["items"][0]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    (assets, child, origin, id)
}
async fn history(origin: &str, id: &str) -> Value {
    rpc(
        origin,
        "session.history",
        "history",
        json!({"sessionId":id,"maxMessages":500}),
    )
    .await
}
async fn wait_turn(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}
async fn report(call: &ModelCall, usage: Value) {
    call.event(json!({"choices":[],"usage":usage})).await;
}
fn buckets(input: u64, output: u64, read: u64, write: u64) -> Value {
    json!({"uncachedInputTokens":input,"outputTokens":output,"cacheReadTokens":read,"cacheWriteTokens":write})
}

fn daily_from_messages(messages: &[&Value]) -> Value {
    let zone = std::env::var("TZ")
        .ok()
        .filter(|zone| !zone.is_empty())
        .unwrap_or_else(|| iana_time_zone::get_timezone().unwrap())
        .parse::<chrono_tz::Tz>()
        .unwrap();
    let mut days = std::collections::BTreeMap::<String, (u64, u64)>::new();
    for message in messages {
        let timestamp = message["time"].as_i64().unwrap();
        let day = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(timestamp)
            .unwrap()
            .with_timezone(&zone)
            .format("%Y-%m-%d")
            .to_string();
        let usage = &message["data"]["usage"];
        let totals = days.entry(day).or_default();
        totals.0 += usage["inputTokens"].as_u64().unwrap()
            + usage["cacheReadTokens"].as_u64().unwrap_or(0)
            + usage["cacheWriteTokens"].as_u64().unwrap_or(0);
        totals.1 += usage["outputTokens"].as_u64().unwrap();
    }
    json!(days
        .into_iter()
        .map(|(day, (input, output))| json!({"day":day,
        "provider":"fixture","model":MODEL_ID,"inputTokens":input,"outputTokens":output}))
        .collect::<Vec<_>>())
}

fn listed_session<'a>(list: &'a Value, id: &str, work: &Path) -> &'a Value {
    assert_eq!(list["ok"], true, "{list}");
    let rows: Vec<_> = list["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["sessionId"] == id)
        .collect();
    assert_eq!(rows.len(), 1, "{list}");
    assert_eq!(
        fs::canonicalize(rows[0]["cwd"].as_str().unwrap()).unwrap(),
        fs::canonicalize(work).unwrap()
    );
    rows[0]
}

#[tokio::test]
async fn completions_usage_replaces_repeated_samples_and_replays_in_history_and_listing() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        "openai-completions",
        1000000,
        json!({"auto":false}),
    );
    let child = command(profile.path(), work.path())
        .arg("Save the note.")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(
        first.payload["stream_options"],
        json!({"include_usage":true})
    );
    report(&first,json!({"prompt_tokens":120,"completion_tokens":10,"prompt_tokens_details":{"cached_tokens":40,"cache_write_tokens":20}})).await;
    report(&first,json!({"prompt_tokens":130,"completion_tokens":15,"prompt_tokens_details":{"cached_tokens":50,"cache_write_tokens":20},"completion_tokens_details":{"reasoning_tokens":4}})).await;
    let settings_path = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    settings["llm-pi-ai"]["providers"]["fixture"]["compat"] =
        json!({"supportsUsageInStreaming":false});
    private_document(&settings_path, &settings.to_string());
    mcp::tool_call(
        &first,
        "write",
        "write",
        json!({"file_path":"note.txt","content":"persisted"}),
    )
    .await;
    let second = next_call(&mut calls).await;
    assert!(second.payload.get("stream_options").is_none());
    second
        .event(json!({"choices":[{"delta":{"content":"Saved."}}]}))
        .await;
    second
        .event(json!({"choices":[{"delta":{},"finish_reason":"stop"}]}))
        .await;
    report(&second,json!({"prompt_tokens":200,"completion_tokens":20,"prompt_cache_hit_tokens":60,"prompt_tokens_details":{"cache_write_tokens":10}})).await;
    second.send("data: [DONE]\n\n").await;
    drop(second);
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
    let saved = history(&origin, &id).await;
    assert_eq!(
        saved["value"]["projections"]["values"]["tokenUsage"],
        buckets(190, 35, 110, 30)
    );
    let events = history_events(&saved);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "assistant/chunk" && e["data"]["chunk"]["type"] == "usage")
            .count(),
        3
    );
    let messages: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "assistant/message")
        .collect();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["data"]["usage"]["reasoningTokens"], 4);
    let list = rpc(&origin, "session.list", "list", json!({})).await;
    let expected_daily = daily_from_messages(&messages);
    let listed = listed_session(&list, &id, work.path());
    assert_eq!(
        listed["projections"]["values"]["dailyTokenUsage"],
        expected_daily
    );
    assert_eq!(
        expected_daily.as_array().unwrap().iter().map(|day| day["inputTokens"].as_u64().unwrap()).sum::<u64>(),
        330,
        "Cache reads and writes belong in input totals, and repeated samples replace earlier values"
    );
    assert_eq!(
        expected_daily
            .as_array()
            .unwrap()
            .iter()
            .map(|day| day["outputTokens"].as_u64().unwrap())
            .sum::<u64>(),
        35
    );
    assert_eq!(
        saved["value"]["projections"]["values"]["actionCards"],
        json!({"decisions":{}, "proposals":{}})
    );
    assert_eq!(
        list["value"]["items"][0]["projections"]["values"],
        Value::Object(
            saved["value"]["projections"]["values"]
                .as_object()
                .unwrap()
                .iter()
                .filter(|(key, _)| {
                    ![
                        "actionCards",
                        "imageLimits",
                        "fileUploads",
                        "imageUploads",
                        "permissions",
                    ]
                    .contains(&key.as_str())
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<serde_json::Map<_, _>>()
        )
    );
    let observed = json!({"totals":saved["value"]["projections"]["values"]["tokenUsage"],"models":saved["value"]["projections"]["values"]["modelTokenUsage"],
        "messages":messages.iter().map(|message|message["data"]["usage"].clone()).collect::<Vec<_>>()});
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-token-usage.json"))
            .unwrap()
    );
    stop(child).await;
    let (_assets, child, origin, reopened_id) = web(profile.path(), &endpoint).await;
    assert_eq!(reopened_id, id);
    for _ in 0..2 {
        let listing = rpc(&origin, "session.list", "daily-restart", json!({})).await;
        let listed = listed_session(&listing, &id, work.path());
        assert_eq!(
            listed["projections"]["values"]["dailyTokenUsage"],
            expected_daily
        );
        assert_eq!(
            listed["projections"]["values"]["tokenUsage"],
            buckets(190, 35, 110, 30)
        );
    }
    let replayed = history(&origin, &id).await;
    assert_eq!(
        replayed["value"]["projections"]["values"]["dailyTokenUsage"],
        expected_daily
    );
    stop(child).await;
}

#[tokio::test]
async fn responses_and_anthropic_counts_preserve_cache_and_partial_delta_fields() {
    for anthropic in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let path = if anthropic {
            "/v1/messages"
        } else {
            "/v1/responses"
        };
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], path).await;
        configure(
            profile.path(),
            &endpoint,
            if anthropic {
                "anthropic-messages"
            } else {
                "openai-responses"
            },
            1000000,
            json!({"auto":false}),
        );
        let child = command(profile.path(), work.path())
            .arg("Report usage.")
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        if anthropic {
            call.event(json!({"type":"message_start","message":{"type":"message","role":"assistant","content":[],"usage":{"input_tokens":11,"output_tokens":0,"cache_read_input_tokens":13,"cache_creation_input_tokens":17}}})).await;
            call.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Done."}})).await;
            call.event(json!({"type":"content_block_stop","index":0}))
                .await;
            call.event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":19,"output_tokens_details":{"thinking_tokens":7}}})).await;
            call.event(json!({"type":"message_stop"})).await;
        } else {
            let item = responses::message("usage", "Done.");
            responses::added(&call, 0, &item).await;
            responses::done(&call, 0, &item).await;
            call.event(json!({"type":"response.completed","response":{"status":"completed","output":[item],"usage":{"input_tokens":41,"output_tokens":19,"input_tokens_details":{"cached_tokens":13,"cache_write_tokens":17},"output_tokens_details":{"reasoning_tokens":7}}}})).await;
        }
        drop(call);
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
        let saved = history(&origin, &id).await;
        assert_eq!(
            saved["value"]["projections"]["values"]["tokenUsage"],
            buckets(11, 19, 13, 17)
        );
        let events = history_events(&saved);
        let message = events
            .iter()
            .find(|event| event["type"] == "assistant/message")
            .unwrap();
        assert_eq!(message["data"]["usage"]["reasoningTokens"], 7);
        stop(child).await;
    }
}

#[tokio::test]
async fn usage_only_stop_is_empty_and_invalid_provider_counters_never_enter_the_log() {
    for usage in [
        json!({"prompt_tokens":10,"completion_tokens":0}),
        json!({"prompt_tokens":-1}),
        json!({"completion_tokens":1.5}),
        json!({"prompt_tokens_details":{"cached_tokens":true}}),
        json!({"prompt_tokens_details":"invalid"}),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(
            profile.path(),
            &endpoint,
            "openai-completions",
            1000000,
            json!({"auto":false}),
        );
        let child = command(profile.path(), work.path())
            .arg("No invented reply.")
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        report(&call, usage.clone()).await;
        let empty = usage == json!({"prompt_tokens":10,"completion_tokens":0});
        if empty {
            call.finish().await;
        } else {
            drop(call);
        }
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(1));
        let events = saved_events(profile.path(), &endpoint).await;
        assert_eq!(
            events.last().unwrap()["data"]["reason"]["error"]["code"],
            if empty { "EMPTY_RESPONSE" } else { "PROTOCOL" }
        );
        assert!(!events
            .iter()
            .any(|event| event["type"] == "assistant/message"));
        assert_eq!(
            events
                .iter()
                .filter(|e| e["type"] == "assistant/chunk" && e["data"]["chunk"]["type"] == "usage")
                .count(),
            usize::from(empty)
        );
    }
}

#[tokio::test]
async fn pressure_uses_conservative_successful_usage_and_excludes_auxiliary_billing() {
    for (high, truncated) in [(true, false), (false, false), (true, true)] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(
            profile.path(),
            &endpoint,
            "openai-completions",
            if high { 10000 } else { 7000 },
            json!({"headroomTokens":0,"retainTokens":0,"maxTokens":64,"compactionRetries":0}),
        );
        let old = if high {
            "ANCHOR_HISTORY ".repeat(200)
        } else {
            "ANCHOR_HISTORY ".repeat(1700)
        };
        let child = command(profile.path(), work.path())
            .arg(&old)
            .spawn()
            .unwrap();
        let first = next_call(&mut calls).await;
        report(
            &first,
            json!({"prompt_tokens":if high{9000}else{1},"completion_tokens":1}),
        )
        .await;
        if truncated {
            first.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"truncated","type":"function","function":{"name":"write","arguments":"x".repeat(10000)}}]}}]})).await;
            first
                .event(json!({"choices":[{"delta":{},"finish_reason":"length"}]}))
                .await;
            first.send("data: [DONE]\n\n").await;
            drop(first);
        } else {
            first.answer("Established.").await;
        }
        assert_eq!(
            finish(child).await.status.code(),
            Some(if truncated { 1 } else { 0 })
        );
        let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
        let mut mux = socket(&origin, "events.mux").await;
        assert_eq!(
            rpc(&origin, "session.prompt", "next", prompt(&id, "Continue.")).await["ok"],
            true
        );
        let summary = next_call(&mut calls).await;
        assert!(summary.payload["messages"]
            .to_string()
            .contains("compaction engine"));
        report(
            &summary,
            json!({"prompt_tokens":222,"completion_tokens":23}),
        )
        .await;
        summary.answer("Keep the task.").await;
        let next = next_call(&mut calls).await;
        assert!(!next.payload.to_string().contains("ANCHOR_HISTORY"));
        report(&next, json!({"prompt_tokens":100,"completion_tokens":3})).await;
        next.answer("Continued.").await;
        wait_turn(&mut mux).await;
        let saved = history(&origin, &id).await;
        let events = history_events(&saved);
        let summary = events
            .iter()
            .find(|e| e["type"] == "compaction/summary")
            .unwrap();
        assert_eq!(
            summary["data"]["usage"],
            json!({"inputTokens":222,"outputTokens":23})
        );
        assert_eq!(
            saved["value"]["projections"]["values"]["tokenUsage"],
            buckets(if high { 9100 } else { 101 }, 4, 0, 0)
        );
        stop(child).await;
    }
}

#[tokio::test]
async fn sdk_eof_keeps_reported_usage_without_creating_a_success_anchor() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        "openai-completions",
        10000,
        json!({"headroomTokens":0,"retainTokens":0,"maxTokens":64}),
    );
    let mut peer = Peer::configured("jsonrpc", profile.path());
    peer.send(1, "initialize", json!({"cwd":work.path()})).await;
    assert!(peer.frame().await["result"].is_object());
    peer.send(2,"session/prompt",json!({"sessionId":"usage-eof","contentBlocks":[{"type":"text","text":"FAILED_ANCHOR ".repeat(200)}]})).await;
    let held = next_call(&mut calls).await;
    report(&held, json!({"prompt_tokens":9000,"completion_tokens":0})).await;
    loop {
        let frame = peer.frame().await;
        if frame["method"] == "session.event"
            && frame["params"]["event"]["data"]["chunk"]["type"] == "usage"
        {
            break;
        }
    }
    peer.eof().await;
    drop(held);
    let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let before = history_events(&history(&origin, &id).await);
    assert!(!before.iter().any(|e| e["type"] == "assistant/message"));
    assert_eq!(
        rpc(&origin, "session.prompt", "next", prompt(&id, "Continue.")).await["ok"],
        true
    );
    let next = next_call(&mut calls).await;
    assert!(!next.payload.to_string().contains("compaction engine"));
    next.answer("Continued.").await;
    wait_turn(&mut mux).await;
    assert!(!history_events(&history(&origin, &id).await)
        .iter()
        .any(|e| e["type"] == "compaction/start"));
    stop(child).await;
}

#[tokio::test]
async fn model_switch_during_same_step_retry_moves_the_sample_to_the_serving_route() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[MODEL_ID, "alternate"]).await;
    fs::write(
        assets.path().join("index.html"),
        "<title>Usage routing</title>",
    )
    .unwrap();
    configure(
        profile.path(),
        &endpoint,
        "openai-completions",
        1000000,
        json!({"auto":false}),
    );
    let path = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    settings["llm-pi-ai"]["providers"]["fixture"]["retryPolicy"] = json!({"mode":"normal","maxRetries":1,"backoff":{"initialDelayMs":500,"maxDelayMs":500,"jitterRatio":0}});
    private_document(&path, &settings.to_string());
    let mut host = host_command(profile.path(), assets.path(), &endpoint);
    host.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(host).await;
    let id = "usage-route";
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "create",
            json!({"sessionId":id,"cwd":assets.path()})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "prompt",
            prompt(id, "Route usage.")
        )
        .await["ok"],
        true
    );
    let first = next_call(&mut calls).await;
    report(&first, json!({"prompt_tokens":10,"completion_tokens":2})).await;
    first.event(json!({"error":{"type":"server_error"}})).await;
    drop(first);
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "switch",
            json!({"sessionId":id,"provider":"fixture","model":"alternate"})
        )
        .await["ok"],
        true
    );
    let second = next_call(&mut calls).await;
    assert_eq!(second.payload["model"], "alternate");
    report(&second, json!({"prompt_tokens":20,"completion_tokens":4})).await;
    second.answer("Switched.").await;
    let mut updates = std::collections::BTreeMap::new();
    timeout(WAIT, async {
        loop {
            let frame = next_frame(&mut mux).await;
            if frame["type"] == "session/projection"
                && [
                    "tokenUsage",
                    "modelTokenUsage",
                    "contextPressure",
                    "contextBreakdown",
                ]
                .contains(&frame["key"].as_str().unwrap_or(""))
            {
                updates.insert(
                    frame["key"].as_str().unwrap().to_owned(),
                    frame["value"].clone(),
                );
            }
            if frame["type"] == "session/event" && frame["event"]["type"] == "turn/end" {
                break;
            }
        }
    })
    .await
    .unwrap();
    let saved = history(&origin, id).await;
    let values = &saved["value"]["projections"]["values"];
    assert_eq!(values["tokenUsage"], buckets(20, 4, 0, 0));
    assert_eq!(values["modelTokenUsage"].as_array().unwrap().len(), 1);
    assert_eq!(values["modelTokenUsage"][0]["model"], "alternate");
    assert_eq!(updates.len(), 4);
    for (key, value) in updates {
        assert_eq!(values[&key], value, "{key}");
    }
    stop(child).await;
}

#[tokio::test]
async fn usage_totals_include_hidden_versions_while_pressure_tracks_the_selected_history() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        "openai-completions",
        1000000,
        json!({"auto":false}),
    );
    let child = command(profile.path(), work.path())
        .arg("Original history.")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    report(&call, json!({"prompt_tokens":101,"completion_tokens":3})).await;
    call.answer("Original.").await;
    assert_eq!(finish(child).await.status.code(), Some(0));
    let (id, events) = saved_session(profile.path(), &endpoint).await;
    let path = transcript_path(profile.path(), &id);
    let fork = checksummed_frame(
        json!({"type":"session/version","seq":events.len(),"time":1,"data":{"versionId":"fork","parentVersionId":"original","beforeSeq":0}}),
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&fork)
        .unwrap();
    let (_assets, child, origin, _) = web(profile.path(), &endpoint).await;
    let fork = history(&origin, &id).await;
    assert_eq!(fork["value"]["versionId"], "fork");
    assert_eq!(
        fork["value"]["projections"]["values"]["tokenUsage"],
        buckets(101, 3, 0, 0)
    );
    assert_eq!(
        fork["value"]["projections"]["values"]["contextPressure"],
        json!({})
    );
    assert_eq!(
        fork["value"]["projections"]["values"]["contextBreakdown"]["messageTokens"],
        0
    );
    stop(child).await;
    let select = checksummed_frame(
        json!({"type":"session/version-selected","seq":events.len()+1,"time":2,"data":{"versionId":"original"}}),
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&select)
        .unwrap();
    let (_assets, child, origin, _) = web(profile.path(), &endpoint).await;
    let restored = history(&origin, &id).await;
    assert_eq!(
        restored["value"]["projections"]["values"]["tokenUsage"],
        buckets(101, 3, 0, 0)
    );
    assert_eq!(
        restored["value"]["projections"]["values"]["contextPressure"]["pressureTokens"],
        101
    );
    stop(child).await;
}

#[tokio::test]
async fn reported_context_overflow_and_empty_length_completions_use_the_existing_failure_codes() {
    for (reason, input, overflow) in [
        ("stop", 10001, true),
        ("length", 9900, true),
        ("length", 9899, false),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(
            profile.path(),
            &endpoint,
            "openai-completions",
            10000,
            json!({"auto":false}),
        );
        let child = command(profile.path(), work.path())
            .arg("Observe the terminal reason.")
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        report(&call, json!({"prompt_tokens":input,"completion_tokens":0})).await;
        if reason == "stop" {
            call.event(json!({"choices":[{"delta":{"content":"Incomplete despite stop"}}]}))
                .await;
        }
        call.event(json!({"choices":[{"delta":{},"finish_reason":reason}]}))
            .await;
        call.send("data: [DONE]\n\n").await;
        drop(call);
        assert_eq!(finish(child).await.status.code(), Some(1));
        let events = saved_events(profile.path(), &endpoint).await;
        if overflow {
            assert_eq!(
                events.last().unwrap()["data"]["reason"]["error"]["code"],
                "CONTEXT_WINDOW_EXCEEDED"
            );
        } else {
            assert_eq!(
                events.last().unwrap()["data"]["reason"]["kind"],
                "max-tokens"
            );
            assert_eq!(
                events
                    .iter()
                    .find(|e| e["type"] == "assistant/message")
                    .unwrap()["data"]["message"]["content"],
                json!([])
            );
        }
    }
}

#[tokio::test]
async fn malformed_durable_usage_and_cross_stream_sources_refuse_reads_without_repair() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        "openai-completions",
        1000000,
        json!({"auto":false}),
    );
    let child = command(profile.path(), work.path())
        .arg("Persist counts.")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    report(&call, json!({"prompt_tokens":101,"completion_tokens":3})).await;
    call.answer("Recorded.").await;
    assert_eq!(finish(child).await.status.code(), Some(0));
    let (id, _) = saved_session(profile.path(), &endpoint).await;
    let path = transcript_path(profile.path(), &id);
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let rows: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let (assets, child, _origin, _) = web(profile.path(), &endpoint).await;
    stop(child).await;
    for mutation in 0..7 {
        let mut rows = rows.clone();
        let user = rows.iter().find(|e| e["type"] == "user/message").unwrap()["seq"].clone();
        let message = rows
            .iter_mut()
            .find(|e| e["type"] == "assistant/message")
            .unwrap();
        match mutation {
            0 => message["data"]["usage"]["inputTokens"] = json!(-1),
            1 => message["data"]["usage"]["outputTokens"] = json!(1.5),
            2 => message["data"]["usage"]["cacheReadTokens"] = Value::Null,
            3 => message["data"]["usage"]["outputTokens"] = json!(9007199254740992_u64),
            4 => message["data"]["usage"]["unknown"] = json!(1),
            5 => message["sourceEventSeqs"] = json!([user]),
            _ => message["data"]["step"] = json!(99),
        }
        let bytes: Vec<u8> = rows.into_iter().flat_map(checksummed_frame).collect();
        fs::write(&path, &bytes).unwrap();
        let (child, origin) = start_host(profile.path(), assets.path(), &endpoint).await;
        assert_eq!(
            history(&origin, &id).await["ok"],
            false,
            "mutation {mutation}"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        stop(child).await;
    }
}

#[tokio::test]
async fn malformed_responses_and_anthropic_counters_are_redacted_protocol_failures() {
    for anthropic in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(
            &[MODEL_ID],
            if anthropic {
                "/v1/messages"
            } else {
                "/v1/responses"
            },
        )
        .await;
        configure(
            profile.path(),
            &endpoint,
            if anthropic {
                "anthropic-messages"
            } else {
                "openai-responses"
            },
            1000000,
            json!({"auto":false}),
        );
        let child = command(profile.path(), work.path())
            .arg("Reject invalid counters.")
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        if anthropic {
            call.event(json!({"type":"message_start","message":{"type":"message","role":"assistant","content":[],"usage":{"input_tokens":-1,"output_tokens":0}}})).await;
        } else {
            call.event(json!({"type":"response.completed","response":{"status":"completed","output":[],"usage":{"input_tokens":-1,"output_tokens":0}}})).await;
        }
        drop(call);
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(1));
        let events = saved_events(profile.path(), &endpoint).await;
        assert_eq!(
            events.last().unwrap()["data"]["reason"]["error"]["code"],
            "PROTOCOL"
        );
        assert!(!events
            .iter()
            .any(|event| event["type"] == "assistant/chunk"
                && event["data"]["chunk"]["type"] == "usage"));
    }
}

#[tokio::test]
async fn usage_on_a_terminal_error_is_committed_before_its_redacted_failure() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        "openai-completions",
        1000000,
        json!({"auto":false}),
    );
    let child = command(profile.path(), work.path())
        .arg("Retain supplied usage.")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    call.event(json!({"usage":{"prompt_tokens":101,"completion_tokens":3},"error":{"type":"server_error","message":"provider-private-error"}})).await;
    drop(call);
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("provider-private-error"));
    let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
    let saved = history(&origin, &id).await;
    let events = history_events(&saved);
    assert_eq!(
        saved["value"]["projections"]["values"]["tokenUsage"],
        buckets(101, 3, 0, 0)
    );
    let sample = events
        .iter()
        .position(|e| e["type"] == "assistant/chunk" && e["data"]["chunk"]["type"] == "usage")
        .unwrap();
    let failure = events
        .iter()
        .position(|e| {
            e["type"] == "assistant/chunk" && e["data"]["chunk"]["reason"]["kind"] == "error"
        })
        .unwrap();
    assert!(sample < failure);
    assert_eq!(
        events.last().unwrap()["data"]["reason"]["error"]["code"],
        "SERVER"
    );
    stop(child).await;
}
