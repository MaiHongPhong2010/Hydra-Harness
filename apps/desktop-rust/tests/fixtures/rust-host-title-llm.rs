//! Exercise background title calls through the native Host, model stream and durable log.

use super::*;

#[path = "rust-host-title-models.rs"]
mod models;

const FIRST: &str = "hydra-native:session-title-first-prompt-llm";
const ALL: &str = "hydra-native:session-title-all-prompts-llm";
pub(super) const TITLE_SYSTEM: &str = "Create a concise title for an AI coding-assistant session from the supplied human messages.\nReturn only the title on one line, **in plain text of natural language**, with no quotes, prefix, explanation, Markdown, XML, or terminal control codes. No code is allowed.\nUse the language of the messages.\nAim for about 5 words in non-CJK languages or 10 CJK characters.";
const FRAME: &str = "Generate the session title from this JSON array of human messages:\n";

fn configure(profile: &Path, all: bool, policy: Value) {
    let mut settings = json!({"plugins":{"enabled":{}},"compaction-basic":{"auto":false}});
    settings["plugins"]["enabled"][FIRST] = json!(!all);
    settings["plugins"]["enabled"][ALL] = json!(all);
    settings[if all {
        "session-title-all-prompts-llm"
    } else {
        "session-title-first-prompt-llm"
    }] = policy;
    private_document(&profile.join("settings.yaml"), &format!("{settings}\n"));
}

