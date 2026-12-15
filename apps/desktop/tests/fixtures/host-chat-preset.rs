//! Exercise Chat's tool selection and durable user reminder through real Host requests.

use super::*;
use chrono::{DateTime, Datelike, Utc};
use chrono_tz::Tz;
use std::collections::BTreeSet;

const SESSION: &str = "chat-preset-reminder";

async fn apply(origin: &str, method: &str, payload: Value) -> Value {
    let response = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(response["ok"], true, "{method}: {response}");
    response["value"].clone()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    apply(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn completed(origin: &str, id: &str, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, id).await;
            let ended = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect::<Vec<_>>();
            if ended.len() == turns {
                assert_eq!(ended.last().unwrap()["data"]["reason"]["kind"], "completed");
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn submit(origin: &str, id: &str, text: &str, zone: Option<&str>) {
    let mut payload = prompt(id, text);
    if let Some(zone) = zone {
        payload["clientTimeZone"] = json!(zone);
    } else {
        payload.as_object_mut().unwrap().remove("clientTimeZone");
    }
    apply(origin, "session.prompt", payload).await;
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn reminders(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "latest-reminder"
        })
        .cloned()
        .collect()
}

fn frame(event: &Value) -> String {
    let text = event["data"]["source"]["sections"][0]["text"]
        .as_str()
        .unwrap();
    format!("<system-reminder>\n{text}\n</system-reminder>")
}

fn assert_reminder(event: &Value, zone: &str) {
    let zone: Tz = zone.parse().unwrap();
    let at = DateTime::<Utc>::from_timestamp_millis(event["time"].as_i64().unwrap())
        .unwrap()
        .with_timezone(&zone);
    let text = format!("{},,Web,English", at.format("%Y-%m-%d,%A"));
    assert_eq!(event["surfaceOp"], "append");
    assert_eq!(event["data"]["role"], "user");
    assert_eq!(
        event["data"]["source"],
        json!({"kind":"latest-reminder","form":"snapshot","sections":[{"name":"latest-reminder","text":text}]})
    );
    assert_eq!(
        event["data"]["content"],
        json!([{"type":"text","text":frame(event)}])
    );
}

fn assert_wire(call: &ModelCall, expected: &[Value]) {
    let frames = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .filter(|text| text.starts_with("<system-reminder>\n") && text.contains(",,Web,English"))
        .collect::<Vec<_>>();
    assert_eq!(frames, expected.iter().map(frame).collect::<Vec<_>>());
}

fn tool_names(call: &ModelCall) -> Vec<String> {
    let mut names = call.payload["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

async fn article() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let finished = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = service_fn(|request: Request<Incoming>| async move {
            assert_eq!(request.method(), "GET");
            assert_eq!(request.uri().path(), "/article");
            assert!(!request.headers().contains_key("authorization"));
            Ok::<_, Infallible>(
                Response::builder()
                    .header("content-type", "text/plain; charset=utf-8")
                    .header("connection", "close")
                    .body(http_body_util::Full::new(Bytes::from_static(
                        b"The Chat preset fetched this local article.",
                    )))
                    .unwrap(),
            )
        });
        http1::Builder::new()
            .serve_connection(TokioIo::new(socket), service)
            .await
            .unwrap();
    });
    (origin, finished)
}

#[tokio::test]
async fn chat_preset_uses_shared_web_tools_and_replays_one_reminder_per_human_input() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(work.path().join("index.html"), "<title>Chat preset</title>").unwrap();
    let (article_origin, article_done) = article().await;
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"latest-reminder":{"language":"en","timeZone":"Pacific/Kiritimati"},
            "web-fetch-http":{"allowedOrigins":[article_origin]},"compaction-basic":{"auto":false}})
        .to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let roster = apply(&origin, "agentPreset.list", json!({})).await;
    let preset_ids = roster["presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        preset_ids,
        ["standard", "chat", "code", "minimal", "cordis"]
    );
    let document = apply(&origin, "agentPreset.read", json!({"agentPreset":"chat"})).await;
    let entries: Value = serde_json::from_str(document["content"].as_str().unwrap()).unwrap();
    let persona = entries
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["name"]
                .as_str()
                .is_some_and(|name| name.ends_with("persona"))
        })
        .unwrap();
    assert_eq!(persona["config"]["complete"], true);
    assert_eq!(persona["config"]["includeRuntimeContext"], false);
    let system = persona["config"]["prefix"].as_str().unwrap().to_owned();
    let baseline = apply(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let modules = baseline["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["moduleName"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        modules.len(),
        modules.iter().copied().collect::<BTreeSet<_>>().len()
    );
    apply(
        &origin,
        "session.create",
        json!({"sessionId":SESSION,"cwd":work.path(),"agentPreset":"chat"}),
    )
    .await;
    let human = "Fetch the article through Chat's shared Web tool.";
    submit(&origin, SESSION, human, Some("America/Adak")).await;
    let first = next(&mut calls).await;
    let selected_tools = tool_names(&first);
    assert_eq!(selected_tools, ["web_fetch", "web_search"]);
    assert_eq!(
        first.payload["messages"][0],
        json!({"role":"system","content":system})
    );
    let initial = history(&origin, SESSION).await;
    let first_reminders = reminders(&initial);
    assert_eq!(first_reminders.len(), 1);
    assert_reminder(&first_reminders[0], "America/Adak");
    assert_wire(&first, &first_reminders);
    let human_seq = initial
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    assert!(first_reminders[0]["seq"].as_u64().unwrap() > human_seq);
    mcp::tool_call(
        &first,
        "chat-fetch",
        "web_fetch",
        json!({"url":format!("{article_origin}/article")}),
    )
    .await;
    let second = next(&mut calls).await;
    timeout(WAIT, article_done).await.unwrap().unwrap();
    let fetched = second.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "chat-fetch")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(fetched.contains("The Chat preset fetched this local article."));
    assert_wire(&second, &first_reminders);
    assert_eq!(reminders(&history(&origin, SESSION).await), first_reminders);
    second.answer("The local article is available.").await;
    let settled = completed(&origin, SESSION, 1).await;
    let transcript = transcript_path(profile.path(), SESSION);
    let bytes = fs::read(&transcript).unwrap();
    stop(child).await;

    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, SESSION).await, settled);
    assert_eq!(fs::read(&transcript).unwrap(), bytes);
    assert!(calls.try_recv().is_err());
    submit(
        &origin,
        SESSION,
        "Continue the Chat preset after restarting.",
        None,
    )
    .await;
    let third = next(&mut calls).await;
    let resumed = reminders(&history(&origin, SESSION).await);
    assert_eq!(resumed.len(), 2);
    assert_eq!(resumed[0], first_reminders[0]);
    assert_reminder(&resumed[1], "Pacific/Kiritimati");
    assert_wire(&third, &resumed);
    assert_eq!(tool_names(&third), selected_tools);
    third
        .answer("The saved Chat reminder survived restart.")
        .await;
    completed(&origin, SESSION, 2).await;
    assert_eq!(
        apply(
            &origin,
            "pluginInventory/list",
            json!({"args":{"request":{}}})
        )
        .await,
        baseline
    );
    let actual = json!({"presets":preset_ids,"chatTools":selected_tools,
        "reminderCounts":[first_reminders.len(),reminders(&settled).len(),resumed.len()],
        "sourceKind":"latest-reminder","browserZoneWins":true,"fallbackZoneUsed":true,
        "personaComplete":true,"runtimeContext":false,"realWebFetch":true,
        "replayKeepsBytes":true,"registryUniqueAndShared":true,"modelRequests":3});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-chat-preset.json")).unwrap();
    assert_eq!(actual, expected, "{actual:#}");
    stop(child).await;
}

