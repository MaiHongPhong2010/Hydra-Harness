//! Run goal tools and automatic continuation through real native model turns.

use super::*;

const OBJECTIVE: &str = "Verify a \"local\" result\nKeep the workspace evidence";

async fn start(profile: &Path, work: &Path, endpoint: &str, session: &str) -> (Child, String) {
    fs::write(work.join("index.html"), "<title>Goal rounds</title>").unwrap();
    let (child, origin) = start_host(profile, work, endpoint).await;
    let registered = rpc(
        &origin,
        "workspace.create",
        "goal-round-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let workspace = &registered["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string());
    let opened = rpc(
        &origin,
        "session.create",
        "goal-round-session",
        json!({"sessionId":session,"workspaceId":workspace}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
    (child, origin)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn invoke(call: &ModelCall, id: &str, name: &str, arguments: Value) {
    assert!(
        call.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == name),
        "{name} is absent: {}",
        call.payload
    );
    mcp::tool_call(call, id, name, arguments).await;
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("result {id} missing: {}", call.payload))["content"]
        .as_str()
        .unwrap()
}

fn value(call: &ModelCall, id: &str) -> Value {
    serde_json::from_str(result(call, id)).unwrap_or_else(|error| {
        panic!(
            "goal result {id} is not JSON: {error}: {}",
            result(call, id)
        )
    })
}

async fn history(origin: &str, session: &str) -> Value {
    let response = rpc(
        origin,
        "session.history",
        "goal-round-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    response
}

fn goal(response: &Value) -> &Value {
    &response["value"]["projections"]["values"]["goal"]
}

async fn wait_history(origin: &str, session: &str, ready: impl Fn(&Value) -> bool) -> Value {
    timeout(WAIT, async {
        loop {
            let response = history(origin, session).await;
            if ready(&response) {
                return response;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn assert_idle(origin: &str, session: &str) {
    timeout(WAIT, async {
        loop {
            let listed = rpc(origin, "session.list", "goal-round-idle", json!({})).await;
            let item = listed["value"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["sessionId"] == session)
                .unwrap();
            if item["running"] == false {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

fn round_prompt(maximum: u64) -> String {
    format!(
        "<goal_round>\nObjective: {}\nRound: 1/{maximum}\n\n\
Continue working toward the objective in this same session. Treat the current workspace, \
tool results, and durable session state as authoritative; inspect them instead of assuming \
earlier narration is still current. Make concrete progress and verify the result. Before \
claiming completion, gather evidence that the whole objective is achieved, read the current \
goal, and mark it complete. If work remains, leave the goal active for the next round. Follow \
the configured goal-tool policy before reporting a blocker.\n</goal_round>",
        serde_json::to_string(OBJECTIVE).unwrap()
    )
}

async fn begin(
    origin: &str,
    session: &str,
    maximum: u64,
    calls: &mut mpsc::Receiver<ModelCall>,
) -> (ModelCall, Value) {
    let admitted = rpc(
        origin,
        "session.prompt",
        "human-goal-request",
        prompt(session, "Keep working until the local result is verified"),
    )
    .await;
    assert_eq!(admitted["ok"], true, "{admitted}");
    let human = next(calls).await;
    invoke(
        &human,
        "human-create",
        "create_goal",
        json!({"objective":OBJECTIVE,"max_goal_rounds":maximum}),
    )
    .await;
    let created = next(calls).await;
    let initial = value(&created, "human-create");
    assert_eq!(initial["activation"], "armed");
    assert_eq!(initial["goal"]["revision"], 1);
    assert_eq!(initial["goal"]["roundsStarted"], 0);
    assert_eq!(initial["goal"]["phase"], "active");
    assert_eq!(initial["goal"]["maxGoalRounds"], maximum);
    invoke(&created, "human-get", "get_goal", json!({})).await;
    let read = next(calls).await;
    assert_eq!(value(&read, "human-get"), initial);
    read.answer("The goal is active; continuing with the same session.")
        .await;
    let automatic = next(calls).await;
    assert_eq!(
        model_inputs(&automatic).last().copied(),
        Some(round_prompt(maximum).as_str())
    );
    let events = history_events(&history(origin, session).await);
    let admitted_rounds: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "goal"
        })
        .collect();
    assert_eq!(admitted_rounds.len(), 1);
    assert_eq!(
        admitted_rounds[0]["data"]["source"],
        json!({"kind":"goal","goalId":initial["goal"]["id"],"revision":1,"round":1})
    );
    assert_eq!(
        admitted_rounds[0]["data"]["content"],
        json!([{"type":"text","text":round_prompt(maximum)}])
    );
    (automatic, initial)
}

fn normalize(value: &mut Value, identities: &[(String, String)]) {
    match value {
        Value::String(text) => {
            for (identity, label) in identities {
                *text = text.replace(identity, label);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize(item, identities);
            }
        }
        Value::Object(fields) => {
            for item in fields.values_mut() {
                normalize(item, identities);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn direct_human_goal_tools_enter_one_round_and_complete_with_a_retained_wrapup() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "goal-tools-completion";
    let (child, origin) = start(profile.path(), work.path(), &endpoint, session).await;
    let (automatic, initial) = begin(&origin, session, 4, &mut calls).await;
    invoke(
        &automatic,
        "goal-write",
        "write",
        json!({"file_path":"goal-result.txt","content":"Verified native goal output\n"}),
    )
    .await;
    let written = next(&mut calls).await;
    assert_eq!(
        fs::read_to_string(work.path().join("goal-result.txt")).unwrap(),
        "Verified native goal output\n"
    );
    invoke(
        &written,
        "goal-read",
        "read",
        json!({"file_path":"goal-result.txt"}),
    )
    .await;
    let verified = next(&mut calls).await;
    assert!(result(&verified, "goal-read").contains("1: Verified native goal output"));
    invoke(&verified, "round-get", "get_goal", json!({})).await;
    let current = next(&mut calls).await;
    let observed = value(&current, "round-get");
    assert_eq!(observed["goal"]["id"], initial["goal"]["id"]);
    assert_eq!(observed["goal"]["revision"], 1);
    assert_eq!(observed["goal"]["roundsStarted"], 1);
    assert_eq!(observed["activation"], "armed");
    invoke(
        &current,
        "nonhuman-create",
        "create_goal",
        json!({"objective":"An unauthorized replacement"}),
    )
    .await;
    let denied_create = next(&mut calls).await;
    assert!(result(&denied_create, "nonhuman-create").contains("requires a direct human turn"));
    invoke(&denied_create, "nonhuman-edit", "update_goal", json!({"goal_id":observed["goal"]["id"],"revision":observed["goal"]["revision"],"action":"edit","objective":"Unauthorized edited objective"})).await;
    let denied_edit = next(&mut calls).await;
    assert!(result(&denied_edit, "nonhuman-edit").contains("requires a direct human turn"));
    invoke(&denied_edit, "early-blocked", "update_goal", json!({"goal_id":observed["goal"]["id"],"revision":observed["goal"]["revision"],"action":"blocked","blocked_reason":"One round cannot establish a persistent blocker"})).await;
    let denied_blocked = next(&mut calls).await;
    assert!(result(&denied_blocked, "early-blocked")
        .contains("blocked requires at least 3 consecutive goal rounds"));
    invoke(&denied_blocked, "goal-complete", "update_goal", json!({"goal_id":observed["goal"]["id"],"revision":observed["goal"]["revision"],"action":"complete"})).await;
    let closing = next(&mut calls).await;
    let completed = value(&closing, "goal-complete");
    assert_eq!(completed["goal"]["phase"], "complete");
    assert_eq!(completed["goal"]["revision"], 2);
    assert_eq!(completed["goal"]["roundsStarted"], 1);
    assert_eq!(completed["activation"], "disarmed");
    assert!(model_inputs(&closing)
        .last()
        .unwrap()
        .contains("<goal_complete>"));
    closing
        .answer("Created goal-result.txt and verified its exact contents. The goal is complete.")
        .await;
    let response = wait_history(&origin, session, |response| {
        history_events(response).iter().any(|event| {
            event["type"] == "turn/end"
                && event["data"]["turn"] == 2
                && event["data"]["reason"]["kind"] == "completed"
        })
    })
    .await;
    assert_idle(&origin, session).await;
    let events = history_events(&response);
    let round = events
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "goal")
        .unwrap();
    let wrapup = events
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["plugin"] == "tool-goal"
        })
        .unwrap();
    assert_eq!(wrapup["data"]["source"]["kind"], "plugin");
    assert_eq!(wrapup["data"]["source"]["form"], "notice");
    let tool_results: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "tool/result")
        .map(|event| event["data"].clone())
        .collect();
    for identifier in ["nonhuman-create", "nonhuman-edit", "early-blocked"] {
        let rejected = tool_results
            .iter()
            .find(|data| data["message"]["source"]["callId"] == identifier)
            .unwrap();
        assert_eq!(rejected["message"]["content"][0]["isError"], true);
        assert_eq!(
            rejected["error"]["code"],
            if identifier == "early-blocked" {
                "GOAL_TOOL_BLOCK_THRESHOLD"
            } else {
                "GOAL_TOOL_AUTHORITY_REQUIRED"
            }
        );
    }
    assert_eq!(goal(&response)["goal"]["phase"], "complete");
    assert_eq!(goal(&response)["roundsStarted"], 1);
    assert!(calls.try_recv().is_err());
    let mut identities = vec![
        (
            initial["goal"]["id"].as_str().unwrap().to_owned(),
            "<goal>".to_owned(),
        ),
        (
            round["data"]["id"].as_str().unwrap().to_owned(),
            "<round-message>".to_owned(),
        ),
        (
            wrapup["data"]["id"].as_str().unwrap().to_owned(),
            "<wrapup-message>".to_owned(),
        ),
    ];
    if let Some(rpc_id) = wrapup["data"]["source"]["rpcId"].as_str() {
        identities.push((rpc_id.to_owned(), "<wrapup-rpc>".to_owned()));
    }
    for (index, data) in tool_results.iter().enumerate() {
        identities.push((
            data["message"]["id"].as_str().unwrap().to_owned(),
            format!("<tool-result-{}>", index + 1),
        ));
    }
    let mut actual = json!({"calls":events.iter().filter(|event| event["type"] == "tool/call").map(|event| event["data"].clone()).collect::<Vec<_>>(),
        "results":tool_results,"round":round["data"],"wrapup":wrapup["data"],"goal":goal(&response)["goal"]});
    normalize(&mut actual, &identities);
    stop(child).await;
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-goal-rounds.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual assembled native Goal rounds transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn exhausting_one_automatic_goal_round_durably_blocks_without_another_request() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "goal-round-limit";
    let (child, origin) = start(profile.path(), work.path(), &endpoint, session).await;
    let (automatic, initial) = begin(&origin, session, 1, &mut calls).await;
    automatic
        .answer("One continuation completed; additional work remains.")
        .await;
    let blocked = wait_history(&origin, session, |response| {
        goal(response)["goal"]["phase"] == "blocked"
    })
    .await;
    assert_eq!(goal(&blocked)["goal"]["id"], initial["goal"]["id"]);
    assert_eq!(goal(&blocked)["goal"]["revision"], 2);
    assert_eq!(
        goal(&blocked)["goal"]["blockedReason"],
        json!({"code":"round-limit","message":"Goal reached its configured limit of 1 rounds."})
    );
    assert_eq!(goal(&blocked)["roundsStarted"], 1);
    assert_eq!(
        history_events(&blocked)
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "goal")
            .count(),
        1
    );
    assert_idle(&origin, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn cancelling_an_admitted_goal_round_pauses_it_and_never_restarts_automatically() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "goal-round-cancel";
    let (child, origin) = start(profile.path(), work.path(), &endpoint, session).await;
    let (held, initial) = begin(&origin, session, 4, &mut calls).await;
    let cancelled = rpc(
        &origin,
        "session.cancel",
        "cancel-goal-round",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    let paused = wait_history(&origin, session, |response| {
        goal(response)["goal"]["phase"] == "paused"
    })
    .await;
    drop(held);
    assert_eq!(goal(&paused)["goal"]["id"], initial["goal"]["id"]);
    assert_eq!(goal(&paused)["goal"]["revision"], 2);
    assert_eq!(goal(&paused)["roundsStarted"], 1);
    let events = history_events(&paused);
    assert!(events.iter().any(|event| event["type"] == "turn/end"
        && event["data"]["turn"] == 2
        && event["data"]["reason"] == json!({"kind":"aborted","reason":{"kind":"user"}})));
    assert_idle(&origin, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (restarted, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let restored = history(&origin, session).await;
    assert_eq!(history_events(&restored), events);
    assert_eq!(goal(&restored), goal(&paused));
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
}

#[tokio::test]
async fn provider_errors_and_token_limits_disarm_active_goals_until_explicit_resume() {
    for ending in ["error", "max-tokens"] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        private_document(
            &profile.path().join("settings.yaml"),
            &json!({
                "plugins":{"enabled":{"hydra-native:llm-retry":false}}
            })
            .to_string(),
        );
        let (endpoint, mut calls) = start_model().await;
        let session = "goal-request-ending";
        let (child, origin) = start(profile.path(), work.path(), &endpoint, session).await;
        let (automatic, initial) = begin(&origin, session, 4, &mut calls).await;
        if ending == "error" {
            automatic
                .event(json!({"error":{"type":"server_error","message":"fixture provider error"}}))
                .await;
        } else {
            automatic.event(json!({"choices":[{"delta":{"content":"Partial goal work before the token limit."},"finish_reason":"length"}]})).await;
            automatic.send("data: [DONE]\n\n").await;
        }
        drop(automatic);
        let stopped = wait_history(&origin, session, |response| {
            history_events(response).iter().any(|event| {
                event["type"] == "turn/end"
                    && event["data"]["turn"] == 2
                    && event["data"]["reason"]["kind"] == ending
            })
        })
        .await;
        assert_eq!(goal(&stopped)["goal"]["id"], initial["goal"]["id"]);
        assert_eq!(goal(&stopped)["goal"]["revision"], 1);
        assert_eq!(goal(&stopped)["goal"]["phase"], "active");
        assert_eq!(goal(&stopped)["roundsStarted"], 0);
        assert_eq!(
            history_events(&stopped)
                .iter()
                .filter(|event| event["type"] == "user/message"
                    && event["data"]["source"]["kind"] == "goal")
                .count(),
            1
        );
        assert_idle(&origin, session).await;
        assert!(calls.try_recv().is_err());
        let admitted = rpc(
            &origin,
            "session.prompt",
            "human-resume-request",
            prompt(
                session,
                "Explicitly resume this stopped goal, then pause it for review",
            ),
        )
        .await;
        assert_eq!(admitted["ok"], true, "{admitted}");
        let human = next(&mut calls).await;
        invoke(&human, "recovery-get", "get_goal", json!({})).await;
        let read = next(&mut calls).await;
        let observed = value(&read, "recovery-get");
        assert_eq!(observed["activation"], "disarmed");
        assert_eq!(observed["goal"]["phase"], "active");
        assert_eq!(observed["goal"]["revision"], 1);
        assert_eq!(observed["goal"]["roundsStarted"], 1);
        invoke(&read, "recovery-resume", "update_goal", json!({"goal_id":observed["goal"]["id"],"revision":observed["goal"]["revision"],"action":"resume"})).await;
        let resumed = next(&mut calls).await;
        let active = value(&resumed, "recovery-resume");
        assert_eq!(active["activation"], "armed");
        assert_eq!(active["goal"]["revision"], 2);
        assert_eq!(active["goal"]["roundsStarted"], 1);
        invoke(&resumed, "recovery-pause", "update_goal", json!({"goal_id":active["goal"]["id"],"revision":active["goal"]["revision"],"action":"pause"})).await;
        let paused = next(&mut calls).await;
        let final_goal = value(&paused, "recovery-pause");
        assert_eq!(final_goal["activation"], "disarmed");
        assert_eq!(final_goal["goal"]["phase"], "paused");
        assert_eq!(final_goal["goal"]["revision"], 3);
        paused
            .answer("The goal was explicitly resumed, then paused for review.")
            .await;
        let completed = wait_history(&origin, session, |response| {
            history_events(response).iter().any(|event| {
                event["type"] == "turn/end"
                    && event["data"]["turn"] == 3
                    && event["data"]["reason"]["kind"] == "completed"
            })
        })
        .await;
        assert_eq!(goal(&completed)["goal"]["phase"], "paused");
        assert_eq!(goal(&completed)["roundsStarted"], 1);
        assert_idle(&origin, session).await;
        assert!(calls.try_recv().is_err());
        stop(child).await;
    }
}

#[tokio::test]
async fn cancelling_a_goal_round_pauses_before_claiming_the_queued_human_resume() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "goal-cancel-human-handoff";
    let (child, origin) = start(profile.path(), work.path(), &endpoint, session).await;
    let (automatic, initial) = begin(&origin, session, 4, &mut calls).await;
    let authority = origin.strip_prefix("http://").unwrap();
    let human_text = "Explicitly resume the cancelled goal, then pause for review";
    let requests = [
        (
            "session.cancel",
            "handoff-cancel",
            json!({"sessionId":session}),
        ),
        (
            "session.prompt",
            "handoff-human",
            prompt(session, human_text),
        ),
    ];
    let mut pipeline = String::new();
    for (index, (method, rpc_id, payload)) in requests.into_iter().enumerate() {
        let body =
            json!({"type":"client-request","method":method,"rpcId":rpc_id,"payload":payload})
                .to_string();
        let connection = if index == 0 { "keep-alive" } else { "close" };
        pipeline.push_str(&format!("POST /api/{method} HTTP/1.1\r\nHost: {authority}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n{body}",body.len()));
    }
    let mut stream = TcpStream::connect(authority).await.unwrap();
    stream.write_all(pipeline.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let response = String::from_utf8(response).unwrap();
    assert_eq!(response.matches("HTTP/1.1 200 OK").count(), 2, "{response}");
    assert_eq!(response.matches("\"ok\":true").count(), 2, "{response}");
    let human = next(&mut calls).await;
    drop(automatic);
    assert_eq!(model_inputs(&human).last().copied(), Some(human_text));
    let response = history(&origin, session).await;
    let events = history_events(&response);
    let admitted = events
        .iter()
        .find(|event| {
            event["type"] == "agent/inbox/spliced"
                && event["data"]["inserted"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|message| message["source"]["rpcId"] == "handoff-human")
        })
        .unwrap();
    let aborted = events
        .iter()
        .find(|event| event["type"] == "turn/end" && event["data"]["turn"] == 2)
        .unwrap();
    assert_eq!(
        aborted["data"]["reason"],
        json!({"kind":"aborted","reason":{"kind":"user"}})
    );
    let paused = events
        .iter()
        .find(|event| {
            event["type"] == "goal/change"
                && event["data"]["operation"] == "pause"
                && event["data"]["goal"]["revision"] == 2
        })
        .unwrap();
    let claimed = events
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["rpcId"] == "handoff-human"
        })
        .unwrap();
    assert!(admitted["seq"].as_u64().unwrap() < aborted["seq"].as_u64().unwrap());
    assert!(aborted["seq"].as_u64().unwrap() < paused["seq"].as_u64().unwrap());
    assert!(paused["seq"].as_u64().unwrap() < claimed["seq"].as_u64().unwrap());
    assert_eq!(goal(&response)["goal"]["id"], initial["goal"]["id"]);
    assert_eq!(goal(&response)["goal"]["phase"], "paused");
    assert_eq!(goal(&response)["roundsStarted"], 1);
    invoke(&human, "handoff-get", "get_goal", json!({})).await;
    let observed = next(&mut calls).await;
    let paused = value(&observed, "handoff-get");
    assert_eq!(paused["activation"], "disarmed");
    assert_eq!(paused["goal"]["phase"], "paused");
    assert_eq!(paused["goal"]["revision"], 2);
    invoke(&observed, "handoff-resume", "update_goal", json!({"goal_id":paused["goal"]["id"],"revision":paused["goal"]["revision"],"action":"resume"})).await;
    let resumed = next(&mut calls).await;
    let active = value(&resumed, "handoff-resume");
    assert_eq!(active["activation"], "armed");
    assert_eq!(active["goal"]["phase"], "active");
    assert_eq!(active["goal"]["revision"], 3);
    invoke(&resumed, "handoff-pause", "update_goal", json!({"goal_id":active["goal"]["id"],"revision":active["goal"]["revision"],"action":"pause"})).await;
    let cleanup = next(&mut calls).await;
    assert_eq!(value(&cleanup, "handoff-pause")["goal"]["revision"], 4);
    cleanup
        .answer("The cancelled goal was paused before the queued request resumed it.")
        .await;
    let response = wait_history(&origin, session, |response| {
        history_events(response).iter().any(|event| {
            event["type"] == "turn/end"
                && event["data"]["turn"] == 3
                && event["data"]["reason"]["kind"] == "completed"
        })
    })
    .await;
    assert_eq!(goal(&response)["goal"]["phase"], "paused");
    assert_idle(&origin, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
