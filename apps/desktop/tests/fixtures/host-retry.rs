//! Exercise logged same-step recovery through real native Headless, SDK and Web transports.

use super::super::jsonrpc::Peer;
use super::*;
use tokio::sync::oneshot;

fn configure(profile: &Path, endpoint: &str, policy: Value, keys: bool) {
    let mut provider = json!({"api":"openai-completions","baseURL":endpoint,
        "retryPolicy":policy,"models":[{"id":MODEL_ID}]});
    if keys {
        provider["apiKeyEnv"] = json!("HYDRA_FIXTURE_RETRY_KEYS");
        provider["apiKeyFallbackEnvs"] = json!(["HYDRA_FIXTURE_RETRY_SECOND"]);
    }
    private_document(
        &profile.join("settings.yaml"),
        &json!({
            "llm-pi-ai":{"providers":{"fixture":provider}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID},
            "compaction-basic":{"auto":false}
        })
        .to_string(),
    );
    fixture_title_composition(profile);
}

fn normal(max: u64, delay: u64) -> Value {
    json!({"mode":"normal","maxRetries":max,
        "backoff":{"initialDelayMs":delay,"maxDelayMs":delay,"jitterRatio":0}})
}

fn always(delay: u64) -> Value {
    json!({"mode":"always","backoff":{"initialDelayMs":delay,"maxDelayMs":delay,"jitterRatio":0}})
}

fn command(profile: &Path, cwd: &Path) -> Command {
    let mut command = headless(profile, cwd, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}

fn retries(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| event["type"] == "llm/retry")
        .map(|event| &event["data"])
        .collect()
}

async fn reject(call: ModelCall, code: &str) {
    call.event(json!({"error":{"type":code,"message":"private provider error body"}}))
        .await;
}

async fn answer(call: ModelCall) {
    call.event(json!({"choices":[{"delta":{"content":"Recovered."}}]}))
        .await;
    call.finish().await;
}

fn paired(events: &[Value]) {
    for retry in retries(events) {
        let starts: Vec<_> = events
            .iter()
            .filter(|event| {
                event["type"] == "llm/retry-started"
                    && event["data"]["retryId"] == retry["retryId"]
                    && event["data"]["retry"] == retry["retry"]
            })
            .collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["data"]["step"], retry["step"]);
        assert_eq!(starts[0]["data"]["turn"], retry["turn"]);
    }
}

#[tokio::test]
async fn normal_retries_exclude_failed_chunks_execute_tools_once_and_reset_each_step() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, normal(2, 2), false);
    let child = command(profile.path(), work.path())
        .arg("save a note")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    let original = first.payload.clone();
    first
        .event(json!({"choices":[{"delta":{"content":"Discard this failed partial."}}]}))
        .await;
    first.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"failed-tool","type":"function","function":{"name":"write","arguments":"{"}}]}}]})).await;
    reject(first, "server_error").await;
    let second = next_call(&mut calls).await;
    assert_eq!(second.payload, original);
    mcp::tool_call(
        &second,
        "saved-tool",
        "write",
        json!({"file_path":"note.txt","content":"exactly once"}),
    )
    .await;
    drop(second);
    let third = next_call(&mut calls).await;
    assert_eq!(
        fs::read_to_string(work.path().join("note.txt")).unwrap(),
        "exactly once"
    );
    let successful = third.payload.clone();
    assert!(!successful
        .to_string()
        .contains("Discard this failed partial."));
    assert!(!successful.to_string().contains("failed-tool"));
    third.finish().await;
    let fourth = next_call(&mut calls).await;
    assert_eq!(fourth.payload, successful);
    answer(fourth).await;
    let output = finish(child).await;
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"Recovered.\n");
    assert!(output.stderr.is_empty());
    let events = saved_events(profile.path(), &endpoint).await;
    paired(&events);
    let retry = retries(&events);
    assert_eq!(retry.len(), 2);
    assert_eq!(retry[0]["retry"], 1);
    assert_eq!(retry[1]["retry"], 1);
    assert_ne!(retry[0]["retryId"], retry[1]["retryId"]);
    assert!(events
        .iter()
        .filter(|event| event["type"] == "llm/retry")
        .all(|event| event.get("surfaceOp").is_none()));
    let transcript: Vec<_> = events
        .iter()
        .filter_map(|event| {
            let data = &event["data"];
            match event["type"].as_str()? {
                "step/start" | "step/end" => Some(json!([event["type"], data["step"]])),
                "llm/retry" => Some(json!([
                    "retry",
                    data["step"],
                    data["retry"],
                    data["mode"],
                    data["maxRetries"],
                    data["delayMs"],
                    data["failure"]["code"]
                ])),
                "llm/retry-started" => Some(json!(["started", data["step"], data["retry"]])),
                "assistant/message" => Some(json!([
                    "assistant",
                    data["step"],
                    data["message"]["content"]
                ])),
                "tool/call" => Some(json!(["tool", data["callId"], data["name"]])),
                "turn/end" => Some(json!(["turn/end", data["reason"]["kind"]])),
                _ => None,
            }
        })
        .collect();
    assert_eq!(
        json!(transcript),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-retry-turn.json")).unwrap()
    );
    assert!(calls.try_recv().is_err());
}