#[tokio::test]
async fn authored_latest_reminder_alias_keeps_its_language_and_omitted_consumers_stay_inactive() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Authored reminder</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"latest-reminder":{"language":"en","timeZone":"UTC"},"compaction-basic":{"auto":false}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    for (id, configured) in [("authored-reminder", true), ("authored-no-reminder", false)] {
        let path = profile.path().join(".agent-presets").join(id);
        fs::create_dir_all(&path).unwrap();
        let mut entries = vec![
            json!({"id":"presentation","name":"@hydraharness/harness-agent-tool-presentation","config":{"mode":"native"}}),
            json!({"id":"persona","name":"@deepseek-ai/dsh-persona","config":{"prefix":"A scoped reminder fixture.","complete":true,"includeRuntimeContext":false}}),
        ];
        if configured {
            entries.push(json!({"id":"reminder","name":"@deepseek-ai/dsh-latest-reminder","config":{"language":"fr","timeZone":"Pacific/Kiritimati"}}));
        }
        private_document(&path.join("agent.cordis.yml"), &json!(entries).to_string());
    }
    let registry = apply(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let mut observed = Vec::new();
    for (id, expected_count) in [("authored-reminder", 1), ("authored-no-reminder", 0)] {
        apply(
            &origin,
            "session.create",
            json!({"sessionId":id,"cwd":work.path(),"agentPreset":id}),
        )
        .await;
        submit(
            &origin,
            id,
            "Check this authored composition.",
            Some("America/Adak"),
        )
        .await;
        let call = next(&mut calls).await;
        assert!(tool_names(&call).is_empty());
        assert_eq!(
            call.payload["messages"][0],
            json!({"role":"system","content":"A scoped reminder fixture."})
        );
        let events = history(&origin, id).await;
        let readings = reminders(&events);
        assert_eq!(readings.len(), expected_count);
        if let Some(event) = readings.first() {
            let zone: Tz = "America/Adak".parse().unwrap();
            let at = DateTime::<Utc>::from_timestamp_millis(event["time"].as_i64().unwrap())
                .unwrap()
                .with_timezone(&zone);
            let weekday = [
                "Lundi", "Mardi", "Mercredi", "Jeudi", "Vendredi", "Samedi", "Dimanche",
            ][at.weekday().num_days_from_monday() as usize];
            assert_eq!(
                event["data"]["source"]["sections"][0]["text"],
                format!("{},{weekday},,Web,français", at.format("%Y-%m-%d"))
            );
            assert!(call.payload["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "user" && message["content"] == frame(event)));
        }
        call.answer("The authored reminder selection is recorded.")
            .await;
        completed(&origin, id, 1).await;
        observed.push(json!({"preset":id,"reminders":readings.len(),"tools":0}));
    }
    assert_eq!(
        apply(
            &origin,
            "pluginInventory/list",
            json!({"args":{"request":{}}})
        )
        .await,
        registry
    );
    assert_eq!(
        observed,
        vec![
            json!({"preset":"authored-reminder","reminders":1,"tools":0}),
            json!({"preset":"authored-no-reminder","reminders":0,"tools":0})
        ]
    );
    stop(child).await;
}

#[tokio::test]
async fn cold_chat_compaction_uses_its_scoped_policy_and_current_model() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Chat compaction</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"latest-reminder":{"language":"en","timeZone":"UTC"},
            "compaction-basic":{"auto":false,"maxTokens":64,
                "summarizationProvider":"unavailable-global-summary-provider",
                "summarizationModel":"unavailable-global-summary-model"}})
        .to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let session = "chat-scoped-compaction";
    apply(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":work.path(),"agentPreset":"chat"}),
    )
    .await;
    submit(
        &origin,
        session,
        &"CHAT_HISTORICAL_DETAIL ".repeat(600),
        Some("UTC"),
    )
    .await;
    next(&mut calls)
        .await
        .answer("Chat background is recorded.")
        .await;
    let saved = completed(&origin, session, 1).await;
    assert_eq!(reminders(&saved).len(), 1);
    stop(child).await;

    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, saved);
    let command = tokio::spawn({
        let origin = origin.clone();
        async move {
            apply(
                &origin,
                "commands/execute",
                json!({"args":{"agentId":session,"line":"/compact"}}),
            )
            .await
        }
    });
    let summary = next(&mut calls).await;
    assert_eq!(summary.payload["model"], MODEL_ID);
    assert_eq!(summary.payload["max_tokens"], 65_536);
    assert!(summary.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .starts_with("You are now acting as a compaction engine"));
    summary
        .answer("The earlier Chat background remains available.")
        .await;
    let receipt = timeout(WAIT, command).await.unwrap().unwrap();
    assert_eq!(receipt["result"]["kind"], "success", "{receipt}");
    let compacted = history(&origin, session).await;
    let checkpoints = compacted
        .iter()
        .filter(|event| event["type"] == "compaction/summary")
        .collect::<Vec<_>>();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(receipt["result"]["sourceEventSeq"], checkpoints[0]["seq"]);
    assert_eq!(reminders(&compacted), reminders(&saved));
    submit(
        &origin,
        session,
        "Continue from Chat's scoped checkpoint.",
        Some("UTC"),
    )
    .await;
    let continued = next(&mut calls).await;
    assert!(continued
        .payload
        .to_string()
        .contains("The earlier Chat background remains available."));
    assert!(!continued
        .payload
        .to_string()
        .contains("CHAT_HISTORICAL_DETAIL"));
    assert_eq!(tool_names(&continued), ["web_fetch", "web_search"]);
    continued
        .answer("Chat continued from its own checkpoint.")
        .await;
    let finished = completed(&origin, session, 2).await;
    assert_eq!(reminders(&finished).len(), 2);
    stop(child).await;
}