fn user_text(call: &ModelCall) -> &str {
    call.payload["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .expect("text-only title message")
}

fn is_title(call: &ModelCall) -> bool {
    call.payload["messages"][0]["role"] == "system"
        && call.payload["messages"][0]["content"]
            .as_str()
            .is_some_and(|text| text.starts_with("Create a concise title"))
}

pub(super) async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn pair(calls: &mut mpsc::Receiver<ModelCall>) -> (ModelCall, ModelCall) {
    let a = next(calls).await;
    let b = next(calls).await;
    assert_ne!(
        is_title(&a),
        is_title(&b),
        "one conversation and one auxiliary request"
    );
    if is_title(&a) {
        (b, a)
    } else {
        (a, b)
    }
}

pub(super) async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

pub(super) async fn read(origin: &str, id: &str) -> Value {
    let reply = rpc(
        origin,
        "session.history",
        "title-history",
        json!({"sessionId":id}),
    )
    .await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply
}

pub(super) async fn wait_events(
    origin: &str,
    id: &str,
    ready: impl Fn(&[Value]) -> bool,
) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history_events(&read(origin, id).await);
            if ready(&events) {
                return events;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

pub(super) async fn create(origin: &str, work: &Path, id: &str) {
    let result = rpc(
        origin,
        "session.create",
        "title-create",
        json!({"sessionId":id,"cwd":work}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}

pub(super) async fn submit(origin: &str, id: &str, text: &str) {
    assert_eq!(
        rpc(origin, "session.prompt", text, prompt(id, text)).await["ok"],
        true
    );
}

pub(super) fn title_rows(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| event["type"] == "session/title")
        .collect()
}

#[tokio::test]
async fn first_title_runs_beside_main_and_commits_after_idle_without_leaking_or_billing() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Background title</title>",
    )
    .unwrap();
    configure(profile.path(), false, json!({}));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "first-model-title";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    let input = "Build a durable project index\nwith exact source input";
    submit(&origin, id, input).await;
    let (main, title) = pair(&mut calls).await;
    assert_eq!(title.payload["messages"][0]["content"], TITLE_SYSTEM);
    assert_eq!(title.payload["max_tokens"], 64);
    assert!(title
        .payload
        .get("tools")
        .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)));
    assert!(!main
        .payload
        .to_string()
        .contains("Generate the session title"));
    let before = history_events(&read(&origin, id).await);
    let human = before
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap();
    let framed = format!("{FRAME}{}", json!([{"seq":human["seq"],"text":input}]));
    assert_eq!(user_text(&title), framed);
    let request = before
        .iter()
        .find(|event| event["type"] == "session/title-llm-request")
        .unwrap();
    assert!(request.get("surfaceOp").is_none());
    assert_eq!(
        request["data"]["titleProvider"],
        "session-title-first-prompt-llm"
    );
    assert_eq!(request["data"]["messageSeqs"], json!([human["seq"]]));
    assert_eq!(
        request["data"]["route"],
        json!({"provider":"rust-chat-completions","model":MODEL_ID})
    );
    assert_eq!(request["data"]["system"], TITLE_SYSTEM);
    assert_eq!(request["data"]["maxTokens"], 64);
    assert_eq!(
        request["data"]["messages"][0]["source"]["plugin"],
        "hydra-session-title-llm"
    );
    assert_eq!(request["data"]["messages"][0]["content"][0]["text"], framed);
    main.event(json!({"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":7}}))
        .await;
    main.answer("Main response completed before its title.")
        .await;
    ended(&mut mux).await;
    assert_eq!(
        title_rows(&history_events(&read(&origin, id).await)).len(),
        1
    );
    title
        .event(json!({"choices":[],"usage":{"prompt_tokens":9000,"completion_tokens":400}}))
        .await;
    title
        .answer("  \u{1b}[31mDurable project index\u{1b}[0m \n")
        .await;
    let events = wait_events(&origin, id, |events| title_rows(events).len() == 2).await;
    let accepted = title_rows(&events)[1];
    assert_eq!(
        accepted["data"],
        json!({"title":"Durable project index","messageSeqs":[human["seq"]],"source":{"kind":"provider","provider":"session-title-first-prompt-llm","model":{"provider":"rust-chat-completions","model":MODEL_ID}}})
    );
    assert!(accepted.get("surfaceOp").is_none());
    assert!(
        accepted["seq"].as_u64().unwrap()
            > events
                .iter()
                .find(|event| event["type"] == "turn/end")
                .unwrap()["seq"]
                .as_u64()
                .unwrap()
    );
    let saved = read(&origin, id).await;
    assert_eq!(
        saved["value"]["projections"]["values"]["tokenUsage"],
        json!({"uncachedInputTokens":100,"outputTokens":7,"cacheReadTokens":0,"cacheWriteTokens":0})
    );
    let diagnostic = events
        .iter()
        .find(|event| {
            event["type"] == "llm/call-start" && event["data"]["purpose"] == "session-title"
        })
        .unwrap();
    assert!(diagnostic["seq"].as_u64().unwrap() > request["seq"].as_u64().unwrap());
    assert!(diagnostic["data"].get("turn").is_none() && diagnostic["data"].get("step").is_none());
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "assistant/message")
            .count(),
        1
    );
    for kind in ["turn/start", "turn/end", "request/header"] {
        assert_eq!(
            events.iter().filter(|event| event["type"] == kind).count(),
            1,
            "title work must not invent {kind}"
        );
    }
    assert!(!events.iter().any(|event| event["type"] == "tool/call"));
    let snapshot = json!({"title":{"title":accepted["data"]["title"],"sourceMessageCount":accepted["data"]["messageSeqs"].as_array().unwrap().len(),"source":accepted["data"]["source"]},"titleAfterTurn":true,"mainUsage":saved["value"]["projections"]["values"]["tokenUsage"],"auxiliaryTools":0,"titleInMainInput":false});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-session-title-llm.json"))
            .unwrap()
    );
    submit(&origin, id, "Continue without another first-prompt title").await;
    let main = next(&mut calls).await;
    assert!(!is_title(&main));
    assert!(!main.payload.to_string().contains("Durable project index"));
    main.answer("Continued.").await;
    ended(&mut mux).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(
        read(&origin, id).await["value"]["projections"]["values"]["title"],
        "Durable project index"
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn first_prompt_title_keeps_its_first_source_when_a_step_claims_two_human_messages() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Batched human title inputs</title>",
    )
    .unwrap();
    configure(profile.path(), false, json!({}));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "batched-first-title";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "control-primer",
            prompt(id, "\u{1b}]control-only primer")
        )
        .await["ok"],
        true
    );
    let primer = next(&mut calls).await;
    assert!(!is_title(&primer));
    let first = "First visible human title source";
    let second = "Second visible human title source";
    for (request_id, text) in [("first-steering", first), ("second-steering", second)] {
        let mut input = prompt(id, text);
        input["mode"] = json!("steer");
        assert_eq!(
            rpc(&origin, "session.prompt", request_id, input).await["ok"],
            true
        );
    }
    let pending = next_queue(&mut mux, 2).await;
    assert!(pending.iter().all(|item| item["placement"] == "steering"));
    assert!(calls.try_recv().is_err());
    primer
        .answer("Continue with the admitted steering messages.")
        .await;
    let (main, title) = pair(&mut calls).await;
    let events = history_events(&read(&origin, id).await);
    let human = |text: &str| {
        events
            .iter()
            .find(|event| {
                event["type"] == "user/message" && event["data"]["content"][0]["text"] == text
            })
            .unwrap()
    };
    let first_seq = human(first)["seq"].as_u64().unwrap();
    let second_seq = human(second)["seq"].as_u64().unwrap();
    assert_eq!(
        second_seq,
        first_seq + 1,
        "the step claims both admitted messages together"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "request/header")
            .count(),
        1
    );
    let request = events
        .iter()
        .find(|event| event["type"] == "session/title-llm-request")
        .unwrap();
    assert_eq!(request["data"]["messageSeqs"], json!([first_seq]));
    assert_eq!(
        user_text(&title),
        format!("{FRAME}{}", json!([{"seq":first_seq,"text":first}]))
    );
    assert!(!user_text(&title).contains(second));
    main.answer("Both steering messages were consumed.").await;
    ended(&mut mux).await;
    title.answer("First visible source title").await;
    let events = wait_events(&origin, id, |events| title_rows(events).len() == 2).await;
    assert_eq!(
        title_rows(&events)[1]["data"]["messageSeqs"],
        json!([first_seq])
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn manual_rename_cancels_a_late_provider_and_pins_later_human_prompts() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Pinned title</title>").unwrap();
    configure(profile.path(), false, json!({}));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "pinned-model-title";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "A first human request").await;
    let (main, title) = pair(&mut calls).await;
    let renamed = rpc(
        &origin,
        "session.rename",
        "pin",
        json!({"sessionId":id,"title":"My chosen title"}),
    )
    .await;
    assert_eq!(renamed["ok"], true, "{renamed}");
    timeout(WAIT, title.response.closed()).await.unwrap();
    let _=title.response.send(Ok(Frame::data(Bytes::from_static(b"data: {\"choices\":[{\"delta\":{\"content\":\"Stale title\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")))).await;
    drop(title);
    main.answer("Main work survives a title cancellation.")
        .await;
    ended(&mut mux).await;
    submit(&origin, id, "Another human input").await;
    let main = next(&mut calls).await;
    assert!(!is_title(&main));
    main.answer("Still pinned.").await;
    ended(&mut mux).await;
    let events = history_events(&read(&origin, id).await);
    let titles = title_rows(&events);
    assert_eq!(titles.len(), 2);
    assert_eq!(
        titles[1]["data"],
        json!({"title":"My chosen title","messageSeqs":[],"source":{"kind":"user"}})
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "session/title-llm-request")
            .count(),
        1
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn all_prompt_titles_supersede_inflight_work_when_the_main_header_is_unchanged() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>All title inputs</title>",
    )
    .unwrap();
    configure(profile.path(), true, json!({}));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "all-model-titles";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "First exact human input").await;
    let (main, old) = pair(&mut calls).await;
    main.answer("First response.").await;
    ended(&mut mux).await;
    submit(&origin, id, "Second exact human input").await;
    let (main, title) = pair(&mut calls).await;
    timeout(WAIT, old.response.closed()).await.unwrap();
    drop(old);
    let events = history_events(&read(&origin, id).await);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "request/header")
            .count(),
        1
    );
    let sources: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .map(|event| json!({"seq":event["seq"],"text":event["data"]["content"][0]["text"]}))
        .collect();
    assert_eq!(user_text(&title), format!("{FRAME}{}", json!(sources)));
    main.answer("Second response.").await;
    ended(&mut mux).await;
    title.answer("Latest all-prompt title").await;
    let events = wait_events(&origin, id, |events| {
        title_rows(events)
            .iter()
            .any(|event| event["data"]["source"]["kind"] == "provider")
    })
    .await;
    let titles = title_rows(&events);
    assert_eq!(titles.len(), 2);
    assert_eq!(
        titles[1]["data"]["source"]["provider"],
        "session-title-all-prompts-llm"
    );
    assert_eq!(
        titles[1]["data"]["messageSeqs"],
        json!(sources
            .iter()
            .map(|source| source["seq"].clone())
            .collect::<Vec<_>>())
    );
    assert_eq!(titles[1]["data"]["title"], "Latest all-prompt title");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "session/title-llm-request")
            .count(),
        2
    );
    stop(child).await;
}

