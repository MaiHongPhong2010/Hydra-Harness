//! Run account model selection, Codex streaming, discovery and replay through the real Host.

use super::super::responses;
use super::*;

#[path = "rust-host-codex.rs"]
mod sockets;

#[tokio::test]
async fn codex_sse_processing_tier_records_the_provider_reported_fallback() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/codex/responses").await;
    configure(
        profile.path(),
        endpoint.strip_suffix("/codex/responses").unwrap(),
        "http://127.0.0.1:1",
        &["alice"],
        9000000000000,
    );
    let file = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    settings["llm-speed"] = json!({"tier":"priority"});
    private_document(&file, &settings.to_string());
    let child = command(profile.path(), work.path())
        .arg("Use configured processing.")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    assert_eq!(call.payload["service_tier"], "priority");
    let item = responses::message("tier", "Codex fallback.");
    responses::added(&call, 0, &item).await;
    responses::done(&call, 0, &item).await;
    call.event(json!({"type":"response.done","response":{"status":"completed","service_tier":"default","output":[item]}})).await;
    drop(call);
    assert_eq!(finish(child).await.status.code(), Some(0));
    let events = saved_events(profile.path(), &endpoint).await;
    let header = &events
        .iter()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"];
    assert_eq!(header["config"]["serviceTier"], "priority");
    assert_eq!(header["config"]["requestedServiceTier"], "priority");
    assert_eq!(header["adapterDefaults"]["serviceTier"], true);
    let finish = &events
        .iter()
        .find(|event| {
            event["type"] == "assistant/chunk" && event["data"]["chunk"]["type"] == "finish"
        })
        .unwrap()["data"]["chunk"];
    assert_eq!(finish["serviceTier"], "default");
}

#[tokio::test]
async fn codex_usage_reaches_committed_chunks_and_finalized_assistant_metadata() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/codex/responses").await;
    configure(
        profile.path(),
        endpoint.strip_suffix("/codex/responses").unwrap(),
        "http://127.0.0.1:1",
        &["alice"],
        9000000000000,
    );
    let child = command(profile.path(), work.path())
        .arg("Report account usage.")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    let item = responses::message("usage", "Recorded.");
    responses::added(&call, 0, &item).await;
    responses::done(&call, 0, &item).await;
    call.event(json!({"type":"response.done","response":{"status":"completed","output":[item],"usage":{"input_tokens":41,"output_tokens":19,"input_tokens_details":{"cached_tokens":13,"cache_write_tokens":17},"output_tokens_details":{"reasoning_tokens":7}}}})).await;
    drop(call);
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    let events = saved_events(profile.path(), &endpoint).await;
    let expected = json!({"inputTokens":11,"outputTokens":19,"cacheReadTokens":13,"cacheWriteTokens":17,"reasoningTokens":7});
    assert_eq!(
        events
            .iter()
            .find(|e| e["type"] == "assistant/chunk" && e["data"]["chunk"]["type"] == "usage")
            .unwrap()["data"]["chunk"]["usage"],
        expected
    );
    assert_eq!(
        events
            .iter()
            .find(|e| e["type"] == "assistant/message")
            .unwrap()["data"]["usage"],
        expected
    );
}

fn configure(profile: &Path, model_base: &str, issuer: &str, users: &[&str], expires: u64) {
    let accounts=users.iter().map(|user|json!({"id":format!("workspace:{user}"),"label":user,"credential":{
        "type":"oauth","access":token(user,&format!("{user}@fixture.invalid")),"refresh":format!("{user}-private-refresh"),
        "expires":expires,"accountId":"workspace","hydraNativeAuth":{"issuerURL":issuer,"usageURL":format!("{issuer}/wham"),"clientId":"app_EMoamEEZ73f0CkXaXp7hrann"}
    }})).collect::<Vec<_>>();
    private_document(
        &profile.join(".credentials.yaml"),
        &json!({"version":1,"refs":{"SIBLING_KEY":"retained"},"records":{
            KEY:{"kind":"grant","payload":{"version":1,"accounts":accounts}}
        }})
        .to_string(),
    );
    private_document(&profile.join("settings.yaml"),&json!({
        "llm-account-auth":{"providers":{"chatgpt":{"endpoint":model_base,"retryPolicy":{"mode":"normal","maxRetries":0},"transport":"sse","models":[{"id":MODEL_ID,"maxTokens":256}]}}},
        "authorization":{"chatgpt":{"issuerURL":issuer,"usageURL":format!("{issuer}/wham")}},
        "agent-default-model":{"provider":"chatgpt","model":MODEL_ID}
    }).to_string());
}