pub(super) struct HttpCall {
    pub(super) headers: hyper::HeaderMap,
    pub(super) payload: Value,
    reply: oneshot::Sender<(u16, Vec<(String, String)>, String)>,
}
impl HttpCall {
    pub(super) fn respond(self, status: u16, headers: Vec<(String, String)>, body: String) {
        assert!(self.reply.send((status, headers, body)).is_ok());
    }
    fn error(self, status: u16, code: &str, headers: Vec<(String, String)>) {
        self.respond(
            status,
            headers,
            json!({"error":{"code":code,"message":"PRIVATE_ERROR_BODY"}}).to_string(),
        );
    }
    pub(super) fn success(self) {
        self.respond(
            200,
            vec![("content-type".into(), "text/event-stream".into())],
            concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Recovered.\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
            .into(),
        );
    }
}

pub(super) async fn http_model() -> (String, mpsc::Receiver<HttpCall>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let (calls, receive) = mpsc::channel(8);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let calls = calls.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let calls = calls.clone();
                    async move {
                        assert_eq!(request.uri().path(), "/v1/chat/completions");
                        let headers = request.headers().clone();
                        let payload = serde_json::from_slice(
                            &request.into_body().collect().await.unwrap().to_bytes(),
                        )
                        .unwrap();
                        let (reply, receive) = oneshot::channel();
                        calls
                            .send(HttpCall {
                                headers,
                                payload,
                                reply,
                            })
                            .await
                            .ok();
                        let (status, headers, body) = receive.await.unwrap();
                        let mut response = Response::builder().status(status);
                        for (name, value) in headers {
                            response = response.header(name, value);
                        }
                        Ok::<_, Infallible>(
                            response
                                .body(http_body_util::Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    (endpoint, receive)
}

async fn http_next(calls: &mut mpsc::Receiver<HttpCall>) -> HttpCall {
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.payload["model"], MODEL_ID);
    assert_eq!(call.payload["stream"], true);
    assert!(call.headers.get("authorization").is_none());
    call
}

#[tokio::test]
async fn typed_http_failures_filter_normal_retries_without_exposing_provider_bodies() {
    for (status, code, expected, eligible) in [
        (401, "server_error", "AUTH", false),
        (403, "insufficient_quota", "AUTH", false),
        (429, "insufficient_quota", "QUOTA", false),
        (
            400,
            "context_length_exceeded",
            "CONTEXT_WINDOW_EXCEEDED",
            false,
        ),
        (400, "invalid_request_error", "INVALID_REQUEST", false),
        (429, "unrecognized", "RATE_LIMIT", true),
        (408, "unrecognized", "TIMEOUT", true),
        (504, "unrecognized", "SERVER", true),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = http_model().await;
        configure(profile.path(), &endpoint, normal(1, 1), false);
        let child = command(profile.path(), work.path())
            .arg("hello")
            .spawn()
            .unwrap();
        http_next(&mut calls).await.error(status, code, vec![]);
        if eligible {
            http_next(&mut calls).await.success();
        }
        let output = finish(child).await;
        assert_eq!(
            output.status.success(),
            eligible,
            "{expected}: {:?}",
            output.stderr
        );
        let events = saved_events(profile.path(), &endpoint).await;
        let failure = events
            .iter()
            .find(|event| {
                event["type"] == "assistant/chunk"
                    && event["data"]["chunk"]["reason"]["kind"] == "error"
            })
            .unwrap();
        assert_eq!(
            failure["data"]["chunk"]["reason"]["failure"]["code"],
            expected
        );
        assert_eq!(
            failure["data"]["chunk"]["reason"]["failure"]["status"],
            status
        );
        assert_eq!(retries(&events).len(), usize::from(eligible));
        assert!(!json!(events).to_string().contains("PRIVATE_ERROR_BODY"));
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn finite_retries_stop_at_the_serving_policy_limit_and_keep_a_stable_chain() {
    for (policy, count, expected) in [
        (normal(2, 1), 3, "SERVER"),
        (normal(0, 1), 1, "SERVER"),
        (
            json!({"mode":"normal","retryableCodes":["TIMEOUT"]}),
            1,
            "SERVER",
        ),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), &endpoint, policy, false);
        let child = command(profile.path(), work.path())
            .arg("hello")
            .spawn()
            .unwrap();
        for _ in 0..count {
            reject(next_call(&mut calls).await, "server_error").await;
        }
        let output = finish(child).await;
        assert!(!output.status.success());
        let events = saved_events(profile.path(), &endpoint).await;
        paired(&events);
        let retry = retries(&events);
        assert_eq!(retry.len(), count - 1);
        for (index, item) in retry.iter().enumerate() {
            assert_eq!(item["retry"], index + 1);
            assert_eq!(item["retryId"], retry[0]["retryId"]);
        }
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
            events.last().unwrap()["data"]["reason"]["error"]["code"],
            expected
        );
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn always_retries_permanent_failures_beyond_the_normal_budget() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = http_model().await;
    configure(profile.path(), &endpoint, always(1), false);
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    for _ in 0..7 {
        http_next(&mut calls)
            .await
            .error(401, "invalid_api_key", vec![]);
    }
    http_next(&mut calls).await.success();
    let output = finish(child).await;
    assert!(output.status.success());
    let events = saved_events(profile.path(), &endpoint).await;
    paired(&events);
    let retry = retries(&events);
    assert_eq!(retry.len(), 7);
    assert!(retry
        .iter()
        .all(|item| item["mode"] == "always" && item.get("maxRetries").is_none()));
    assert_eq!(retry[6]["retry"], 7);
    assert_eq!(retry[0]["retryId"], retry[6]["retryId"]);
}

#[tokio::test]
async fn provider_delay_is_exact_and_an_over_cap_hint_declines_normal_but_not_always() {
    for (header, value, mode, eligible) in [
        ("retry-after-ms", "3", "normal", true),
        ("retry-after", "0.003", "normal", true),
        ("retry-after-ms", "9999", "normal", false),
        ("retry-after-ms", "9999", "always", true),
        ("retry-after", "invalid", "normal", true),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = http_model().await;
        let policy = if mode == "normal" {
            normal(1, 5)
        } else {
            always(5)
        };
        configure(profile.path(), &endpoint, policy, false);
        let child = command(profile.path(), work.path())
            .arg("hello")
            .spawn()
            .unwrap();
        http_next(&mut calls).await.error(
            429,
            "rate_limit_exceeded",
            vec![(header.into(), value.into())],
        );
        if eligible {
            http_next(&mut calls).await.success();
        }
        assert_eq!(finish(child).await.status.success(), eligible);
        let events = saved_events(profile.path(), &endpoint).await;
        let retry = retries(&events);
        assert_eq!(retry.len(), usize::from(eligible));
        if eligible {
            assert_eq!(
                retry[0]["delayMs"],
                if value == "3" || value == "0.003" {
                    3.0
                } else {
                    5.0
                }
            );
        }
    }
}

#[tokio::test]
async fn key_fallback_has_a_zero_delay_budget_and_resets_before_the_next_tool_step() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, normal(1, 1), true);
    private_document(
        &profile.path().join(".credentials.yaml"),
        "version: 1\nrefs:\n  HYDRA_FIXTURE_RETRY_KEYS: first-private\n  HYDRA_FIXTURE_RETRY_SECOND: second-private\n",
    );
    let original = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let child = command(profile.path(), work.path())
        .arg("write once")
        .spawn()
        .unwrap();
    for key in ["first-private", "second-private"] {
        let call = next_call(&mut calls).await;
        assert_eq!(
            call.authorization.as_deref(),
            Some(format!("Bearer {key}").as_str())
        );
        reject(call, "authentication_error").await;
        if key == "first-private" {
            continue;
        }
    }
    let output = finish(child).await;
    assert!(!output.status.success());
    let events = saved_events(profile.path(), &endpoint).await;
    let retry = retries(&events);
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0]["policyKey"], "api-key-fallback:2");
    assert_eq!(retry[0]["delayMs"], 0.0);
    assert_eq!(retry[0]["maxRetries"], 1);
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        original
    );

    let second_profile = tempfile::tempdir().unwrap();
    configure(second_profile.path(), &endpoint, normal(1, 1), true);
    private_document(
        &second_profile.path().join(".credentials.yaml"),
        std::str::from_utf8(&original).unwrap(),
    );
    let child = command(second_profile.path(), work.path())
        .arg("write once")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    reject(first, "server_error").await;
    let second = next_call(&mut calls).await;
    assert_eq!(
        second.authorization.as_deref(),
        Some("Bearer second-private")
    );
    reject(second, "server_error").await;
    let third = next_call(&mut calls).await;
    assert_eq!(
        third.authorization.as_deref(),
        Some("Bearer second-private")
    );
    mcp::tool_call(
        &third,
        "key-write",
        "write",
        json!({"file_path":"key.txt","content":"once"}),
    )
    .await;
    drop(third);
    let fourth = next_call(&mut calls).await;
    assert_eq!(
        fourth.authorization.as_deref(),
        Some("Bearer first-private")
    );
    reject(fourth, "authentication_error").await;
    let fifth = next_call(&mut calls).await;
    assert_eq!(
        fifth.authorization.as_deref(),
        Some("Bearer second-private")
    );
    answer(fifth).await;
    assert!(finish(child).await.status.success());
    let events = saved_events(second_profile.path(), &endpoint).await;
    paired(&events);
    let retry = retries(&events);
    assert_eq!(retry.len(), 3);
    assert_eq!(retry[0]["policyKey"], "api-key-fallback:2");
    assert_eq!(retry[1]["retry"], 1);
    assert_ne!(retry[0]["policyKey"], retry[1]["policyKey"]);
    assert_eq!(retry[2]["policyKey"], "api-key-fallback:2");
    assert_eq!(retry[2]["retry"], 1);
    assert_ne!(retry[0]["retryId"], retry[2]["retryId"]);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "tool/call")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_failed_request_keeps_its_policy_and_the_next_request_captures_the_replacement() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, normal(1, 50), false);
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    let new = json!({"mode":"normal","maxRetries":1.0,"retryableCodes":["TRANSPORT","SERVER"],
        "backoff":{"initialDelayMs":1,"maxDelayMs":1,"jitterRatio":0.000001}});
    configure(profile.path(), &endpoint, new, false);
    reject(first, "server_error").await;
    reject(next_call(&mut calls).await, "server_error").await;
    reject(next_call(&mut calls).await, "server_error").await;
    assert!(!finish(child).await.status.success());
    let events = saved_events(profile.path(), &endpoint).await;
    paired(&events);
    let retry = retries(&events);
    assert_eq!(retry.len(), 2);
    assert_eq!(retry[0]["delayMs"], 50.0);
    assert_eq!(retry[0]["retry"], 1);
    assert_eq!(
        retry[1]["policyKey"],
        "[\"normal\",1,[\"SERVER\",\"TRANSPORT\"],1,1,0.000001]"
    );
    assert_eq!(retry[1]["retry"], 1);
    assert_ne!(retry[0]["retryId"], retry[1]["retryId"]);
}