#[tokio::test]
async fn title_deadline_keeps_fallback_and_does_not_retry_on_later_first_prompt_turns() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Title deadline</title>",
    )
    .unwrap();
    // The title deadline includes durable request logging and catalog resolution before HTTP.
    // Leave time to reach the model, then withhold its reply to exercise stream cancellation.
    let timeout_ms = 2_000_u64;
    configure(profile.path(), false, json!({"timeoutMs":timeout_ms}));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "title-deadline";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    let started = std::time::Instant::now();
    submit(&origin, id, "Keep the fallback after timeout").await;
    let (main, title) = pair(&mut calls).await;
    main.answer("The main request completes.").await;
    ended(&mut mux).await;
    timeout(WAIT, title.response.closed()).await.unwrap();
    assert!(
        started.elapsed() >= Duration::from_millis(timeout_ms),
        "the Host cancelled the pending title before its configured deadline"
    );
    drop(title);
    let events = wait_events(&origin, id, |events| {
        events.iter().any(|event| {
            event["type"] == "llm/call-end" && event["data"]["errorCode"] == "SESSION_TITLE_TIMEOUT"
        })
    })
    .await;
    assert_eq!(title_rows(&events).len(), 1);
    submit(&origin, id, "No automatic title retry").await;
    let main = next(&mut calls).await;
    assert!(!is_title(&main));
    main.answer("Fallback retained.").await;
    ended(&mut mux).await;
    let events = history_events(&read(&origin, id).await);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "session/title-llm-request")
            .count(),
        1
    );
    assert_eq!(title_rows(&events).len(), 1);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn title_provider_rejects_truncated_empty_or_tool_output_without_dispatching_it() {
    for (label, chunk) in [
        (
            "length",
            json!({"choices":[{"delta":{"content":"truncated title"},"finish_reason":"length"}]}),
        ),
        (
            "empty",
            json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
        ),
        (
            "tools",
            json!({"choices":[{"delta":{"content":"tool title","tool_calls":[{"index":0,"id":"title-write","function":{"name":"write","arguments":"{\"file_path\":\"must-not-write.txt\",\"content\":\"title tool\"}"}}]},"finish_reason":"tool_calls"}]}),
        ),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        fs::write(
            web.path().join("index.html"),
            "<title>Refused title output</title>",
        )
        .unwrap();
        configure(profile.path(), false, json!({}));
        let (endpoint, mut calls) = start_model().await;
        let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
        create(&origin, web.path(), label).await;
        let mut mux = socket(&origin, "events.mux").await;
        submit(&origin, label, "Retain this fallback title").await;
        let (main, title) = pair(&mut calls).await;
        main.answer("Conversation completed.").await;
        ended(&mut mux).await;
        title.event(chunk).await;
        title.send("data: [DONE]\n\n").await;
        drop(title);
        let events = wait_events(&origin, label, |events| {
            events
                .iter()
                .filter(|event| event["type"] == "llm/call-end")
                .count()
                == 2
        })
        .await;
        assert_eq!(title_rows(&events).len(), 1, "{label}");
        assert!(!events.iter().any(|event| event["type"] == "tool/call"));
        assert!(!web.path().join("must-not-write.txt").exists());
        stop(child).await;
    }
}

