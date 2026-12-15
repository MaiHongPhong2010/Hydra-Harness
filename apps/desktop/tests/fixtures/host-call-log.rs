//! Verify consumed model streams through the native runtime and its persisted diagnostics.

use super::super::jsonrpc::Peer;
use super::*;

fn configure(profile: &Path, endpoint: &str, api: &str, retries: u64) {
    private_document(&profile.join("settings.yaml"),&json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":api,"baseURL":endpoint,
            "models":[{"id":MODEL_ID,"contextWindow":1_000_000,"maxTokens":128}],
            "retryPolicy":{"mode":"normal","maxRetries":retries,"backoff":{"initialDelayMs":1,"maxDelayMs":1,"jitterRatio":0}}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},
        "compaction-basic":{"auto":false,"maxTokens":64}
    }).to_string());
}
fn command(profile: &Path, work: &Path) -> Command {
    let mut command = headless(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}
async fn web(profile: &Path, assets: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, assets, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}
async fn history(origin: &str, id: &str) -> Value {
    rpc(
        origin,
        "session.history",
        "history",
        json!({"sessionId":id,"limit":500}),
    )
    .await
}
async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}
fn records(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| {
            event["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("llm/call-"))
        })
        .collect()
}
fn verify(events: &[Value]) -> Value {
    let starts: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "llm/call-start")
        .collect();
    let mut result = Vec::new();
    for start in starts {
        let related: Vec<_> = events
            .iter()
            .filter(|event| event["data"]["callSeq"] == start["seq"])
            .collect();
        let ends: Vec<_> = related
            .iter()
            .filter(|event| event["type"] == "llm/call-end")
            .collect();
        let firsts: Vec<_> = related
            .iter()
            .filter(|event| event["type"] == "llm/call-first-output")
            .collect();
        assert_eq!(ends.len(), 1);
        assert!(firsts.len() <= 1);
        let end = &ends[0]["data"];
        let elapsed = end["elapsedMs"].as_f64().unwrap();
        assert!(elapsed >= 0.0);
        for event in &related {
            assert_eq!(event["data"]["provider"], start["data"]["provider"]);
            assert_eq!(event["data"]["model"], start["data"]["model"]);
            assert!(event["seq"].as_u64().unwrap() > start["seq"].as_u64().unwrap());
        }
        if let Some(first) = firsts.first() {
            assert_eq!(end["firstOutputMs"], first["data"]["elapsedMs"]);
            assert!(end["firstOutputMs"].as_f64().unwrap() <= elapsed);
        } else {
            assert!(end.get("firstOutputMs").is_none());
        }
        if let Some(first_text) = end.get("firstTextMs") {
            let text = first_text.as_f64().unwrap();
            assert!(end["firstOutputMs"].as_f64().unwrap() <= text && text <= elapsed);
        }
        result.push(json!({"purpose":start["data"]["purpose"],"turn":start["data"]["turn"],"step":start["data"]["step"],
            "messageCount":start["data"]["messageCount"],"maxTokens":start["data"]["maxTokens"],
            "firstKind":firsts.first().map(|first|first["data"]["kind"].clone()),"hasFirstText":end.get("firstTextMs").is_some(),
            "outcome":end["outcome"],"toolCalls":end["toolCalls"],"usage":end["usage"]}));
    }
    Value::Array(result)
}
async fn report(call: &ModelCall, input: u64, output: u64) {
    call.event(json!({"choices":[],"usage":{"prompt_tokens":input,"completion_tokens":output}}))
        .await;
}