async fn web(profile: &Path, work: &Path) -> (Child, String, Value, WebSocketStream<TcpStream>) {
    fs::write(work.join("index.html"), "<title>Retry controls</title>").unwrap();
    let mut launch = host_command(profile, work, "unused");
    launch
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(launch).await;
    let created = rpc(&origin, "session.create", "create", json!({"cwd":work})).await;
    let session = created["value"]["sessionId"].clone();
    assert!(session.is_string(), "{created}");
    let mux = socket(&origin, "events.mux").await;
    (child, origin, session, mux)
}

async fn until(mux: &mut WebSocketStream<TcpStream>, kind: &str) -> Vec<Value> {
    let mut events = Vec::new();
    loop {
        let event = next_event(mux).await;
        let done = event["type"] == kind;
        events.push(event);
        if done {
            return events;
        }
    }
}

#[tokio::test]
async fn cancellation_during_backoff_has_no_started_event_or_late_request() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, always(30000), false);
    let (child, origin, session, mut mux) = web(profile.path(), work.path()).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "prompt",
            prompt(session.as_str().unwrap(), "hello")
        )
        .await["ok"],
        true
    );
    reject(next_call(&mut calls).await, "server_error").await;
    let mut events = until(&mut mux, "llm/retry").await;
    assert_eq!(
        rpc(
            &origin,
            "session.cancel",
            "cancel",
            json!({"sessionId":session})
        )
        .await["ok"],
        true
    );
    events.extend(until(&mut mux, "turn/end").await);
    assert_eq!(events.last().unwrap()["data"]["reason"]["kind"], "aborted");
    assert!(!events
        .iter()
        .any(|event| event["type"] == "llm/retry-started"));
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn live_plugin_disposal_drains_backoff_and_reenable_needs_no_restart() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, always(30000), false);
    let (child, origin, session, mut mux) = web(profile.path(), work.path()).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "prompt",
            prompt(session.as_str().unwrap(), "hello")
        )
        .await["ok"],
        true
    );
    reject(next_call(&mut calls).await, "server_error").await;
    let mut events = until(&mut mux, "llm/retry").await;
    let disabled = rpc(
        &origin,
        "pluginInventory/setEnabled",
        "disable",
        json!({"args":{"request":{"entryId":"hydra-native:llm-retry","enabled":false}}}),
    )
    .await;
    assert_eq!(disabled["ok"], true, "{disabled}");
    assert_eq!(disabled["value"]["restartRequired"], false);
    events.extend(until(&mut mux, "turn/end").await);
    assert!(!events
        .iter()
        .any(|event| event["type"] == "llm/retry-started"));
    assert!(calls.try_recv().is_err());
    let enabled = rpc(
        &origin,
        "pluginInventory/setEnabled",
        "enable",
        json!({"args":{"request":{"entryId":"hydra-native:llm-retry","enabled":true}}}),
    )
    .await;
    assert_eq!(enabled["value"]["restartRequired"], false);
    configure(profile.path(), &endpoint, normal(1, 1), false);
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "again",
            prompt(session.as_str().unwrap(), "again")
        )
        .await["ok"],
        true
    );
    reject(next_call(&mut calls).await, "server_error").await;
    answer(next_call(&mut calls).await).await;
    let recovered = until(&mut mux, "turn/end").await;
    paired(&recovered);
    assert_eq!(retries(&recovered).len(), 1);
    stop(child).await;
}

