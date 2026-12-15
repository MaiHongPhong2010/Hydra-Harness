//! Exercise the dedicated provider through actual native Headless, SDK and Web processes.

use super::*;

const PROVIDER: &str = "deepseek-official";
const KEY: &str = "HYDRA_DEEPSEEK_FIXTURE_KEY";

fn seed(profile: &Path, endpoint: &str, fields: Value) {
    let mut config = json!({"baseURL":endpoint.strip_suffix("/chat/completions").unwrap(),
        "apiKeyEnv":KEY,"retryPolicy":{"mode":"normal","maxRetries":0}});
    config
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    private_document(
        &profile.join(".env"),
        &format!("{KEY}=fixture-deepseek-key\n"),
    );
    private_document(
        &profile.join("settings.yaml"),
        &json!({"llm-deepseek":config,
        "agent-default-model":{"provider":PROVIDER,"model":MODEL_ID},
        "plugins":{"enabled":{"hydra-native:compaction":false}}})
        .to_string(),
    );
    fixture_title_composition(profile);
}

fn command(profile: &Path, work: &Path) -> Command {
    let mut command = headless(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove(KEY)
        .env_remove("DEEPSEEK_BASE_URL");
    command
}

async fn web(profile: &Path, assets: &Path) -> (Child, String) {
    fs::write(assets.join("index.html"), "<title>DeepSeek fixture</title>").unwrap();
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove(KEY)
        .env_remove("DEEPSEEK_BASE_URL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

fn headers(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| event["type"] == "request/header")
        .map(|event| event["data"]["header"].clone())
        .collect()
}

async fn completed(origin: &str, id: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history_events(
                &rpc(
                    origin,
                    "session.history",
                    "history",
                    json!({"sessionId":id}),
                )
                .await,
            );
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

#[tokio::test]
async fn dedicated_headless_tools_snapshot_and_sdk_caps_replay_without_node() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(profile.path(), &endpoint, json!({"models":[]}));
    let child = command(profile.path(), work.path())
        .arg("make a checklist")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(
        first.authorization.as_deref(),
        Some("Bearer fixture-deepseek-key")
    );
    assert_eq!(first.payload["max_tokens"], 256000);
    assert_eq!(first.payload["thinking"], json!({"type":"enabled"}));
    assert_eq!(first.payload["reasoning_effort"], "high");
    assert_eq!(
        first.payload["stream_options"],
        json!({"include_usage":true})
    );
    let identity = first.headers["x-hydra-harness-user-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let session = first.headers["x-hydra-harness-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(identity.len(), 36);
    assert_eq!(
        fs::read_to_string(profile.path().join(".anonymous-user-id")).unwrap(),
        format!("{identity}\n")
    );
    assert!(!first.headers.contains_key("x-hydra-harness-compact"));
    assert!(!first.payload.to_string().contains(&identity));
    first
        .event(json!({"choices":[{"delta":{"reasoning_content":"Keep this thought."}}]}))
        .await;
    mcp::tool_call(&first, "deep-todo", "todo_write", json!({"todos":[]})).await;
    drop(first);
    let next = next_call(&mut calls).await;
    let prior = next.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["role"] == "assistant")
        .unwrap();
    assert_eq!(prior["content"], "");
    assert_eq!(prior["reasoning_content"], "Keep this thought.");
    assert!(prior.get("hydraReasoning").is_none());
    next.event(
        json!({"choices":[{"delta":{"reasoning_content":"Checked.","content":"Checklist saved."}}],
        "usage":{"prompt_tokens":11,"prompt_cache_hit_tokens":3,"completion_tokens":4}}),
    )
    .await;
    next.finish().await;
    let output = finish(child).await;
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"Checklist saved.\n");
    let events = saved_events(profile.path(), &endpoint).await;
    let requests = headers(&events);
    let observed = json!({"requests":requests.iter().map(|row|json!({"config":row["config"],"adapterDefaults":row["adapterDefaults"]})).collect::<Vec<_>>(),
        "assistant":events.iter().filter(|event|event["type"]=="assistant/message").map(|event|event["data"]["message"]["content"].clone()).collect::<Vec<_>>(),
        "toolResults":events.iter().filter(|event|event["type"]=="tool/result").count()});
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-deepseek-turn.json"))
            .unwrap()
    );
    let mut peer = super::super::jsonrpc::Peer::configured("jsonrpc", profile.path());
    peer.send(
        1,
        "initialize",
        json!({"cwd":work.path(),"maxTokens":300001}),
    )
    .await;
    assert!(peer.frame().await.get("error").is_none());
    responses::prompt(&mut peer, &session).await;
    let resumed = next_call(&mut calls).await;
    assert_eq!(resumed.payload["max_tokens"], 300001);
    assert_eq!(resumed.headers["x-hydra-harness-user-id"], identity);
    assert!(resumed.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["reasoning_content"] == "Checked."));
    resumed.answer("Resumed.").await;
    let events = responses::idle(&mut peer).await;
    assert!(headers(&events)[0]["adapterDefaults"]
        .get("maxTokens")
        .is_none());
    peer.eof().await;
}