#[tokio::test]
async fn model_tool_model_records_purpose_usage_and_actual_tool_ids_without_private_content() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, "openai-completions", 0);
    let child = command(profile.path(), work.path())
        .arg("PRIVATE_PROMPT 秘密😀")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    let names: Vec<_> = first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].clone())
        .collect();
    first
        .event(json!({"choices":[{"delta":{"reasoning_content":"PRIVATE_REASONING"}}]}))
        .await;
    report(&first, 100, 7).await;
    mcp::tool_call(
        &first,
        "call-write",
        "write",
        json!({"file_path":"note.txt","content":"PRIVATE_ARGUMENT"}),
    )
    .await;
    let next = next_call(&mut calls).await;
    assert!(next.payload.to_string().contains("note.txt"));
    let wire_systems: Vec<_> = [&first, &next]
        .into_iter()
        .map(|call| {
            let systems: Vec<_> = call.payload["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|message| message["role"] == "system")
                .collect();
            assert_eq!(systems.len(), 1);
            systems[0]["content"].as_str().unwrap().to_owned()
        })
        .collect();
    report(&next, 123, 4).await;
    next.answer("Saved.").await;
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert_eq!(
        fs::read_to_string(work.path().join("note.txt")).unwrap(),
        "PRIVATE_ARGUMENT"
    );
    let events = saved_events(profile.path(), &endpoint).await;
    assert_eq!(
        verify(&events),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-model-call-log.json"))
            .unwrap()["conversation"]
    );
    for (index, start) in events
        .iter()
        .filter(|event| event["type"] == "llm/call-start")
        .enumerate()
    {
        assert_eq!(start["data"]["tools"], json!(names));
        let header = events
            .iter()
            .rev()
            .find(|event| {
                event["type"] == "request/header"
                    && event["seq"].as_u64().unwrap() < start["seq"].as_u64().unwrap()
            })
            .unwrap();
        let system = header["data"]["header"]["system"].as_str().unwrap();
        assert_eq!(system, wire_systems[index]);
        assert_eq!(start["data"]["systemChars"], system.encode_utf16().count());
    }
    let diagnostics = json!(records(&events)).to_string();
    for private in [
        "PRIVATE_PROMPT",
        "PRIVATE_REASONING",
        "PRIVATE_ARGUMENT",
        "note.txt",
    ] {
        assert!(!diagnostics.contains(private));
    }
    let call = events
        .iter()
        .find(|event| event["type"] == "tool/call")
        .unwrap();
    assert_eq!(
        verify(&events)[0]["toolCalls"][0]["callId"],
        call["data"]["callId"]
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "assistant/chunk"
                && event["data"]["chunk"]["type"] == "block-end"
                && event["data"]["chunk"]["block"]["type"] == "tool-call")
            .count(),
        1
    );
}

#[tokio::test]
async fn responses_and_anthropic_distinguish_completed_intent_from_partial_tools_on_failure() {
    for anthropic in [false, true] {
        for complete in [false, true] {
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
                0,
            );
            let child = command(profile.path(), work.path())
                .arg("Observe failed intent.")
                .spawn()
                .unwrap();
            let call = next_call(&mut calls).await;
            let args = json!({"file_path":"must-not-write.txt","content":"PRIVATE_ARGUMENT"});
            if anthropic {
                call.event(json!({"type":"message_start","message":{"type":"message","role":"assistant","content":[],"usage":{"input_tokens":11,"output_tokens":0}}})).await;
                call.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"failed-tool","name":"write","input":args}})).await;
                if complete {
                    call.event(json!({"type":"content_block_stop","index":0}))
                        .await;
                }
                call.event(json!({"type":"error","error":{"type":"api_error","message":"PRIVATE_UPSTREAM"}})).await;
            } else {
                let item = json!({"id":"item-tool","type":"function_call","call_id":"failed-tool","name":"write","arguments":args.to_string(),"status":"in_progress"});
                call.event(
                    json!({"type":"response.output_item.added","output_index":0,"item":item}),
                )
                .await;
                if complete {
                    let mut done = item;
                    done["status"] = json!("completed");
                    call.event(
                        json!({"type":"response.output_item.done","output_index":0,"item":done}),
                    )
                    .await;
                }
                call.event(json!({"type":"response.failed","response":{"error":{"code":"server_error","message":"PRIVATE_UPSTREAM"},"usage":{"input_tokens":11,"output_tokens":0}}})).await;
            }
            drop(call);
            assert_eq!(finish(child).await.status.code(), Some(1));
            assert!(!work.path().join("must-not-write.txt").exists());
            let events = saved_events(profile.path(), &endpoint).await;
            let observed = verify(&events);
            assert_eq!(observed.as_array().unwrap().len(), 1);
            assert_eq!(observed[0]["outcome"], "error");
            assert_eq!(
                observed[0]["firstKind"], "tool-call",
                "anthropic {anthropic}, complete {complete}"
            );
            assert_eq!(
                observed[0]["toolCalls"].as_array().unwrap().len(),
                usize::from(complete)
            );
            let end = events
                .iter()
                .find(|event| event["type"] == "llm/call-end")
                .unwrap();
            assert_eq!(end["data"]["errorCode"], "SERVER");
            assert_eq!(end["data"]["usage"]["inputTokens"], 11);
            let diagnostics = json!(records(&events)).to_string();
            assert!(
                !diagnostics.contains("PRIVATE_UPSTREAM")
                    && !diagnostics.contains("PRIVATE_ARGUMENT")
            );
            assert!(!events.iter().any(|event| event["type"] == "tool/call"));
        }
    }
}