#[tokio::test]
async fn sdk_eof_cancels_an_always_backoff_and_restart_keeps_its_unstarted_record() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, always(30000), false);
    let mut peer = Peer::configured("jsonrpc", profile.path());
    peer.send(1, "initialize", json!({"cwd":work.path()})).await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(
        2,
        "session/prompt",
        json!({"sessionId":"retry-eof","contentBlocks":[{"type":"text","text":"hello"}]}),
    )
    .await;
    reject(next_call(&mut calls).await, "server_error").await;
    loop {
        let frame = peer.frame().await;
        if frame["params"]["event"]["type"] == "llm/retry" {
            break;
        }
    }
    peer.eof().await;
    let events = saved_events(profile.path(), &endpoint).await;
    assert_eq!(retries(&events).len(), 1);
    assert!(!events
        .iter()
        .any(|event| event["type"] == "llm/retry-started"));
    assert_eq!(events.last().unwrap()["data"]["reason"]["kind"], "aborted");
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn invalid_policies_fail_before_network_and_always_ignores_inactive_normal_fields() {
    for policy in [
        json!(null),
        json!({}),
        json!({"mode":"normal","maxRetries":-1}),
        json!({"mode":"normal","maxRetries":0.5}),
        json!({"mode":"normal","maxRetries":9007199254740992u64}),
        json!({"mode":"normal","retryableCodes":[]}),
        json!({"mode":"normal","retryableCodes":["SERVER","SERVER"]}),
        json!({"mode":"normal","retryableCodes":[""]}),
        json!({"mode":"normal","retryableCodes":null}),
        json!({"mode":"always","backoff":null}),
        json!({"mode":"always","backoff":{"initialDelayMs":0}}),
        json!({"mode":"always","backoff":{"initialDelayMs":4,"maxDelayMs":3}}),
        json!({"mode":"always","backoff":{"jitterRatio":1.1}}),
        json!({"mode":"always","typo":1}),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), &endpoint, policy.clone(), false);
        let output = finish(
            command(profile.path(), work.path())
                .arg("hello")
                .spawn()
                .unwrap(),
        )
        .await;
        assert!(!output.status.success(), "{policy}");
        assert!(calls.try_recv().is_err(), "{policy}");
    }
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut policy = always(1);
    policy["maxRetries"] = json!("inactive");
    policy["retryableCodes"] = json!(null);
    configure(profile.path(), &endpoint, policy, false);
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    reject(next_call(&mut calls).await, "authentication_error").await;
    answer(next_call(&mut calls).await).await;
    assert!(finish(child).await.status.success());
}