#[tokio::test]
async fn reasoning_only_history_survives_and_identity_is_memoized_until_restart() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(profile.path(), &endpoint, json!({}));
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    responses::prompt(&mut peer, "deepseek-reasoning-only").await;
    let first = next_call(&mut calls).await;
    let identity = first.headers["x-hydra-harness-user-id"].clone();
    first
        .event(json!({"choices":[{"delta":{"reasoning_content":"Reasoning without text."}}]}))
        .await;
    first.finish().await;
    responses::idle(&mut peer).await;
    fs::remove_file(profile.path().join(".anonymous-user-id")).unwrap();
    responses::prompt(&mut peer, "deepseek-reasoning-only").await;
    let next = next_call(&mut calls).await;
    assert_eq!(next.headers["x-hydra-harness-user-id"], identity);
    let prior = next.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["role"] == "assistant")
        .unwrap();
    assert_eq!(prior["content"], "");
    assert_eq!(prior["reasoning_content"], "Reasoning without text.");
    next.answer("Continued.").await;
    responses::idle(&mut peer).await;
    peer.eof().await;
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    responses::prompt(&mut peer, "deepseek-reasoning-only").await;
    let restarted = next_call(&mut calls).await;
    assert_ne!(restarted.headers["x-hydra-harness-user-id"], identity);
    restarted.answer("Restarted.").await;
    responses::idle(&mut peer).await;
    peer.eof().await;
}