#[tokio::test]
async fn auxiliary_compaction_records_its_own_call_without_executing_or_billing_its_tools() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Auxiliary diagnostics</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, "openai-completions", 0);
    let child = command(profile.path(), work.path())
        .arg("OLD_BACKGROUND ".repeat(800))
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    let tools = first.payload["tools"].clone();
    report(&first, 100, 3).await;
    first.answer("Established.").await;
    assert_eq!(finish(child).await.status.code(), Some(0));
    let (id, _) = saved_session(profile.path(), &endpoint).await;
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    let command = tokio::spawn({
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
    assert_eq!(summary.payload["tools"], tools);
    assert_eq!(summary.payload["max_tokens"], 64);
    summary.event(json!({"choices":[{"delta":{"reasoning_content":"PRIVATE_SUMMARY_REASONING","content":"Keep the task."}}]})).await;
    report(&summary, 222, 23).await;
    mcp::tool_call(
        &summary,
        "summary-tool",
        "write",
        json!({"file_path":"must-not-write.txt","content":"PRIVATE_SUMMARY_ARGUMENT"}),
    )
    .await;
    let receipt = command.await.unwrap();
    assert_eq!(receipt["value"]["result"]["kind"], "success", "{receipt}");
    assert!(!work.path().join("must-not-write.txt").exists());
    let saved = history(&origin, &id).await;
    let events = history_events(&saved);
    let observed = verify(&events);
    assert_eq!(
        observed[1],
        serde_json::from_str::<Value>(include_str!("../snapshots/native-model-call-log.json"))
            .unwrap()["compaction"]
    );
    assert_eq!(
        saved["value"]["projections"]["values"]["tokenUsage"]["uncachedInputTokens"],
        100
    );
    assert_eq!(
        saved["value"]["projections"]["values"]["tokenUsage"]["outputTokens"],
        3
    );
    let diagnostics = json!(records(&events)).to_string();
    assert!(!diagnostics.contains("PRIVATE_SUMMARY") && !diagnostics.contains("Keep the task."));
    stop(child).await;
}

#[tokio::test]
async fn sdk_eof_closes_the_observed_stream_with_reported_usage_and_no_partial_tool_completion() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, "openai-completions", 0);
    let mut peer = Peer::configured("jsonrpc", profile.path());
    peer.send(1, "initialize", json!({"cwd":work.path()})).await;
    let initialized = peer.frame().await;
    assert!(initialized["result"].is_object(), "{initialized}");
    peer.send(2,"session/prompt",json!({"sessionId":"call-eof","contentBlocks":[{"type":"text","text":"Hold this stream."}]})).await;
    let held = next_call(&mut calls).await;
    held.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"partial","function":{"name":"write","arguments":"{\"file_path\":"}}]}}]})).await;
    report(&held, 55, 2).await;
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
    let events = saved_events(profile.path(), &endpoint).await;
    let observed = verify(&events);
    assert_eq!(observed[0]["outcome"], "aborted");
    assert_eq!(observed[0]["toolCalls"], json!([]));
    assert_eq!(
        observed[0]["usage"],
        json!({"inputTokens":55,"outputTokens":2})
    );
    assert!(!events.iter().any(|event| event["type"] == "tool/call"));
}