#[tokio::test]
async fn oversized_framed_title_input_does_not_dispatch_or_clip_human_text() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Bounded title input</title>",
    )
    .unwrap();
    configure(profile.path(), false, json!({"maxInputBytes":64}));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "oversized-title-input";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    let input="Complete original human text must reach the main model even when the auxiliary JSON framing exceeds its byte budget.";
    submit(&origin, id, input).await;
    let main = next(&mut calls).await;
    assert!(!is_title(&main));
    assert_eq!(
        model_inputs(&main),
        [input, working_directory_context(web.path()).as_str()]
    );
    main.answer("Original input received.").await;
    ended(&mut mux).await;
    let events = history_events(&read(&origin, id).await);
    assert!(!events
        .iter()
        .any(|event| event["type"] == "session/title-llm-request"));
    assert_eq!(title_rows(&events).len(), 1);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn sdk_eof_drains_held_title_work_and_releases_the_profile_owner() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    configure(profile.path(), false, json!({}));
    fs::write(
        web.path().join("index.html"),
        "<title>SDK title shutdown</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = jsonrpc::Peer::start("jsonrpc", profile.path(), &endpoint);
    peer.send(1, "initialize", json!({"cwd":web.path()})).await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(2,"session/prompt",json!({"sessionId":"sdk-title-eof","contentBlocks":[{"type":"text","text":"Hold auxiliary work after the main response"}]})).await;
    let (main, title) = pair(&mut calls).await;
    main.answer("Main SDK response.").await;
    loop {
        let frame = peer.frame().await;
        if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
            break;
        }
    }
    peer.eof().await;
    assert!(title.response.is_closed());
    drop(title);
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let events = history_events(&read(&origin, "sdk-title-eof").await);
    assert_eq!(title_rows(&events).len(), 1);
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "turn/end"
                && event["data"]["reason"]["kind"] == "completed")
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn title_settings_reject_bad_limits_routes_and_conflicting_provider_composition() {
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Rejected title configuration</title>",
    )
    .unwrap();
    let mut policies = vec![
        json!({"provider":"only-provider"}),
        json!({"model":"only-model"}),
        json!({"provider":"","model":"model"}),
        json!({"timeoutMs":2147483648u64}),
        json!({"unrecognized":1}),
    ];
    for key in [
        "targetWords",
        "targetCjkCharacters",
        "maxInputBytes",
        "maxOutputTokens",
        "timeoutMs",
    ] {
        for value in [
            json!(0),
            json!(1.5),
            Value::Null,
            json!(9007199254740992u64),
        ] {
            policies.push(json!({(key):value}));
        }
    }
    for policy in policies {
        let profile = tempfile::tempdir().unwrap();
        configure(profile.path(), false, policy);
        let original = fs::read(profile.path().join("settings.yaml")).unwrap();
        let mut command = raw_host_command(
            profile.path(),
            web.path(),
            "http://127.0.0.1:9/v1/chat/completions",
        );
        command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(!output.status.success());
        assert_eq!(
            fs::read(profile.path().join("settings.yaml")).unwrap(),
            original
        );
    }
    for enabled in [
        json!({(FIRST):true,(ALL):true}),
        json!({"hydra-native:session-titles":false,(FIRST):true,(ALL):false}),
    ] {
        let profile = tempfile::tempdir().unwrap();
        private_document(
            &profile.path().join("settings.yaml"),
            &json!({"plugins":{"enabled":enabled}}).to_string(),
        );
        let mut command = raw_host_command(
            profile.path(),
            web.path(),
            "http://127.0.0.1:9/v1/chat/completions",
        );
        command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(!output.status.success());
    }
}