fn command(profile: &Path, cwd: &Path) -> Command {
    let mut command = headless(profile, cwd, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}

fn user(call: &ModelCall) -> String {
    for user in ["alice", "bob"] {
        if call.authorization
            == Some(format!(
                "Bearer {}",
                token(user, &format!("{user}@fixture.invalid"))
            ))
        {
            return user.into();
        }
    }
    panic!("unexpected account credential")
}

#[tokio::test]
async fn codex_retry_policy_discards_partial_output_and_recovers_inside_the_same_step() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/codex/responses").await;
    configure(
        profile.path(),
        endpoint.strip_suffix("/codex/responses").unwrap(),
        "http://127.0.0.1:1",
        &["alice"],
        9000000000000,
    );
    let settings = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    config["llm-account-auth"]["providers"]["chatgpt"]["retryPolicy"] = json!({"mode":"normal","maxRetries":1,"backoff":{"initialDelayMs":1,"maxDelayMs":1,"jitterRatio":0}});
    private_document(&settings, &config.to_string());
    let credentials = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    let original = first.payload.clone();
    let partial = responses::message("msg_failed", "Discard failed Codex output");
    responses::added(&first, 0, &partial).await;
    first.event(json!({"type":"response.output_text.delta","output_index":0,"item_id":"msg_failed","content_index":0,"delta":"Discard failed Codex output"})).await;
    first
        .event(json!({"type":"error","code":"server_error","message":"private provider failure"}))
        .await;
    drop(first);
    let second = next_call(&mut calls).await;
    assert_eq!(second.payload, original);
    let message = responses::message("msg_recovered", "Recovered Codex.");
    responses::added(&second, 0, &message).await;
    responses::done(&second, 0, &message).await;
    second
        .event(json!({"type":"response.done","response":{"status":"completed","output":[message]}}))
        .await;
    drop(second);
    let output = finish(child).await;
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"Recovered Codex.\n");
    let events = saved_events(profile.path(), &endpoint).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "step/start")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "step/end")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "assistant/message")
            .count(),
        1
    );
    let retry = events
        .iter()
        .find(|event| event["type"] == "llm/retry")
        .unwrap();
    assert_eq!(retry["data"]["provider"], "chatgpt");
    assert_eq!(retry["data"]["failure"]["code"], "SERVER");
    assert!(events
        .iter()
        .any(|event| event["type"] == "llm/retry-started"));
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        credentials
    );
}