#[tokio::test]
async fn omitted_normal_budget_retries_five_times_and_transport_is_retryable() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        json!({"mode":"normal","backoff":{"initialDelayMs":1,"maxDelayMs":1,"jitterRatio":0}}),
        false,
    );
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    drop(next_call(&mut calls).await);
    for _ in 0..5 {
        reject(next_call(&mut calls).await, "server_error").await;
    }
    assert!(!finish(child).await.status.success());
    let events = saved_events(profile.path(), &endpoint).await;
    paired(&events);
    let retry = retries(&events);
    assert_eq!(retry.len(), 5);
    assert_eq!(retry[0]["failure"]["code"], "TRANSPORT");
    assert_eq!(retry[4]["retry"], 5);
    assert_eq!(retry[4]["maxRetries"], 5);
    assert_eq!(retry[0]["policyKey"],"[\"normal\",5,[\"EMPTY_RESPONSE\",\"RATE_LIMIT\",\"SERVER\",\"TIMEOUT\",\"TRANSPORT\"],1,1,0]");
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn http_date_hints_and_exponential_jitter_stay_inside_the_provider_cap() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = http_model().await;
    configure(profile.path(), &endpoint, normal(1, 3000), false);
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    let first = http_next(&mut calls).await;
    first.error(
        429,
        "rate_limit_exceeded",
        vec![(
            "retry-after".into(),
            httpdate::fmt_http_date(std::time::SystemTime::now() + Duration::from_secs(2)),
        )],
    );
    http_next(&mut calls).await.success();
    assert!(finish(child).await.status.success());
    let events = saved_events(profile.path(), &endpoint).await;
    let retry = retries(&events);
    assert_eq!(retry.len(), 1);
    let delay = retry[0]["delayMs"].as_f64().unwrap();
    assert!(delay > 0.0 && delay <= 2000.0);
    assert_eq!(
        retry[0]["delayMs"],
        retry[0]["failure"]["providerRetryAfterMs"]
    );

    let profile = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        json!({"mode":"normal","maxRetries":3,
        "backoff":{"initialDelayMs":10,"maxDelayMs":1000,"jitterRatio":0.5}}),
        false,
    );
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    for _ in 0..3 {
        reject(next_call(&mut calls).await, "server_error").await;
    }
    answer(next_call(&mut calls).await).await;
    assert!(finish(child).await.status.success());
    let events = saved_events(profile.path(), &endpoint).await;
    for (retry, base) in retries(&events).into_iter().zip([10.0, 20.0, 40.0]) {
        assert!((base * 0.5..=base * 1.5).contains(&retry["delayMs"].as_f64().unwrap()));
    }
}