#[tokio::test]
async fn sse_framing_all_choices_late_usage_and_typed_failures() {
    for (sse,expected,text) in [
        ("\u{feff}: heartbeat\rdata: {\"choices\":[{\"delta\":{\"content\":\"one\"}},{\"delta\":{\"content\":\"two\"}}]}\r\rdata: [DONE]\r\r",None,"onetwo\n"),
        ("data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"length\"}]}\n\ndata: {\"usage\":{\"prompt_tokens\":8,\"prompt_tokens_details\":{\"cached_tokens\":2,\"cache_write_tokens\":20},\"completion_tokens\":3},\"choices\":[]}\n\ndata: [DONE]\n\n",None,"done\n"),
        ("data: {\"choices\":[{\"delta\":{\"content\":\"tail\"}}]}\n\ndata: [DONE]",Some("STREAM_CLOSED"),""),
        ("data: invalid\n\n",Some("MALFORMED_RESPONSE"),""),
        ("data: [DONE]\n\n",Some("EMPTY_RESPONSE"),""),
        ("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\ndata: [DONE]\n\n",Some("CONTENT_FILTER"),""),
        ("data: {\"choices\":[{\"delta\":{\"content\":\"bad\"}}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":0,\"prompt_cache_hit_tokens\":2}}\n\ndata: [DONE]\n\n",Some("PROTOCOL"),""),
    ] {
        let profile=tempfile::tempdir().unwrap();let work=tempfile::tempdir().unwrap();
        let (endpoint,mut calls)=start_model().await;seed(profile.path(),&endpoint,json!({}));
        let child=command(profile.path(),work.path()).arg("SSE case").spawn().unwrap();
        let call=next_call(&mut calls).await;call.send(sse).await;drop(call);
        let output=finish(child).await;assert_eq!(output.status.success(),expected.is_none() && text!="done\n","{sse}: {:?}",output.stderr);
        if expected.is_none(){assert_eq!(output.stdout,text.as_bytes());}
        let events=saved_events(profile.path(),&endpoint).await;
        if let Some(expected)=expected {
            assert_eq!(events.last().unwrap()["data"]["reason"]["error"]["code"],expected,"{events:?}");
        } else if text=="done\n" {
            assert_eq!(events.last().unwrap()["data"]["reason"]["kind"],"max-tokens");
            let usage=events.iter().find(|event|event["type"]=="assistant/chunk" && event["data"]["chunk"]["type"]=="usage").unwrap();
            assert_eq!(usage["data"]["chunk"]["usage"],json!({"inputTokens":6,"outputTokens":3,"cacheReadTokens":2}));
        }
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn http_quota_context_and_retry_hints_are_typed_without_private_bodies() {
    for (status, message, expected) in [
        (401, "insufficient quota", "AUTH"),
        (413, "insufficient quota", "INVALID_REQUEST"),
        (429, "insufficient quota", "QUOTA"),
        (500, "out of budget", "QUOTA"),
        (429, "slow down", "RATE_LIMIT"),
        (
            400,
            "maximum context length is 100",
            "CONTEXT_WINDOW_EXCEEDED",
        ),
        (
            400,
            "prompt is too long for this model",
            "CONTEXT_WINDOW_EXCEEDED",
        ),
        (400, "ordinary bad request", "INVALID_REQUEST"),
        (502, "private detail", "SERVER"),
        (600, "private detail", "SERVER"),
        (404, "private detail", "HTTP_404"),
        (400, "éinsufficient\u{a0}quotaé", "QUOTA"),
        (400, "prompt is not too long", "INVALID_REQUEST"),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = retry::http_model().await;
        seed(profile.path(), &endpoint, json!({}));
        let child = command(profile.path(), work.path())
            .arg("HTTP case")
            .spawn()
            .unwrap();
        let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
        assert_eq!(call.headers["authorization"], "Bearer fixture-deepseek-key");
        call.respond(
            status,
            vec![
                ("retry-after".into(), "2".into()),
                ("retry-after-ms".into(), "5".into()),
                ("x-deepseek-request-id".into(), "fixture-request".into()),
            ],
            json!({"error":{"message":message},"private":"NEVER_EXPOSE_THIS"}).to_string(),
        );
        let output = finish(child).await;
        assert!(!output.status.success());
        let events = saved_events(profile.path(), &endpoint).await;
        let failure = &events
            .iter()
            .find(|event| {
                event["type"] == "assistant/chunk"
                    && event["data"]["chunk"]["reason"]["kind"] == "error"
            })
            .unwrap()["data"]["chunk"]["reason"]["failure"];
        assert_eq!(failure["code"], expected, "{failure}");
        assert_eq!(failure["status"], status);
        assert_eq!(failure["providerRetryAfterMs"].as_f64(), Some(2000.0));
        assert_eq!(failure["providerRequestId"], "fixture-request");
        assert!(!json!(events).to_string().contains("NEVER_EXPOSE_THIS"));
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn advisory_catalog_thinking_lock_and_draft_discovery_use_saved_route_only() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (base, mut listings) = start_listing().await;
    seed(
        profile.path(),
        &format!("{base}/chat/completions"),
        json!({"thinking":"disabled"}),
    );
    let (child, origin) = web(profile.path(), assets.path()).await;
    let models = rpc(&origin, "llm.models", "models", json!({})).await;
    let rows = model_group(&models, PROVIDER)["models"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows
        .iter()
        .any(|row| row["id"] == "deepseek-flash"
            && row["inputModalities"] == json!(["text", "image"])));
    assert_eq!(
        rows[0]["reasoning"],
        json!({"efforts":[{"id":"off","name":"Off"}],"defaultEffort":"off"})
    );
    assert!(rows[0].get("contextWindow").is_none());
    assert!(rows[0].get("maxTokens").is_none());
    let result = rpc(
        &origin,
        "llm.discoverModels",
        "list",
        json!({"settingsNs":"llm-deepseek","provider":PROVIDER}),
    )
    .await;
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-provider-discovery.json")).unwrap();
    assert_eq!(result["value"], json!({"models":expected}));
    assert_eq!(
        timeout(WAIT, listings.recv()).await.unwrap().unwrap(),
        ("/models".into(), Some("Bearer fixture-deepseek-key".into()))
    );
    let draft = rpc(
        &origin,
        "llm.discoverModels",
        "draft",
        json!({"settingsNs":"llm-deepseek","baseURL":format!("{base}/different")}),
    )
    .await;
    assert_eq!(draft["ok"], false);
    assert!(listings.try_recv().is_err());
    let draft=rpc(&origin,"llm.discoverModels","draft-key",json!({"settingsNs":"llm-deepseek","baseURL":format!("{base}/different"),"apiKey":"fixture-draft-key","proxy":""})).await;
    assert_eq!(draft["ok"], true, "{draft}");
    assert_eq!(
        timeout(WAIT, listings.recv()).await.unwrap().unwrap(),
        (
            "/different/models".into(),
            Some("Bearer fixture-draft-key".into())
        )
    );
    assert!(!profile.path().join(".anonymous-user-id").exists());
    let described = rpc(&origin, "settings.describe", "describe", json!({})).await;
    let ns = described["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ns| ns["ns"] == "llm-deepseek")
        .unwrap();
    let invalid=rpc(&origin,"settings.mutate","invalid",json!({"ns":"llm-deepseek","expectedRevision":ns["revision"],"ops":[{"op":"set","path":["reasoningEffort"],"value":"high"}]})).await;
    assert_eq!(invalid["error"]["code"], "settings-rejected");
    stop(child).await;
}

#[tokio::test]
async fn missing_primary_key_rotates_with_logged_retry_and_never_creates_identity_without_a_key() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(
        profile.path(),
        &endpoint,
        json!({"apiKeyEnv":"HYDRA_DEEPSEEK_MISSING","apiKeyFallbackEnvs":[KEY,KEY],"reasoningEffort":"off"}),
    );
    let child = command(profile.path(), work.path())
        .env_remove("HYDRA_DEEPSEEK_MISSING")
        .arg("rotate the key")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    assert_eq!(call.payload["thinking"], json!({"type":"disabled"}));
    assert!(call.payload.get("reasoning_effort").is_none());
    call.answer("Key rotated.").await;
    let output = finish(child).await;
    assert!(output.status.success(), "{:?}", output.stderr);
    let events = saved_events(profile.path(), &endpoint).await;
    let retries: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "llm/retry")
        .collect();
    assert_eq!(retries.len(), 1);
    assert_eq!(retries[0]["data"]["failure"]["code"], "MISSING_CREDENTIAL");
    let missing = tempfile::tempdir().unwrap();
    seed(
        missing.path(),
        &endpoint,
        json!({"apiKeyEnv":"HYDRA_DEEPSEEK_MISSING"}),
    );
    let child = command(missing.path(), work.path())
        .env_remove("HYDRA_DEEPSEEK_MISSING")
        .arg("no key")
        .spawn()
        .unwrap();
    assert!(!finish(child).await.status.success());
    assert!(!missing.path().join(".anonymous-user-id").exists());
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn request_image_budget_omits_oldest_without_reading_its_missing_file() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(
        profile.path(),
        &endpoint,
        json!({"models":[{"id":MODEL_ID,"inputModalities":["text","image"]}],"maxRequestImageBytes":100}),
    );
    let (child, origin) = web(profile.path(), assets.path()).await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":assets.path()}),
    )
    .await;
    let id = created["value"]["sessionId"].as_str().unwrap();
    let image = json!({"type":"image","mediaType":"image/png","data":PNG});
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "first",
            json!({"sessionId":id,"mode":"queue","content":[image]})
        )
        .await["ok"],
        true
    );
    let first = next_call(&mut calls).await;
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "image-budget-first-header",
            json!({"sessionId":id}),
        )
        .await,
    );
    let system = headers(&recorded).last().unwrap()["system"].clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        json!(responses::without_time_context(&first.payload["messages"])),
        json!([
            {"role":"system","content":system},{"role":"user","content":[{"type":"image_url","image_url":{"url":format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")}}]},
            responses::working_directory_message(assets.path())
        ])
    );
    assert!(first
        .payload
        .to_string()
        .contains(&format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")));
    first.answer("Saw the first image.").await;
    let events = completed(&origin, id).await;
    let original = events
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] != "time-context"
        })
        .unwrap()
        .clone();
    let reference = &original["data"]["content"][0]["attachment"];
    assert_eq!(reference["mediaType"], "image/webp");
    assert_eq!(reference["bytes"], 44);
    let omitted = super::image_offload::expected_placeholder(reference);
    let digest = reference["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    let object = profile
        .path()
        .join("attachments/v1/objects")
        .join(&digest[..2])
        .join(digest);
    allow_fixture_image_mutation(&object);
    fs::remove_file(&object).unwrap();
    let mut bytes = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
        .encode(&[255, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    let fresh = STANDARD.encode(&bytes);
    assert_ne!(fresh, NORMALIZED_PNG_WEBP);
    assert!(fresh.len() <= 100 && fresh.len() + NORMALIZED_PNG_WEBP.len() > 100);
    assert_eq!(rpc(&origin,"session.prompt","second",json!({"sessionId":id,"mode":"queue","content":[{"type":"text","text":"new"},{"type":"image","mediaType":"image/webp","data":fresh}]})).await["ok"],true);
    assert!(
        !object.exists(),
        "Distinct input must not restore the omitted image's missing object"
    );
    let second = next_call(&mut calls).await;
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "image-budget-second-header",
            json!({"sessionId":id}),
        )
        .await,
    );
    let system = headers(&recorded).last().unwrap()["system"].clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        json!(responses::without_time_context(&second.payload["messages"])),
        json!([
            {"role":"system","content":system},{"role":"user","content":omitted},
            responses::working_directory_message(assets.path()),{"role":"assistant","content":"Saw the first image."},
            {"role":"user","content":[{"type":"text","text":"new"},{"type":"image_url","image_url":{"url":format!("data:image/webp;base64,{fresh}")}}]}
        ])
    );
    let decisions: Vec<_> = recorded
        .iter()
        .filter(|row| row["type"] == "image/offload")
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        decisions[0]["data"],
        json!({"targets":[{"seq":original["seq"],"imageIndexes":[0]}]})
    );
    assert_eq!(
        recorded
            .iter()
            .find(|row| row["seq"] == original["seq"])
            .unwrap(),
        &original
    );
    assert!(!recorded.iter().any(|row| row["type"] == "llm/retry"));
    let call = recorded
        .iter()
        .rev()
        .find(|row| row["type"] == "llm/call-start")
        .unwrap();
    assert_eq!(call["data"]["turn"], 2);
    assert_eq!(call["data"]["step"], 1);
    assert!(second
        .payload
        .to_string()
        .contains(&format!("data:image/webp;base64,{fresh}")));
    assert!(!second.payload.to_string().contains("hydraTool"));
    second.answer("Saw the newest image.").await;
    completed(&origin, id).await;
    stop(child).await;
}