#[tokio::test]
async fn retries_have_separate_calls_while_step_usage_and_request_headers_keep_their_ownership() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, "openai-completions", 1);
    let child = command(profile.path(), work.path())
        .arg("Retry this call.")
        .spawn()
        .unwrap();
    let failed = next_call(&mut calls).await;
    failed
        .event(json!({"choices":[{"delta":{"content":"PRIVATE_DISCARDED"}}]}))
        .await;
    report(&failed, 95, 2).await;
    failed
        .event(json!({"error":{"type":"rate_limit_error","message":"PRIVATE_PROVIDER_ERROR"}}))
        .await;
    drop(failed);
    let recovered = next_call(&mut calls).await;
    assert!(!recovered.payload.to_string().contains("PRIVATE_DISCARDED"));
    report(&recovered, 101, 3).await;
    recovered.answer("Recovered.").await;
    assert_eq!(finish(child).await.status.code(), Some(0));
    let (id, events) = saved_session(profile.path(), &endpoint).await;
    let observed = verify(&events);
    assert_eq!(observed.as_array().unwrap().len(), 2);
    assert_eq!(observed[0]["outcome"], "error");
    assert_eq!(observed[1]["outcome"], "stop");
    assert_eq!(observed[0]["step"], 1);
    assert_eq!(observed[1]["step"], 1);
    assert_eq!(observed[0]["usage"]["inputTokens"], 95);
    assert_eq!(observed[1]["usage"]["inputTokens"], 101);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "request/header")
            .count(),
        1
    );
    let diagnostics = json!(records(&events)).to_string();
    assert!(!diagnostics.contains("PRIVATE_"));
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Retry usage</title>",
    )
    .unwrap();
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    assert_eq!(
        history(&origin, &id).await["value"]["projections"]["values"]["tokenUsage"]
            ["uncachedInputTokens"],
        101
    );
    stop(child).await;
}

#[tokio::test]
async fn live_disposal_finishes_the_existing_observation_and_leaves_later_calls_unobserved() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    fs::write(
        assets.path().join("index.html"),
        "<title>Live observer</title>",
    )
    .unwrap();
    configure(profile.path(), &endpoint, "openai-completions", 0);
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    let id = "live-observer";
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
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "first",
            prompt(id, "Observe this call.")
        )
        .await["ok"],
        true
    );
    let held = next_call(&mut calls).await;
    held.event(json!({"choices":[{"delta":{"content":"Before toggle."}}]}))
        .await;
    loop {
        if next_event(&mut mux).await["type"] == "llm/call-first-output" {
            break;
        }
    }
    let disabled = rpc(
        &origin,
        "pluginInventory/setEnabled",
        "disable",
        json!({"args":{"request":{"entryId":"hydra-native:model-call-log","enabled":false}}}),
    )
    .await;
    assert_eq!(disabled["value"]["restartRequired"], false, "{disabled}");
    held.finish().await;
    ended(&mut mux).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "second",
            prompt(id, "Skip this observation.")
        )
        .await["ok"],
        true
    );
    next_call(&mut calls).await.answer("Unobserved.").await;
    ended(&mut mux).await;
    let events = history_events(&history(&origin, id).await);
    assert_eq!(verify(&events).as_array().unwrap().len(), 1);
    let enabled = rpc(
        &origin,
        "pluginInventory/setEnabled",
        "enable",
        json!({"args":{"request":{"entryId":"hydra-native:model-call-log","enabled":true}}}),
    )
    .await;
    assert_eq!(enabled["value"]["restartRequired"], false, "{enabled}");
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "third",
            prompt(id, "Observe again.")
        )
        .await["ok"],
        true
    );
    next_call(&mut calls).await.answer("Observed.").await;
    ended(&mut mux).await;
    let events = history_events(&history(&origin, id).await);
    assert_eq!(verify(&events).as_array().unwrap().len(), 2);
    stop(child).await;
}

#[tokio::test]
async fn usage_only_error_and_length_completions_have_no_fabricated_first_output() {
    for length in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), &endpoint, "openai-completions", 0);
        let child = command(profile.path(), work.path())
            .arg("Usage only.")
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        report(&call, 10, 0).await;
        call.event(
            json!({"choices":[{"delta":{},"finish_reason":if length{"length"}else{"stop"}}]}),
        )
        .await;
        call.send("data: [DONE]\n\n").await;
        drop(call);
        assert_eq!(finish(child).await.status.code(), Some(1));
        let events = saved_events(profile.path(), &endpoint).await;
        let observed = verify(&events);
        assert_eq!(
            observed[0]["outcome"],
            if length { "max-tokens" } else { "error" }
        );
        assert!(observed[0]["firstKind"].is_null());
        assert_eq!(observed[0]["hasFirstText"], false);
        assert_eq!(observed[0]["toolCalls"], json!([]));
        if !length {
            assert_eq!(
                events
                    .iter()
                    .find(|event| event["type"] == "llm/call-end")
                    .unwrap()["data"]["errorCode"],
                "EMPTY_RESPONSE"
            );
        }
    }
}