#[tokio::test]
async fn responses_and_anthropic_use_the_shared_failed_step_policy() {
    for (api, path) in [
        ("openai-responses", "/v1/responses"),
        ("anthropic-messages", "/v1/messages"),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], path).await;
        configure(profile.path(), &endpoint, normal(1, 1), false);
        let settings = profile.path().join("settings.yaml");
        let mut config: Value =
            serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        config["llm-pi-ai"]["providers"]["fixture"]["api"] = json!(api);
        config["llm-pi-ai"]["providers"]["fixture"]["models"][0]["maxTokens"] = json!(256);
        private_document(&settings, &config.to_string());
        let child = command(profile.path(), work.path())
            .arg("hello")
            .spawn()
            .unwrap();
        let first = next_call(&mut calls).await;
        let original = first.payload.clone();
        first.event(json!({"type":"error","error":{"type":"overloaded_error","message":"private server error"}})).await;
        drop(first);
        let second = next_call(&mut calls).await;
        assert_eq!(second.payload, original);
        if api == "openai-responses" {
            responses::answer(&second, "msg_recovered", "Recovered.").await;
        } else {
            second.event(json!({"type":"message_start","message":{"id":"msg_recovered","type":"message","role":"assistant","content":[]}})).await;
            second.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Recovered."}})).await;
            second
                .event(json!({"type":"content_block_stop","index":0}))
                .await;
            second
                .event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}))
                .await;
            second.event(json!({"type":"message_stop"})).await;
        }
        drop(second);
        let output = finish(child).await;
        assert!(output.status.success(), "{api}: {:?}", output.stderr);
        assert_eq!(output.stdout, b"Recovered.\n");
        let events = saved_events(profile.path(), &endpoint).await;
        paired(&events);
        assert_eq!(retries(&events)[0]["failure"]["code"], "SERVER");
    }
}

