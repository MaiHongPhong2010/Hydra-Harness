//! Exercise finalized Action Cards, local plugin enablement and durable status input over Web.

use super::*;

const SESSION: &str = "native-action-cards";
const PLUGIN: &str = "hydra-native:tool-result-pruner";

fn card(title: &str) -> Value {
    json!({"action":"enable_official_plugin","title":format!(" {title} "),"brief":" Enable the optional native plugin. ","details":{"name":PLUGIN}})
}

fn fenced(value: Value) -> String {
    format!("```action-card\n{value}\n```")
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let reply = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(reply["ok"], true, "{method}: {reply}");
    reply["value"].clone()
}

async fn act(origin: &str, session: &str, card: &str, verb: &str) -> Value {
    request(
        origin,
        "actionCards/act",
        json!({"args":{"sessionId":session,"cardId":card,"verb":verb}}),
    )
    .await
}

async fn history(origin: &str, session: &str) -> Value {
    request(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await
}

fn events(page: &Value) -> Vec<Value> {
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

fn projection(page: &Value) -> &Value {
    &page["projections"]["values"]["actionCards"]
}

async fn completed(origin: &str, session: &str, count: usize) -> Value {
    timeout(WAIT, async {
        loop {
            let page = history(origin, session).await;
            if events(&page)
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count()
                == count
            {
                return page;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn no_model(calls: &mut mpsc::Receiver<ModelCall>) {
    assert!(
        timeout(Duration::from_millis(80), calls.recv())
            .await
            .is_err(),
        "Action Card interactions must not start model work"
    );
}

async fn submit(origin: &str, text: &str) {
    request(origin, "session.prompt", prompt(SESSION, text)).await;
}

async fn live(mux: &mut WebSocketStream<TcpStream>, expected: &Value, seq: u64) {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(mux).await;
            if frame["type"] == "session/projection"
                && frame["sessionId"] == SESSION
                && frame["key"] == "actionCards"
                && frame["value"] == *expected
            {
                assert_eq!(frame["seq"], seq);
                return;
            }
        }
    })
    .await
    .unwrap();
}

fn assistant(page: &Value, marker: &str) -> Value {
    let matching: Vec<_> = events(page)
        .into_iter()
        .filter(|event| {
            event["type"] == "assistant/message"
                && event["data"]["message"]["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|block| {
                        block["type"] == "text" && block["text"].as_str().unwrap().contains(marker)
                    })
        })
        .collect();
    assert_eq!(matching.len(), 1);
    matching[0].clone()
}

fn proposal(id: &str, turn: u64, title: &str) -> Value {
    json!({"cardId":id,"turn":turn,"action":"enable_official_plugin","title":title,"brief":"Enable the optional native plugin.","details":{"name":PLUGIN}})
}

fn decision(page: &Value, card: &str) -> Value {
    let matching: Vec<_> = events(page)
        .into_iter()
        .filter(|event| event["type"] == "action-cards/decision" && event["data"]["cardId"] == card)
        .collect();
    assert_eq!(matching.len(), 1, "one durable decision per settled card");
    assert_eq!(matching[0]["ignorable"], true);
    matching[0].clone()
}

async fn plugin(origin: &str) -> Value {
    let inventory = request(
        origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    inventory["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["entryId"] == PLUGIN)
        .unwrap()
        .clone()
}

fn notices(page: &Value) -> Vec<Value> {
    events(page)
        .into_iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "action-cards"
        })
        .collect()
}

fn notice_once(call: &ModelCall, notice: &Value) {
    assert_eq!(notice["surfaceOp"], "append");
    assert_eq!(notice["data"]["role"], "user");
    assert!(uuid::Uuid::parse_str(notice["data"]["id"].as_str().unwrap()).is_ok());
    assert_eq!(notice["data"]["source"]["form"], "notice");
    assert!(notice["data"]["source"]["through"].is_u64());
    let text: String = notice["data"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| {
            assert_eq!(block["type"], "text");
            block["text"].as_str().unwrap()
        })
        .collect();
    assert!(!text.is_empty());
    notice_status(notice);
    let count = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && message["content"] == text)
        .count();
    assert_eq!(
        count, 1,
        "one exact durable notice in the next ordinary request"
    );
}

fn notice_status(notice: &Value) -> Value {
    let content = notice["data"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"], "text");
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.starts_with("Latest status of action cards from user actions and background work. These are status facts, not a request to start or retry work. Use these receipts instead of the earlier proposal when describing progress.\n"));
    assert!(text
        .lines()
        .any(|line| line == "Continue with the user’s current request."));
    serde_json::from_str(text.lines().last().unwrap()).unwrap()
}

fn normalize(value: &mut Value, replacements: &[(&str, &str)]) {
    match value {
        Value::String(text) => {
            for (from, to) in replacements {
                *text = text.replace(from, to);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize(item, replacements);
            }
        }
        Value::Object(fields) => {
            for (mut key, mut item) in std::mem::take(fields) {
                for (from, to) in replacements {
                    key = key.replace(from, to);
                }
                normalize(&mut item, replacements);
                fields.insert(key, item);
            }
        }
        _ => {}
    }
}

fn snapshot(section: &str, value: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-action-cards.json")).unwrap();
    assert_eq!(
        value, expected[section],
        "Actual Action Card {section}: {value:#}"
    );
}

#[tokio::test]
async fn web_action_cards_offer_once_settle_locally_and_replay_status_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    assert!(fs::read_dir(profile.path()).unwrap().next().is_none());
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Native Action Cards</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"compaction-basic":{"auto":false},"plugins":{"enabled":{(PLUGIN):false}}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
    let workspace_id = &workspace["workspace"]["workspaceId"];
    request(
        &origin,
        "session.create",
        json!({"sessionId":SESSION,"workspaceId":workspace_id,"agentPreset":"standard"}),
    )
    .await;
    let initial = plugin(&origin).await;
    assert_eq!(initial["enabled"], false);
    assert!(initial.get("pendingEnabled").is_none());
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, "Offer one optional plugin card.").await;
    let first = next(&mut calls).await;
    let masked = fenced(card("Masked nested card"));
    let text = format!(
        "````json\n{masked}\n````\n\n```action-card\n{{\"action\":17}}\n```\n\n{}\n\n{}",
        fenced(card("Dismiss choice")),
        fenced(card("Ignored later fence"))
    );
    first.event(json!({"choices":[{"delta":{"reasoning_content":fenced(card("Reasoning is not a proposal")),"content":text}}]})).await;
    timeout(WAIT, async {
        loop {
            let frame = next_frame(&mut mux).await;
            if frame["type"] == "session/projection" && frame["key"] == "actionCards" {
                assert!(frame["value"]["proposals"].as_object().unwrap().is_empty());
            }
            if frame["type"] == "session/event"
                && frame["event"]["type"] == "assistant/chunk"
                && frame["event"]["data"]
                    .to_string()
                    .contains("Dismiss choice")
            {
                return;
            }
        }
    })
    .await
    .unwrap();
    let streaming = history(&origin, SESSION).await;
    assert!(
        projection(&streaming).is_null()
            || projection(&streaming)["proposals"]
                .as_object()
                .unwrap()
                .is_empty()
    );
    mcp::tool_call(&first, "cards-todo", "todo_write", json!({"todos":[]})).await;
    let followup = next(&mut calls).await;
    let offered = history(&origin, SESSION).await;
    let first_message = assistant(&offered, "Dismiss choice");
    let first_id = first_message["data"]["message"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut offers = json!({"proposals":{},"decisions":{}});
    offers["proposals"][&first_id] = proposal(&first_id, 1, "Dismiss choice");
    assert_eq!(projection(&offered), &offers);
    let first_commit_end = events(&offered)
        .into_iter()
        .find(|event| event["type"] == "tool/call" && event["data"]["callId"] == "cards-todo")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    assert!(first_commit_end > first_message["seq"].as_u64().unwrap());
    live(&mut mux, &offers, first_commit_end).await;
    followup
        .answer(&fenced(card("Ignored later assistant")))
        .await;
    let finished = completed(&origin, SESSION, 1).await;
    let ignored_id = assistant(&finished, "Ignored later assistant")["data"]["message"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(projection(&finished), &offers);
    assert!(projection(&finished)["proposals"]
        .get(&ignored_id)
        .is_none());

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for origin_header in [None, Some("http://localhost:1")] {
        let mut request = client.post(format!("{origin}/api/actionCards/act"));
        if let Some(value) = origin_header {
            request = request.header("origin", value);
        }
        let response=request.json(&json!({"type":"client-request","method":"actionCards/act","rpcId":"foreign-action","payload":{"args":{"sessionId":SESSION,"cardId":first_id,"verb":"enable"}}})).send().await.unwrap();
        if origin_header.is_some() {
            assert_eq!(response.status(), 403);
        } else {
            assert_eq!(response.status(), 200);
            let reply: Value = response.json().await.unwrap();
            assert_eq!(
                reply["result"],
                json!({"ok":true,"value":{"status":"refused","reason":"access-denied"}})
            );
        }
    }
    let unknown = act(&origin, SESSION, "unknown-card", "dismiss").await;
    assert_eq!(unknown, json!({"status":"refused","reason":"unknown"}));
    let unavailable = act(&origin, SESSION, &first_id, "install").await;
    assert_eq!(
        unavailable,
        json!({"status":"refused","reason":"unavailable"})
    );
    request(
        &origin,
        "session.create",
        json!({"sessionId":"cards-other","workspaceId":workspace_id}),
    )
    .await;
    assert_eq!(
        act(&origin, "cards-other", &first_id, "dismiss").await,
        unknown
    );
    request(
        &origin,
        "workspace.archiveSession",
        json!({"sessionId":"cards-other"}),
    )
    .await;
    assert_eq!(
        act(&origin, "cards-other", &first_id, "dismiss").await,
        json!({"status":"refused","reason":"not-live-root"})
    );
    assert_eq!(
        act(&origin, "cards-missing", &first_id, "dismiss").await,
        json!({"status":"refused","reason":"not-live-root"})
    );
    let dismissed = act(&origin, SESSION, &first_id, "dismiss").await;
    assert_eq!(
        dismissed,
        json!({"status":"settled","decision":{"cardId":first_id,"action":"enable_official_plugin","phase":"dismissed"}})
    );
    let dismissed_page = history(&origin, SESSION).await;
    let dismissed_event = decision(&dismissed_page, &first_id);
    assert_eq!(dismissed_event["data"], dismissed["decision"]);
    assert!(notices(&dismissed_page).is_empty());
    let dismissed_rows = events(&dismissed_page);
    assert_eq!(act(&origin, SESSION, &first_id, "dismiss").await, dismissed);
    assert_eq!(events(&history(&origin, SESSION).await), dismissed_rows);
    no_model(&mut calls).await;
    live(
        &mut mux,
        projection(&dismissed_page),
        dismissed_event["seq"].as_u64().unwrap(),
    )
    .await;

    submit(&origin, "Offer the optional plugin again after dismissal.").await;
    let second = next(&mut calls).await;
    let second_page = history(&origin, SESSION).await;
    let first_notice = notices(&second_page);
    assert_eq!(first_notice.len(), 1);
    assert_eq!(
        first_notice[0]["data"]["source"],
        json!({"kind":"action-cards","form":"notice","through":dismissed_event["seq"]})
    );
    notice_once(&second, &first_notice[0]);
    second
        .answer(&fenced(card("Enable pruning on restart")))
        .await;
    let second_page = completed(&origin, SESSION, 2).await;
    let enable_id = assistant(&second_page, "Enable pruning on restart")["data"]["message"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        projection(&second_page)["proposals"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        projection(&second_page)["proposals"][&enable_id],
        proposal(&enable_id, 2, "Enable pruning on restart")
    );
    let enabled = act(&origin, SESSION, &enable_id, "enable").await;
    assert_eq!(
        enabled,
        json!({"status":"settled","decision":{"cardId":enable_id,"action":"enable_official_plugin","phase":"enabled","data":{"application":"restart-required"}}})
    );
    let pending = plugin(&origin).await;
    assert_eq!(pending["enabled"], false);
    assert_eq!(pending["pendingEnabled"], true);
    let enabled_page = history(&origin, SESSION).await;
    let enabled_event = decision(&enabled_page, &enable_id);
    assert_eq!(enabled_event["data"], enabled["decision"]);
    assert_eq!(notices(&enabled_page).len(), 1);
    no_model(&mut calls).await;
    let saved = events(&enabled_page);
    let saved_view = projection(&enabled_page).clone();
    assert_eq!(events(&history(&origin, SESSION).await), saved);
    drop(mux);
    stop(child).await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let restarted = history(&origin, SESSION).await;
    assert_eq!(events(&restarted), saved);
    assert_eq!(projection(&restarted), &saved_view);
    let active = plugin(&origin).await;
    assert_eq!(active["enabled"], true);
    assert!(active.get("pendingEnabled").is_none());
    assert_eq!(act(&origin, SESSION, &enable_id, "enable").await, enabled);
    assert_eq!(events(&history(&origin, SESSION).await), saved);
    no_model(&mut calls).await;
    submit(&origin, "Continue ordinary work after restart.").await;
    let third = next(&mut calls).await;
    let third_page = history(&origin, SESSION).await;
    let all_notices = notices(&third_page);
    assert_eq!(all_notices.len(), 2);
    assert_eq!(
        all_notices[1]["data"]["source"],
        json!({"kind":"action-cards","form":"notice","through":enabled_event["seq"]})
    );
    for notice in &all_notices {
        notice_once(&third, notice);
    }
    third
        .answer("Ordinary work continues without repeating the action.")
        .await;
    completed(&origin, SESSION, 3).await;
    submit(&origin, "Replay the already acknowledged status once.").await;
    let fourth = next(&mut calls).await;
    let fourth_page = history(&origin, SESSION).await;
    assert_eq!(notices(&fourth_page), all_notices);
    for notice in &all_notices {
        notice_once(&fourth, notice);
    }
    fourth.answer("The status notices remain stable.").await;
    completed(&origin, SESSION, 4).await;
    let settings = yaml_rust2::YamlLoader::load_from_str(
        &fs::read_to_string(profile.path().join("settings.yaml")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        settings[0]["plugins"]["enabled"][PLUGIN].as_bool(),
        Some(true)
    );
    let mut actual = json!({"projection":saved_view,"dismissed":dismissed,"enabled":enabled,"refused":[unknown,unavailable],"firstAssistantIdMatches":true,"oneProposalPerTurn":true,"notices":all_notices.iter().map(|notice|json!({"source":notice["data"]["source"],"statuses":notice_status(notice)})).collect::<Vec<_>>(),"noAutomaticModelRequests":true,"repeatDismissUnchanged":true,"restartHistoryExact":true,"pendingEnabled":true,"activeAfterRestart":true,"profileEnabled":true});
    normalize(
        &mut actual,
        &[(&first_id, "$DISMISS_CARD"), (&enable_id, "$ENABLE_CARD")],
    );
    for notice in actual["notices"].as_array_mut().unwrap() {
        notice["source"]["through"] = json!("$DECISION_SEQ");
    }
    snapshot("lifecycle", actual);
    stop(child).await;
}

#[tokio::test]
async fn child_assistant_cards_remain_unoffered_and_cannot_enable_plugins() {
    let profile = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"plugins":{"enabled":{(PLUGIN):false}}}).to_string(),
    );
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Subagent Action Card isolation</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    request(
        &origin,
        "session.create",
        json!({"sessionId":SESSION,"cwd":work.path(),"agentPreset":"standard"}),
    )
    .await;
    submit(
        &origin,
        "Delegate a held task before verifying card isolation.",
    )
    .await;
    let first = next(&mut calls).await;
    mcp::tool_call(&first,"cards-child","subagent",json!({"description":"Action Card isolation child","prompt":"Return the fixture card in your own final reply.","run_in_background":true})).await;
    let a = next(&mut calls).await;
    let b = next(&mut calls).await;
    let is_parent = |call: &ModelCall| {
        call.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["tool_call_id"] == "cards-child")
    };
    let (parent, child) = if is_parent(&a) {
        (a, b)
    } else {
        assert!(is_parent(&b));
        (b, a)
    };
    let catalog = request(&origin, "subagent.list", json!({"parentSessionId":SESSION})).await;
    let child_id = catalog["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["label"] == "Action Card isolation child")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    child.answer(&fenced(card("Unowned child proposal"))).await;
    let page=timeout(WAIT,async {
        loop {
            let page=request(&origin,"subagent.history",json!({"parentSessionId":SESSION,"childSessionId":child_id,"mode":"continuable","maxMessages":1000})).await;
            if events(&page).iter().any(|event|event["type"] == "turn/end") {return page;}
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    let child_card = assistant(&page, "Unowned child proposal")["data"]["message"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        projection(&page).is_null()
            || projection(&page)["proposals"]
                .as_object()
                .unwrap()
                .is_empty()
    );
    let refused = act(&origin, child_id, &child_card, "enable").await;
    assert_eq!(
        refused,
        json!({"status":"refused","reason":"not-live-root"})
    );
    let unchanged = plugin(&origin).await;
    assert_eq!(unchanged["enabled"], false);
    assert!(unchanged.get("pendingEnabled").is_none());
    snapshot(
        "subagent",
        json!({"proposalAbsent":true,"refused":refused,"pluginUnchanged":true}),
    );
    stop(process).await;
    drop(parent);
}