#[tokio::test]
async fn idle_deadline_counts_outstanding_reads_and_comments_keep_stream_alive() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(
        profile.path(),
        &endpoint,
        json!({"streamIdleTimeoutMs":180}),
    );
    let child = command(profile.path(), work.path())
        .arg("heartbeats")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    for _ in 0..5 {
        call.send(": heartbeat\n\n").await;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    call.answer("Alive.").await;
    assert!(finish(child).await.status.success());
    let child = command(profile.path(), work.path())
        .arg("idle")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    let output = finish(child).await;
    assert!(!output.status.success());
    drop(call);
    assert!(String::from_utf8_lossy(&output.stderr).contains("timed out"));
}

#[tokio::test]
async fn live_settings_keep_endpoint_and_key_in_one_valid_generation() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (first_url, mut first_calls) = start_model().await;
    let (second_url, mut second_calls) = start_model().await;
    seed(profile.path(), &first_url, json!({}));
    private_document(
        &profile.path().join(".env"),
        &format!("{KEY}=fixture-deepseek-key\nHYDRA_DEEPSEEK_SECOND=fixture-second-key\n"),
    );
    let file = profile.path().join("settings.yaml");
    let original: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let (child, origin) = web(profile.path(), assets.path()).await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":assets.path()}),
    )
    .await;
    let id = created["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "first",
            prompt(id, "three steps")
        )
        .await["ok"],
        true
    );
    let first = next_call(&mut first_calls).await;
    let mut invalid = original.clone();
    invalid["llm-deepseek"]["baseURL"] =
        json!(second_url.strip_suffix("/chat/completions").unwrap());
    invalid["llm-deepseek"]["apiKeyEnv"] = json!("HYDRA_DEEPSEEK_SECOND");
    invalid["llm-deepseek"]["unknownField"] = json!(true);
    private_document(&file, &invalid.to_string());
    mcp::tool_call(&first, "old-generation", "todo_write", json!({"todos":[]})).await;
    drop(first);
    let retained = next_call(&mut first_calls).await;
    assert_eq!(
        retained.authorization.as_deref(),
        Some("Bearer fixture-deepseek-key")
    );
    assert!(second_calls.try_recv().is_err());
    invalid["llm-deepseek"]
        .as_object_mut()
        .unwrap()
        .remove("unknownField");
    invalid["llm-deepseek"]["maxTokens"] = json!(512);
    invalid["llm-deepseek"]["reasoningEffort"] = json!("low");
    private_document(&file, &invalid.to_string());
    mcp::tool_call(
        &retained,
        "new-generation",
        "todo_write",
        json!({"todos":[]}),
    )
    .await;
    drop(retained);
    let switched = next_call(&mut second_calls).await;
    assert_eq!(
        switched.authorization.as_deref(),
        Some("Bearer fixture-second-key")
    );
    assert_eq!(switched.payload["max_tokens"], 512);
    assert_eq!(switched.payload["reasoning_effort"], "low");
    switched.answer("Captured together.").await;
    completed(&origin, id).await;
    stop(child).await;
}