#[tokio::test]
async fn malformed_protocol_is_terminal_by_default_and_disk_failures_do_not_enter_recovery() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, normal(5, 1), false);
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    next_call(&mut calls)
        .await
        .send("data: {invalid json}\n\n")
        .await;
    assert!(!finish(child).await.status.success());
    let events = saved_events(profile.path(), &endpoint).await;
    assert!(retries(&events).is_empty());
    assert_eq!(
        events.last().unwrap()["data"]["reason"]["error"]["code"],
        "PROTOCOL"
    );

    let profile = tempfile::tempdir().unwrap();
    configure(profile.path(), &endpoint, always(1), false);
    let mut peer = Peer::configured("jsonrpc", profile.path());
    peer.send(1, "initialize", json!({"cwd":work.path()})).await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(
        2,
        "session/prompt",
        json!({"sessionId":"disk-failure","contentBlocks":[{"type":"text","text":"hello"}]}),
    )
    .await;
    let first = next_call(&mut calls).await;
    let path = transcript_path(profile.path(), "disk-failure");
    let original = fs::read(&path).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"changed")
        .unwrap();
    first
        .event(json!({"choices":[{"delta":{"content":"Must not be committed"}}]}))
        .await;
    loop {
        let frame = peer.frame().await;
        if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
            break;
        }
    }
    assert_eq!(
        fs::read(&path).unwrap(),
        [original.clone(), b"changed".to_vec()].concat()
    );
    assert!(calls.try_recv().is_err());
    fs::write(&path, &original).unwrap();
    drop(first);
    peer.eof().await;
    let events = saved_events(profile.path(), &endpoint).await;
    assert!(retries(&events).is_empty());
    assert!(!events
        .iter()
        .any(|event| event["type"] == "assistant/message"));
}