#[tokio::test]
async fn codex_accounts_rotate_tools_and_reopen_canonical_history_without_signed_state() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/backend-api/codex/responses").await;
    let base = endpoint.strip_suffix("/codex/responses").unwrap();
    configure(
        profile.path(),
        base,
        "http://127.0.0.1:1",
        &["alice", "bob"],
        9000000000000,
    );
    let original = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let child = command(profile.path(), work.path())
        .arg("save a note")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(user(&first), "alice");
    assert_eq!(first.headers["chatgpt-account-id"], "workspace");
    assert_eq!(first.headers["originator"], "pi");
    assert_eq!(first.headers["openai-beta"], "responses=experimental");
    assert_eq!(
        first.headers["session-id"].to_str().unwrap(),
        first.payload["prompt_cache_key"].as_str().unwrap()
    );
    assert_eq!(
        first.headers["x-client-request-id"],
        first.headers["session-id"]
    );
    assert!(first.payload["instructions"]
        .as_str()
        .is_some_and(|text| !text.is_empty()));
    assert_eq!(first.payload["store"], false);
    assert_eq!(first.payload["parallel_tool_calls"], true);
    assert_eq!(first.payload["text"], json!({"verbosity":"low"}));
    assert!(first.payload.get("max_output_tokens").is_none());
    assert!(first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|tool| tool["strict"].is_null()));
    let reasoning = json!({"id":"rs_private","type":"reasoning","summary":[{"type":"summary_text","text":"Plan the note."}],"encrypted_content":"private-signed-state"});
    let function = json!({"id":"fc_private","type":"function_call","status":"completed","call_id":"call_note","name":"write","arguments":r#"{"file_path":"note.txt","content":"account tool saved"}"#});
    for (index, item) in [&reasoning, &function].into_iter().enumerate() {
        responses::added(&first, index, item).await;
        responses::done(&first, index, item).await;
    }
    first.event(json!({"type":"response.done","response":{"status":"completed","output":[reasoning,function]}})).await;
    drop(first);
    let second = next_call(&mut calls).await;
    assert_eq!(user(&second), "bob");
    assert_eq!(
        fs::read_to_string(work.path().join("note.txt")).unwrap(),
        "account tool saved"
    );
    let input = responses::without_time_context(&second.payload["input"]);
    let call = input
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap();
    assert_eq!(call["call_id"], "call_note");
    assert!(call.get("id").is_none());
    assert_eq!(input.last().unwrap()["call_id"], "call_note");
    assert!(!second.payload.to_string().contains("private-signed-state"));
    assert!(!second.payload.to_string().contains("fc_private"));
    responses::answer(&second, "msg_saved", "Note saved.").await;
    drop(second);
    let result = finish(child).await;
    assert!(result.status.success(), "{:?}", result.stderr);
    assert_eq!(result.stdout, b"Note saved.\n");
    assert!(result.stderr.is_empty());
    let (session, events) = saved_session(profile.path(), &endpoint).await;
    let transcript = events
        .iter()
        .filter_map(|event| match event["type"].as_str()? {
            "assistant/message" => Some(json!([
                "assistant",
                event["data"]["message"]["content"],
                event["data"]["message"]["source"]["replayState"]["response"]["kind"]
            ])),
            "tool/call" => Some(json!([
                "tool",
                event["data"]["callId"],
                event["data"]["name"]
            ])),
            "turn/end" => Some(json!(["end", event["data"]["reason"]["kind"]])),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        json!(transcript),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-chatgpt-turn.json"))
            .unwrap()
    );
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("private-refresh"));
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    responses::prompt(&mut peer, &session).await;
    let resumed = next_call(&mut calls).await;
    assert_eq!(user(&resumed), "alice");
    assert!(!resumed.payload.to_string().contains("private-signed-state"));
    assert!(!resumed.payload.to_string().contains("msg_saved"));
    assert!(resumed.payload.to_string().contains("Note saved."));
    responses::answer(&resumed, "msg_reopened", "Remembered.").await;
    drop(resumed);
    let resumed = responses::idle(&mut peer).await;
    assert!(resumed
        .iter()
        .any(|event| event["type"] == "assistant/message"));
    peer.eof().await;
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        original
    );
}

#[tokio::test]
async fn codex_retries_another_account_only_before_visible_output_and_never_dispatches_partial_tools(
) {
    for visible in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/codex/responses").await;
        configure(
            profile.path(),
            endpoint.strip_suffix("/codex/responses").unwrap(),
            "http://127.0.0.1:1",
            &["alice", "bob"],
            9000000000000,
        );
        let child = command(profile.path(), work.path())
            .arg("save a note")
            .spawn()
            .unwrap();
        let first = next_call(&mut calls).await;
        assert_eq!(user(&first), "alice");
        if visible {
            let function = json!({"id":"fc_partial","type":"function_call","call_id":"call_partial","name":"write","arguments":""});
            responses::added(&first, 0, &function).await;
            first.event(json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"fc_partial","delta":r#"{"file_path":"partial.txt","content":"never"}"#})).await;
        }
        first
            .event(json!({"type":"error","message":"private-provider-error"}))
            .await;
        drop(first);
        if !visible {
            let next = next_call(&mut calls).await;
            assert_eq!(user(&next), "bob");
            responses::answer(&next, "msg_fallback", "Fallback worked.").await;
            drop(next);
        }
        let result = finish(child).await;
        assert_eq!(result.status.success(), !visible);
        assert!(!work.path().join("partial.txt").exists());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("private-provider-error"));
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn codex_discovery_refreshes_the_first_saved_account_and_refuses_draft_token_destinations() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    configure(profile.path(), &base, &base, &["alice", "bob"], 0);
    fs::write(
        frontend.path().join("index.html"),
        "<title>Listing probe</title>",
    )
    .unwrap();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let request = {
        let origin = origin.clone();
        tokio::spawn(async move {
            rpc(
                &origin,
                "llm.discoverModels",
                "listing",
                json!({"settingsNs":"llm-account-auth","provider":"chatgpt"}),
            )
            .await
        })
    };
    let refresh = call(&mut calls).await;
    assert_eq!(refresh.path, "/oauth/token");
    assert_eq!(refresh.body["refresh_token"], "alice-private-refresh");
    refresh.respond(200,json!({"access_token":token("alice","alice@fixture.invalid"),"refresh_token":"alice-rotated-private-refresh","expires_in":3600}));
    let listing = call(&mut calls).await;
    assert_eq!(listing.path, "/codex/models");
    assert_eq!(listing.query.as_deref(), Some("client_version=1.0.0"));
    assert_eq!(listing.account.as_deref(), Some("workspace"));
    assert_eq!(
        listing.authorization,
        Some(format!(
            "Bearer {}",
            token("alice", "alice@fixture.invalid")
        ))
    );
    listing.respond(200,json!({"models":[{"slug":"live-model","display_name":"Live model","context_window":24000,"max_output_tokens":12000,"input_modalities":["text","image","image","audio"]},{"id":"hidden","visibility":"hidden"},{"id":"disabled","supported_in_api":false},{"id":"live-model"}]}));
    let result = request.await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["value"],
        json!({"models":[{"id":"live-model","name":"Live model","contextWindow":24000,"maxTokens":12000,"inputModalities":["text","image"]}]})
    );
    for overrides in [
        json!({"baseURL":"https://other.invalid"}),
        json!({"apiKey":"private-key"}),
        json!({"api":"openai-responses"}),
    ] {
        let mut payload = json!({"settingsNs":"llm-account-auth","provider":"chatgpt"});
        payload
            .as_object_mut()
            .unwrap()
            .extend(overrides.as_object().unwrap().clone());
        assert_eq!(
            rpc(&origin, "llm.discoverModels", "refused", payload).await["ok"],
            false
        );
    }
    assert!(calls.try_recv().is_err());
    let saved = fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap();
    assert!(saved.contains("alice-rotated-private-refresh"));
    assert!(saved.contains("bob-private-refresh"));
    assert!(saved.contains("retained"));
    stop(child).await;
}