#[tokio::test]
async fn disabled_retry_buffers_failed_key_output_before_rotating() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(
        profile.path(),
        &endpoint,
        json!({"apiKeyFallbackEnvs":["HYDRA_DEEPSEEK_SECOND"]}),
    );
    private_document(
        &profile.path().join(".env"),
        &format!("{KEY}=fixture-deepseek-key\nHYDRA_DEEPSEEK_SECOND=fixture-second-key\n"),
    );
    let file = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    config["plugins"]["enabled"]["hydra-native:llm-retry"] = json!(false);
    private_document(&file, &config.to_string());
    let child = command(profile.path(), work.path())
        .arg("rotate privately")
        .spawn()
        .unwrap();
    let failed = next_call(&mut calls).await;
    failed.event(json!({"choices":[{"delta":{"content":"FAILED_PARTIAL_NEVER_PUBLISH","tool_calls":[{"index":0,"id":"failed-write","function":{"name":"write","arguments":"{\"file_path\":\"must-not-exist.txt\",\"content\":\"bad\"}"}}]}}]})).await;
    drop(failed);
    let next = next_call(&mut calls).await;
    assert_eq!(
        next.authorization.as_deref(),
        Some("Bearer fixture-second-key")
    );
    next.answer("Only successful output.").await;
    let output = finish(child).await;
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"Only successful output.\n");
    assert!(!work.path().join("must-not-exist.txt").exists());
    let events = saved_events(profile.path(), &endpoint).await;
    assert!(!json!(events)
        .to_string()
        .contains("FAILED_PARTIAL_NEVER_PUBLISH"));
    assert!(!events.iter().any(|event| event["type"] == "llm/retry"));
}