#[tokio::test]
async fn durable_retry_validation_refuses_bad_identity_budget_failure_and_start_pairing() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, normal(2, 1), false);
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    reject(next_call(&mut calls).await, "server_error").await;
    answer(next_call(&mut calls).await).await;
    assert!(finish(child).await.status.success());
    let (session, events) = saved_session(profile.path(), &endpoint).await;
    let path = transcript_path(profile.path(), &session);
    let original = fs::read(&path).unwrap();
    let raw = zstd::stream::decode_all(original.as_slice()).unwrap();
    let header: Value =
        serde_json::from_slice(raw.split(|byte| *byte == b'\n').next().unwrap()).unwrap();
    let retry = events
        .iter()
        .position(|event| event["type"] == "llm/retry")
        .unwrap();
    let started = events
        .iter()
        .position(|event| event["type"] == "llm/retry-started")
        .unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Read retries</title>",
    )
    .unwrap();
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    for (field, value) in [
        ("retryId", json!("")),
        ("provider", json!("another-provider")),
        ("policyKey", json!("")),
        ("retry", json!(2)),
        ("turn", json!(999)),
        ("step", json!(999)),
        ("maxRetries", json!(0)),
        ("mode", json!("always")),
        ("delayMs", json!(-1)),
        ("delayMs", json!(2147483648u64)),
        ("failure", json!({"code":"SERVER","message":""})),
        (
            "failure",
            json!({"code":"SERVER","message":"safe","status":99}),
        ),
        (
            "failure",
            json!({"code":"SERVER","message":"safe","providerRetryAfterMs":0}),
        ),
        (
            "failure",
            json!({"code":"SERVER","message":"safe","requestId":""}),
        ),
    ] {
        let mut corrupt = events.clone();
        corrupt[retry]["data"][field] = value;
        let bytes = [
            checksummed_frame(header.clone()),
            corrupt.into_iter().flat_map(checksummed_frame).collect(),
        ]
        .concat();
        fs::write(&path, &bytes).unwrap();
        let read = rpc(
            &origin,
            "session.history",
            field,
            json!({"sessionId":session}),
        )
        .await;
        assert_eq!(read["ok"], false, "{field}: {read}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    for variant in 0..4 {
        let mut corrupt = events.clone();
        match variant {
            0 => corrupt[started]["data"]["retryId"] = json!("unpaired"),
            1 => corrupt[started]["data"]["step"] = json!(999),
            2 => {
                corrupt.insert(started + 1, corrupt[started].clone());
            }
            _ => {
                let retry = corrupt.remove(retry);
                corrupt.push(retry);
            }
        }
        for (seq, event) in corrupt.iter_mut().enumerate() {
            event["seq"] = json!(seq);
        }
        let bytes = [
            checksummed_frame(header.clone()),
            corrupt.into_iter().flat_map(checksummed_frame).collect(),
        ]
        .concat();
        fs::write(&path, &bytes).unwrap();
        assert_eq!(
            rpc(
                &origin,
                "session.history",
                "pairing",
                json!({"sessionId":session})
            )
            .await["ok"],
            false
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    fs::write(&path, &original).unwrap();
    assert_eq!(
        history_events(
            &rpc(
                &origin,
                "session.history",
                "restored",
                json!({"sessionId":session})
            )
            .await
        ),
        events
    );
    stop(child).await;
}