#[tokio::test]
async fn codex_model_refresh_commits_before_generation_and_cancellation_prevents_late_publication()
{
    for cancelled in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut models) = start_model_at(&[MODEL_ID], "/codex/responses").await;
        let (base, mut calls) = issuer().await;
        configure(
            profile.path(),
            endpoint.strip_suffix("/codex/responses").unwrap(),
            &base,
            &["alice"],
            0,
        );
        let credentials = profile.path().join(".credentials.yaml");
        let original = fs::read(&credentials).unwrap();
        let mut peer = responses::initialized(profile.path(), work.path()).await;
        responses::prompt(&mut peer, "account-refresh").await;
        let refresh = call(&mut calls).await;
        assert_eq!(refresh.path, "/oauth/token");
        assert_eq!(refresh.body["refresh_token"], "alice-private-refresh");
        if cancelled {
            peer.eof().await;
            refresh.respond(200,json!({"access_token":token("alice","alice@fixture.invalid"),"refresh_token":"late-private-refresh","expires_in":3600}));
            assert_eq!(fs::read(&credentials).unwrap(), original);
            assert!(models.try_recv().is_err());
            continue;
        }
        refresh.respond(200,json!({"access_token":token("alice","alice@fixture.invalid"),"refresh_token":"rotated-private-refresh","expires_in":3600}));
        let model = next_call(&mut models).await;
        assert_eq!(user(&model), "alice");
        assert!(fs::read_to_string(&credentials)
            .unwrap()
            .contains("rotated-private-refresh"));
        responses::answer(&model, "msg_refreshed", "Refreshed.").await;
        drop(model);
        responses::idle(&mut peer).await;
        peer.eof().await;
    }
}