#[tokio::test]
async fn duplicate_provider_is_refused_and_disabled_adapter_never_attributes_a_generic_alias() {
    for enabled in [true, false] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        seed(profile.path(), &endpoint, json!({}));
        let file = profile.path().join("settings.yaml");
        let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        config["plugins"]["enabled"]["hydra-native:deepseek"] = json!(enabled);
        config["llm-pi-ai"] = json!({"providers":{PROVIDER:{"api":"openai-completions","baseURL":endpoint,"models":[{"id":MODEL_ID}],"apiKeyEnv":KEY}}});
        private_document(&file, &config.to_string());
        let child = command(profile.path(), work.path())
            .arg("check route ownership")
            .spawn()
            .unwrap();
        if !enabled {
            let call = next_call(&mut calls).await;
            assert!(!call.headers.contains_key("x-hydra-harness-user-id"));
            assert!(!call.headers.contains_key("x-hydra-harness-session-id"));
            assert!(!call.payload.to_string().contains("thinking"));
            call.answer("Generic route.").await;
        }
        let output = finish(child).await;
        assert_eq!(output.status.success(), !enabled, "{:?}", output.stderr);
        assert!(!profile.path().join(".anonymous-user-id").exists());
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn known_generation_only_model_refuses_before_credentials_or_network() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(
        profile.path(),
        &endpoint,
        json!({"apiKeyEnv":"HYDRA_DEEPSEEK_MISSING","models":[{"id":MODEL_ID,"endpoints":["images/generations"]}]}),
    );
    let child = command(profile.path(), work.path())
        .arg("refuse generation-only route")
        .spawn()
        .unwrap();
    let output = finish(child).await;
    assert!(!output.status.success());
    assert!(!profile.path().join(".anonymous-user-id").exists());
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn explicit_proxy_carries_only_the_dedicated_route_and_can_probe_models() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let proxy = reqwest::Url::parse(&endpoint)
        .unwrap()
        .origin()
        .ascii_serialization();
    seed(
        profile.path(),
        &endpoint,
        json!({"baseURL":"http://deepseek-fixture.invalid/v1","proxy":proxy}),
    );
    let child = command(profile.path(), work.path())
        .arg("use the scoped proxy")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    assert_eq!(
        call.authorization.as_deref(),
        Some("Bearer fixture-deepseek-key")
    );
    call.answer("Scoped proxy.").await;
    assert!(finish(child).await.status.success());
    let assets = tempfile::tempdir().unwrap();
    let (proxy, mut listings) = start_listing().await;
    seed(
        profile.path(),
        &endpoint,
        json!({"baseURL":"http://deepseek-fixture.invalid/v1","proxy":proxy}),
    );
    let (child, origin) = web(profile.path(), assets.path()).await;
    let result = rpc(
        &origin,
        "llm.discoverModels",
        "proxy-list",
        json!({"settingsNs":"llm-deepseek"}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        timeout(WAIT, listings.recv()).await.unwrap().unwrap(),
        (
            "/v1/models".into(),
            Some("Bearer fixture-deepseek-key".into())
        )
    );
    let refused = rpc(
        &origin,
        "llm.discoverModels",
        "draft-proxy",
        json!({"settingsNs":"llm-deepseek","proxy":""}),
    )
    .await;
    assert_eq!(refused["ok"], false);
    assert!(listings.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn sdk_eof_cancels_a_deepseek_read_and_releases_the_profile_owner() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(profile.path(), &endpoint, json!({}));
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    responses::prompt(&mut peer, "cancel-deepseek").await;
    let call = next_call(&mut calls).await;
    call.send(": open\n\n").await;
    peer.eof().await;
    timeout(WAIT, call.response.closed()).await.unwrap();
    let child = command(profile.path(), work.path())
        .arg("after cancellation")
        .spawn()
        .unwrap();
    next_call(&mut calls)
        .await
        .answer("Profile released.")
        .await;
    assert!(finish(child).await.status.success());
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn an_empty_completed_key_attempt_rotates_before_publishing_its_usage() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    seed(
        profile.path(),
        &endpoint,
        json!({"apiKeyFallbackEnvs":["HYDRA_DEEPSEEK_SECOND"]}),
    );
    private_document(
        &profile.path().join(".env"),
        &format!("{KEY}=fixture-deepseek-key\nHYDRA_DEEPSEEK_SECOND=fixture-second-key\n"),
    );
    let file = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    config["plugins"]["enabled"]["hydra-native:llm-retry"] = json!(false);
    private_document(&file, &config.to_string());
    let child = command(profile.path(), work.path())
        .arg("recover the empty attempt")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    first
        .event(json!({"choices":[],"usage":{"prompt_tokens":999,"completion_tokens":0}}))
        .await;
    first.finish().await;
    let second = next_call(&mut calls).await;
    assert_eq!(
        second.authorization.as_deref(),
        Some("Bearer fixture-second-key")
    );
    second.answer("Recovered empty attempt.").await;
    let output = finish(child).await;
    assert!(output.status.success(), "{:?}", output.stderr);
    let events = saved_events(profile.path(), &endpoint).await;
    assert!(
        !events.iter().any(|event| event["type"] == "assistant/chunk"
            && event["data"]["chunk"]["usage"]["inputTokens"] == 999)
    );
}

#[tokio::test]
async fn mcp_image_omissions_keep_tool_text_positions_and_only_retained_images_follow_results() {
    for budget in [1, 100] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        seed(
            profile.path(),
            &endpoint,
            json!({"models":[{"id":MODEL_ID,"inputModalities":["text","image"]}],"maxRequestImageBytes":budget}),
        );
        let (url, _requests)=mcp::mcp_server_content(json!([
            {"type":"text","text":"a"},{"type":"image","data":PNG,"mimeType":"image/png"},
            {"type":"text","text":"b"},{"type":"image","data":PNG,"mimeType":"image/png"},{"type":"text","text":"c"}
        ])).await;
        let file = profile.path().join("settings.yaml");
        let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        config["mcp-servers"] = json!({"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http","url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]});
        private_document(&file, &config.to_string());
        let (child, origin) = web(profile.path(), work.path()).await;
        let created = rpc(
            &origin,
            "session.create",
            "create",
            json!({"cwd":work.path()}),
        )
        .await;
        let id = created["value"]["sessionId"].as_str().unwrap();
        let mut mux = socket(&origin, "events.mux").await;
        assert_eq!(
            rpc(
                &origin,
                "session.prompt",
                "images",
                prompt(id, "use the image tool")
            )
            .await["ok"],
            true
        );
        let search = next_call(&mut calls).await;
        mcp::tool_call(
            &search,
            "search",
            "capability_search",
            json!({"query":"weather"}),
        )
        .await;
        drop(search);
        let load = next_call(&mut calls).await;
        mcp::tool_call(
            &load,
            "load",
            "capability_load",
            json!({"names":[mcp::TOOL]}),
        )
        .await;
        drop(load);
        let loaded = next_call(&mut calls).await;
        assert!(loaded.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == mcp::TOOL));
        mcp::tool_call(&loaded, "image-result", mcp::TOOL, json!({"city":"Hue"})).await;
        drop(loaded);
        let approval = mcp::pending(&mut mux).await;
        assert_eq!(
            mcp::approval(&origin, &approval, "allowed-once", &json!(id)).await["accepted"],
            true
        );
        let result = next_call(&mut calls).await;
        let recorded = history_events(
            &rpc(
                &origin,
                "session.history",
                "mcp-image-offload",
                json!({"sessionId":id}),
            )
            .await,
        );
        let original = recorded
            .iter()
            .find(|event| {
                event["type"] == "tool/result"
                    && event["data"]["message"]["content"][0]["toolCallId"] == "image-result"
            })
            .unwrap();
        let parts = original["data"]["message"]["content"][0]["content"]
            .as_array()
            .unwrap();
        let omitted = super::image_offload::expected_placeholder(&parts[1]["attachment"]);
        assert_eq!(
            omitted,
            super::image_offload::expected_placeholder(&parts[3]["attachment"])
        );
        let decisions: Vec<_> = recorded
            .iter()
            .filter(|row| row["type"] == "image/offload")
            .collect();
        assert_eq!(decisions.len(), 1);
        let indexes = if budget == 1 {
            json!([0, 1])
        } else {
            json!([0])
        };
        assert_eq!(
            decisions[0]["data"],
            json!({"targets":[{"seq":original["seq"],"imageIndexes":indexes}]})
        );
        assert!(!recorded.iter().any(|row| row["type"] == "llm/retry"));
        let messages = result.payload["messages"].as_array().unwrap();
        let tool = messages
            .iter()
            .find(|row| row["role"] == "tool" && row["tool_call_id"] == "image-result")
            .unwrap();
        assert_eq!(
            tool["content"],
            if budget == 1 {
                format!("a{omitted}b{omitted}c")
            } else {
                format!("a{omitted}bc")
            }
        );
        let images: Vec<_> = messages
            .iter()
            .filter(|row| row["role"] == "user" && row["content"].is_array())
            .collect();
        assert_eq!(images.len(), usize::from(budget == 100));
        if budget == 100 {
            assert_eq!(
                images[0]["content"],
                json!([{"type":"text","text":"Attached image(s) from tool result:"},{"type":"image_url","image_url":{"url":format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")}}])
            );
        }
        assert!(!result.payload.to_string().contains("hydraTool"));
        result.answer("Images processed.").await;
        let events = completed(&origin, id).await;
        let saved = &events
            .iter()
            .find(|event| {
                event["type"] == "tool/result"
                    && event["data"]["message"]["content"][0]["toolCallId"] == "image-result"
            })
            .unwrap()["data"]["message"]["content"][0]["content"];
        assert_eq!(
            saved
                .as_array()
                .unwrap()
                .iter()
                .filter(|part| part["type"] == "image")
                .count(),
            2
        );
        stop(child).await;
    }
}