#[tokio::test]
async fn complete_title_requests_validate_their_exact_raw_human_input_without_repair() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Title request replay</title>",
    )
    .unwrap();
    configure(profile.path(), false, json!({}));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "title-request-corruption";
    create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "Exact original human input").await;
    let (main, title) = pair(&mut calls).await;
    main.answer("Conversation stored.").await;
    ended(&mut mux).await;
    title.answer("Original request title").await;
    wait_events(&origin, id, |events| title_rows(events).len() == 2).await;
    stop(child).await;
    let path = transcript_path(profile.path(), id);
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let original: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let seq = original
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    for mutation in 0..9 {
        let mut rows = original.clone();
        let request = rows
            .iter_mut()
            .find(|event| event["type"] == "session/title-llm-request")
            .unwrap();
        match mutation {
            0 => request["data"]["messageSeqs"] = json!([999999]),
            1 => request["data"]["titleProvider"] = json!(""),
            2 => request["data"]["route"]["model"] = json!(""),
            3 => request["data"]["maxTokens"] = json!(0),
            4 => {
                request["data"]["messages"][0]["content"][0]["text"] = json!(format!(
                    "{FRAME}{}",
                    json!([{"seq":seq,"text":"Different but valid human text"}])
                ))
            }
            5 => request["surfaceOp"] = json!("append"),
            6 => request["data"]["messages"][0]["source"]["kind"] = json!("user"),
            7 => request["data"]["system"] = Value::Null,
            8 => request["data"]["messages"] = json!([]),
            _ => unreachable!(),
        }
        let bytes: Vec<_> = rows.into_iter().flat_map(checksummed_frame).collect();
        fs::write(&path, &bytes).unwrap();
        let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
        let refused = rpc(
            &origin,
            "session.history",
            "corrupt-request",
            json!({"sessionId":id}),
        )
        .await;
        assert_ne!(refused["ok"], true, "mutation {mutation}: {refused}");
        assert_eq!(
            fs::read(&path).unwrap(),
            bytes,
            "mutation {mutation} must not repair a complete record"
        );
        stop(child).await;
    }
}