#[tokio::test]
async fn codex_profile_controls_fail_before_io_and_saved_catalog_remains_editable() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    configure(profile.path(), &base, &base, &["alice"], 9000000000000);
    fs::write(
        frontend.path().join("index.html"),
        "<title>Profile controls</title>",
    )
    .unwrap();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let settings = profile.path().join("settings.yaml");
    let original = fs::read(&settings).unwrap();
    for (field, value) in [
        ("transport", json!("grpc")),
        ("timeoutMs", json!(0)),
        ("streamIdleTimeoutMs", json!(-1)),
        ("endpoint", json!("https://user:private@fixture.invalid")),
        ("cacheRetention", json!("unknown")),
        ("retryPolicy", json!({})),
        ("defaultMaxTokens", json!(9007199254740992u64)),
    ] {
        let result=rpc(&origin,"settings.mutate","invalid",json!({"ns":"llm-account-auth","expectedRevision":0,"ops":[{"op":"set","path":["providers","chatgpt",field],"value":value}]})).await;
        assert_eq!(result["error"]["code"], "settings-rejected", "{result}");
        assert_eq!(fs::read(&settings).unwrap(), original);
    }
    let result=rpc(&origin,"settings.mutate","valid",json!({"ns":"llm-account-auth","expectedRevision":0,"ops":[{"op":"set","path":["providers","chatgpt","cacheRetention"],"value":"none"}]})).await;
    assert_eq!(result["ok"], true, "{result}");
    let before = fs::read(&settings).unwrap();
    let stale=rpc(&origin,"settings.mutate","stale",json!({"ns":"llm-account-auth","expectedRevision":0,"ops":[{"op":"set","path":["providers","chatgpt","cacheRetention"],"value":"short"}]})).await;
    assert_eq!(stale["error"]["code"], "settings-conflict");
    assert_eq!(fs::read(&settings).unwrap(), before);
    let models = rpc(&origin, "llm.models", "models", json!({})).await;
    assert_eq!(models["ok"], true, "{models}");
    assert!(models["value"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .any(|group| group["id"] == "chatgpt"));
    let providers = rpc(&origin, "llm.providers", "providers", json!({})).await;
    assert!(providers["value"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["provider"] == "chatgpt"
            && entry["settingsNs"] == "llm-account-auth"
            && entry["active"] == true));
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn codex_reasoning_and_cache_settings_reach_the_request_and_idle_timeout_closes_the_turn() {
    for stalled in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(&["gpt-5.4"], "/codex/responses").await;
        configure(
            profile.path(),
            endpoint.strip_suffix("/codex/responses").unwrap(),
            "http://127.0.0.1:1",
            &["alice"],
            9000000000000,
        );
        let settings = profile.path().join("settings.yaml");
        let mut config: Value =
            serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        config["llm-account-auth"]["providers"]["chatgpt"] = json!({"retryPolicy":{"mode":"normal","maxRetries":0},"endpoint":endpoint,"models":[{"id":"gpt-5.4"}],"reasoning":"minimal","transport":"sse","cacheRetention":"none","timeoutMs":3000,"streamIdleTimeoutMs":250});
        config["agent-default-model"]["model"] = json!("gpt-5.4");
        private_document(&settings, &config.to_string());
        let child = command(profile.path(), work.path())
            .arg("hello")
            .spawn()
            .unwrap();
        let model = next_call(&mut calls).await;
        assert_eq!(
            model.payload["reasoning"],
            json!({"effort":"low","summary":"auto"})
        );
        assert!(model.payload.get("prompt_cache_key").is_none());
        assert!(model.headers.get("session-id").is_none());
        assert!(model.headers.get("x-client-request-id").is_none());
        if !stalled {
            responses::answer(&model, "msg_reasoned", "Answered.").await;
        }
        let result = finish(child).await;
        assert_eq!(result.status.success(), !stalled, "{:?}", result.stderr);
        if !stalled {
            assert_eq!(result.stdout, b"Answered.\n");
        }
        drop(model);
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn codex_missing_accounts_and_explicit_output_caps_fail_before_provider_io() {
    for missing in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (base, mut calls) = issuer().await;
        configure(profile.path(), &base, &base, &["alice"], 9000000000000);
        if missing {
            private_document(
                &profile.path().join(".credentials.yaml"),
                "version: 1\nrefs: {}\nrecords: {}\n",
            );
        }
        let mut peer = super::super::super::jsonrpc::Peer::configured("jsonrpc", profile.path());
        let mut initialize = json!({"cwd":work.path()});
        if !missing {
            initialize["maxTokens"] = json!(64);
        }
        peer.send(1, "initialize", initialize).await;
        let initialized = peer.frame().await;
        if missing {
            assert!(initialized.get("error").is_some());
        } else {
            assert!(initialized.get("error").is_none());
            responses::prompt(&mut peer, "output-cap").await;
            let events = responses::idle(&mut peer).await;
            assert!(events
                .iter()
                .any(|event| event["type"] == "turn/end"
                    && event["data"]["reason"]["kind"] == "error"));
            assert!(serde_json::to_string(&events)
                .unwrap()
                .contains("output token cap"));
        }
        peer.eof().await;
        assert!(calls.try_recv().is_err());
    }
}