#[tokio::test]
async fn auxiliary_consumer_failure_closes_diagnostics_and_releases_manual_maintenance() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Auxiliary failure</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, "openai-completions", 0);
    let seed = command(profile.path(), work.path())
        .arg("BACKGROUND ".repeat(1000))
        .spawn()
        .unwrap();
    next_call(&mut calls).await.answer("Established.").await;
    assert_eq!(finish(seed).await.status.code(), Some(0));
    let (id, _) = saved_session(profile.path(), &endpoint).await;
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    let request = tokio::spawn({
        let origin = origin.clone();
        let id = id.clone();
        async move {
            rpc(
                &origin,
                "commands/execute",
                "invalid-summary",
                json!({"args":{"agentId":id,"line":"/compact"}}),
            )
            .await
        }
    });
    let summary = next_call(&mut calls).await;
    summary.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"invalid","function":{"name":"","arguments":"{}"}}]}}]})).await;
    drop(summary);
    assert_eq!(request.await.unwrap()["value"]["result"]["kind"], "error");
    let events = history_events(&history(&origin, &id).await);
    let observed = verify(&events);
    assert_eq!(observed[1]["outcome"], "exception");
    assert!(observed[1]["firstKind"].is_null());
    assert_eq!(observed[1]["toolCalls"], json!([]));
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "after-failure",
            prompt(&id, "Continue.")
        )
        .await["ok"],
        true
    );
    next_call(&mut calls).await.answer("Continued.").await;
    ended(&mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn restored_diagnostics_allow_orphan_starts_and_reject_corrupt_complete_records_without_repair(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Diagnostic reads</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, "openai-completions", 0);
    let child = command(profile.path(), work.path())
        .arg("Persist diagnostics.")
        .spawn()
        .unwrap();
    next_call(&mut calls).await.answer("Persisted.").await;
    assert_eq!(finish(child).await.status.code(), Some(0));
    let (id, _) = saved_session(profile.path(), &endpoint).await;
    let path = transcript_path(profile.path(), &id);
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let rows: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut orphan = rows.clone();
    orphan.push(json!({"type":"llm/call-start","seq":rows.len()-1,"time":1,"data":{"provider":"fixture","model":MODEL_ID,"purpose":"auxiliary","messageCount":0,"systemChars":0,"tools":[]}}));
    let bytes: Vec<_> = orphan.into_iter().flat_map(checksummed_frame).collect();
    fs::write(&path, &bytes).unwrap();
    let (child, origin) = start_host(profile.path(), assets.path(), &endpoint).await;
    assert_eq!(history(&origin, &id).await["ok"], true);
    stop(child).await;
    assert_eq!(fs::read(&path).unwrap(), bytes);
    for mutation in 0..12 {
        let mut rows = rows.clone();
        let start = rows
            .iter()
            .position(|event| event["type"] == "llm/call-start")
            .unwrap();
        let first = rows
            .iter()
            .position(|event| event["type"] == "llm/call-first-output")
            .unwrap();
        let end = rows
            .iter()
            .position(|event| event["type"] == "llm/call-end")
            .unwrap();
        match mutation {
            0 => rows[end]["data"]["callSeq"] = json!(0),
            1 => rows[end]["data"]["model"] = json!("other"),
            2 => rows[first]["data"]["elapsedMs"] = json!(-1),
            3 => rows[end]["data"]["firstOutputMs"] = json!(9999999),
            4 => rows[end]["data"]["firstTextMs"] = json!(9999999),
            5 => rows[end]["data"]["usage"] = json!({"inputTokens":-1,"outputTokens":0}),
            6 => rows[start]["data"]["messageCount"] = Value::Null,
            7 => rows[start]["data"]["purpose"] = json!("invalid"),
            8 => {
                let mut duplicate = rows[end].clone();
                duplicate["seq"] = json!(rows.len() - 1);
                rows.push(duplicate);
            }
            9 => rows[end]["data"]["outcome"] = json!("invalid"),
            10 => rows[end]["data"]["toolCalls"] = json!("invalid"),
            _ => rows[start]["data"]["turn"] = Value::Null,
        }
        let bytes: Vec<_> = rows.into_iter().flat_map(checksummed_frame).collect();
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
