//! Exercise goal acknowledgements, CAS transitions and strict replay through the native Host.

use super::*;

async fn start(profile: &Path, work: &Path, endpoint: &str) -> (Child, String) {
    fs::write(work.join("index.html"), "<title>Native goals</title>").unwrap();
    start_host(profile, work, endpoint).await
}

async fn create_session(origin: &str, work: &Path, session: &str) {
    let workspace = rpc(
        origin,
        "workspace.create",
        "goal-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let workspace = &workspace["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string());
    let opened = rpc(
        origin,
        "session.create",
        "goal-session",
        json!({"sessionId":session,"workspaceId":workspace}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
}

async fn submit(origin: &str, session: &str, text: &str) {
    let response = rpc(origin, "session.prompt", text, prompt(session, text)).await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn history(origin: &str, session: &str) -> Value {
    let response = rpc(
        origin,
        "session.history",
        "goal-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    response
}

fn projection(response: &Value) -> Value {
    response["value"]["projections"]["values"]
        .get("goal")
        .expect("goal projection is present on the history tail")
        .clone()
}

async fn mutate(origin: &str, method: &str, session: &str, mut fields: Value) -> Value {
    fields["sessionId"] = json!(session);
    let response = rpc(origin, method, method, fields).await;
    assert_eq!(response["ok"], true, "{response}");
    if method == "goal.clear" {
        assert_eq!(response["value"], json!({"cleared":true}));
        Value::Null
    } else {
        let reference = response["value"]["ref"].clone();
        assert!(
            reference["id"].as_str().is_some_and(|id| !id.is_empty()),
            "{response}"
        );
        assert!(
            reference["revision"]
                .as_u64()
                .is_some_and(|revision| revision > 0),
            "{response}"
        );
        assert_eq!(response["value"], json!({"ref":reference}));
        reference
    }
}

async fn changed(
    mux: &mut WebSocketStream<TcpStream>,
    session: &str,
    operation: &str,
) -> (Value, Value) {
    let mut change = None;
    loop {
        let frame = next_frame(mux).await;
        if frame["sessionId"] != session {
            continue;
        }
        if frame["type"] == "session/event" && frame["event"]["type"] == "goal/change" {
            assert_eq!(frame["event"]["data"]["operation"], operation);
            assert!(change.replace(frame["event"].clone()).is_none());
        }
        if frame["type"] == "session/projection" && frame["key"] == "goal" {
            let change = change.expect("goal projection follows its durable mutation");
            assert_eq!(frame["seq"], change["seq"]);
            let data = &change["data"];
            let expected = if operation == "clear" {
                Value::Null
            } else {
                json!({"goal":data["goal"],"roundsStarted":data["roundsStarted"],
                    "createdAt":data["createdAt"],"updatedAt":data["updatedAt"]})
            };
            assert_eq!(frame["value"], expected);
            assert!(frame["value"].get("activation").is_none());
            return (change, expected);
        }
    }
}

async fn idle(host: &mut WebSocketStream<TcpStream>, session: &str) {
    loop {
        let frame = next_frame(host).await;
        if frame["type"] == "host/session-status"
            && frame["sessionId"] == session
            && frame["running"] == false
        {
            return;
        }
    }
}

async fn rejected(
    origin: &str,
    profile: &Path,
    session: &str,
    method: &str,
    mut fields: Value,
    code: &str,
) {
    let before = history(origin, session).await;
    let path = transcript_path(profile, session);
    let bytes = fs::read(&path).unwrap();
    fields["sessionId"] = json!(session);
    let response = rpc(origin, method, "rejected-goal-mutation", fields).await;
    assert_eq!(response["ok"], false, "{response}");
    if code == "bad-request" {
        assert_eq!(response["error"]["code"], code, "{response}");
    } else {
        assert_eq!(response["error"]["code"], "internal", "{response}");
        assert_eq!(response["error"]["details"]["goalCode"], code, "{response}");
    }
    assert_eq!(history(origin, session).await, before);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

fn normalize_ids(value: &mut Value, identities: &[Value]) {
    match value {
        Value::String(text) => {
            if let Some(index) = identities
                .iter()
                .position(|identity| identity.as_str() == Some(text.as_str()))
            {
                *text = format!("<goal-{}>", index + 1);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_ids(item, identities);
            }
        }
        Value::Object(fields) => {
            for item in fields.values_mut() {
                normalize_ids(item, identities);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn goal_rpc_lifecycle_uses_cas_acknowledgements_and_streams_durable_projections() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let mut host = socket(&origin, "events.host").await;
    let session = "goal-rpc-lifecycle";
    create_session(&origin, work.path(), session).await;
    submit(&origin, session, "Hold the model while goal state changes").await;
    let held = next(&mut calls).await;
    assert_eq!(projection(&history(&origin, session).await), Value::Null);
    let mut transcript = Vec::new();
    let first = mutate(
        &origin,
        "goal.create",
        session,
        json!({"objective":"  Verify a native goal  ","maxGoalRounds":7}),
    )
    .await;
    let (event, view) = changed(&mut mux, session, "create").await;
    assert_eq!(view["goal"]["objective"], "Verify a native goal");
    assert_eq!(view["goal"]["phase"], "active");
    assert_eq!(view["roundsStarted"], 0);
    assert_eq!(view["goal"]["maxGoalRounds"], 7);
    assert_eq!(projection(&history(&origin, session).await), view);
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":first},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.create",
        json!({"objective":"Duplicate"}),
        "GOAL_ALREADY_EXISTS",
    )
    .await;
    let second = mutate(
        &origin,
        "goal.edit",
        session,
        json!({"ref":first,"objective":"Edited objective","maxGoalRounds":9}),
    )
    .await;
    let (event, view) = changed(&mut mux, session, "edit").await;
    assert_eq!(second["revision"], 2);
    assert_eq!(view["goal"]["phase"], "active");
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":second},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.pause",
        json!({"ref":first}),
        "GOAL_STALE_REVISION",
    )
    .await;
    let third = mutate(&origin, "goal.pause", session, json!({"ref":second})).await;
    let (event, view) = changed(&mut mux, session, "pause").await;
    assert_eq!(view["goal"]["phase"], "paused");
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":third},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.pause",
        json!({"ref":third}),
        "GOAL_INVALID_TRANSITION",
    )
    .await;
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.edit",
        json!({"ref":third}),
        "bad-request",
    )
    .await;
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.edit",
        json!({"ref":third,"objective":" \t\n "}),
        "GOAL_INVALID_OBJECTIVE",
    )
    .await;
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.edit",
        json!({"ref":third,"maxGoalRounds":0}),
        "bad-request",
    )
    .await;
    let fourth = mutate(
        &origin,
        "goal.edit",
        session,
        json!({"ref":third,"objective":"Updated while paused"}),
    )
    .await;
    let (event, view) = changed(&mut mux, session, "edit").await;
    assert_eq!(view["goal"]["phase"], "paused");
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":fourth},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    let fifth = mutate(&origin, "goal.resume", session, json!({"ref":fourth})).await;
    let (event, view) = changed(&mut mux, session, "resume").await;
    assert_eq!(view["goal"]["phase"], "active");
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":fifth},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.resume",
        json!({"ref":fifth}),
        "GOAL_INVALID_TRANSITION",
    )
    .await;
    let sixth = mutate(&origin, "goal.complete", session, json!({"ref":fifth})).await;
    let (event, view) = changed(&mut mux, session, "complete").await;
    assert_eq!(view["goal"]["phase"], "complete");
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":sixth},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.resume",
        json!({"ref":sixth}),
        "GOAL_INVALID_TRANSITION",
    )
    .await;
    mutate(&origin, "goal.clear", session, json!({"ref":sixth})).await;
    let (event, cleared) = changed(&mut mux, session, "clear").await;
    assert_eq!(cleared, Value::Null);
    assert_eq!(
        event["data"]["cleared"],
        json!({"id":first["id"],"revision":7})
    );
    assert_eq!(projection(&history(&origin, session).await), Value::Null);
    transcript.push(
        json!({"operation":event["data"]["operation"],"ack":{"cleared":true},"goal":cleared}),
    );
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.clear",
        json!({"ref":event["data"]["cleared"]}),
        "GOAL_NOT_FOUND",
    )
    .await;
    let replacement = mutate(
        &origin,
        "goal.create",
        session,
        json!({"objective":"Replacement goal"}),
    )
    .await;
    let (event, view) = changed(&mut mux, session, "create").await;
    assert_ne!(replacement["id"], first["id"]);
    assert_eq!(view["goal"]["maxGoalRounds"], 256);
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":replacement},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    let paused = mutate(&origin, "goal.pause", session, json!({"ref":replacement})).await;
    let (event, view) = changed(&mut mux, session, "pause").await;
    transcript.push(json!({"operation":event["data"]["operation"],"ack":{"ref":paused},"goal":view["goal"],"roundsStarted":view["roundsStarted"]}));
    held.answer("Goal lifecycle mutations have been recorded.")
        .await;
    idle(&mut host, session).await;
    let stored = history(&origin, session).await;
    assert_eq!(projection(&stored), view);
    assert_eq!(
        history_events(&stored)
            .iter()
            .filter(|event| event["type"] == "goal/change")
            .count(),
        9
    );
    let mut reconnected = socket(&origin, "events.mux").await;
    assert_eq!(projection(&history(&origin, session).await), view);
    assert_eq!(next_frame(&mut reconnected).await["sessionId"], session);
    assert!(calls.try_recv().is_err());
    drop(reconnected);
    drop(mux);
    drop(host);
    stop(child).await;
    let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
    let restored = history(&origin, session).await;
    assert_eq!(history_events(&restored), history_events(&stored));
    assert_eq!(projection(&restored), view);
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
    let mut actual = json!(transcript);
    normalize_ids(
        &mut actual,
        &[first["id"].clone(), replacement["id"].clone()],
    );
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-goals.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual assembled native Goal transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn slash_goal_records_command_and_domain_events_and_restores_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let session = "native-slash-goal";
    create_session(&origin, work.path(), session).await;
    submit(&origin, session, "Hold a turn while the goal changes").await;
    let held = next(&mut calls).await;

    async fn command(origin: &str, session: &str, raw: &str) -> Value {
        let result = rpc(
            origin,
            "commands/execute",
            raw,
            json!({"args":{"agentId":session,"line":raw}}),
        )
        .await;
        assert_eq!(result["ok"], true, "{result}");
        result["value"]["result"].clone()
    }

    let mut reactions = Vec::new();
    for (line, kind, prefix) in [
        ("/goal", "success", "No goal is currently set."),
        (
            "/goal edit",
            "error",
            "Goal editing requires a replacement objective.",
        ),
        (
            "/goal Audit core parity",
            "success",
            "Goal created\nStatus: active",
        ),
        (
            "/goal Another objective",
            "error",
            "A goal is already active.",
        ),
        (
            "/goal EDIT Audit DeepSeek first",
            "success",
            "Goal updated\nStatus: active",
        ),
        ("/goal pause", "success", "Goal paused\nStatus: paused"),
        ("/goal resume", "success", "Goal resumed\nStatus: active"),
        ("/goal pause", "success", "Goal paused\nStatus: paused"),
    ] {
        let result = command(&origin, session, line).await;
        let text = result["text"].as_str().unwrap();
        assert_eq!(result["kind"], kind);
        assert!(text.starts_with(prefix), "{result}");
        reactions.push(json!([line, kind, text.lines().next().unwrap()]));
    }

    let view = projection(&history(&origin, session).await);
    assert_eq!(view["goal"]["objective"], "Audit DeepSeek first");
    assert_eq!(view["goal"]["revision"], 5);
    let mut host = socket(&origin, "events.host").await;
    held.answer("The held turn finished.").await;
    idle(&mut host, session).await;
    stop(child).await;

    let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
    let restored = command(&origin, session, "/goal").await;
    let text = restored["text"].as_str().unwrap();
    assert!(text.contains("Status: paused\nObjective: Audit DeepSeek first"));
    assert!(text.contains("Activation: disarmed"));
    let cleared = command(&origin, session, "/goal clear").await;
    assert_eq!(cleared["text"], "Goal cleared.");
    let stored = history(&origin, session).await;
    assert_eq!(projection(&stored), Value::Null);
    let events: Vec<_> = history_events(&stored)
        .into_iter()
        .filter(|event| {
            matches!(
                event["type"].as_str(),
                Some("command/run" | "goal/change" | "command/done")
            )
        })
        .collect();
    let mut cursor = 0;
    let mut mutations = Vec::new();
    while let Some(run) = events.get(cursor) {
        assert_eq!(run["type"], "command/run");
        assert_eq!(run["data"]["name"], "goal");
        cursor += 1;
        if events[cursor]["type"] == "goal/change" {
            mutations.push(events[cursor]["data"]["operation"].clone());
            cursor += 1;
        }
        assert_eq!(events[cursor]["type"], "command/done");
        assert_eq!(
            run["data"]["commandId"],
            events[cursor]["data"]["commandId"]
        );
        cursor += 1;
    }
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
    let actual = json!({"reactions":reactions,"mutations":mutations,"restored":text,"cleared":cleared["text"]});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-goal-command.json")).unwrap();
    assert_eq!(
        actual,
        expected,
        "{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn slash_goal_validates_images_and_queues_them_ahead_of_model_continuation() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let session = "native-slash-goal-images";
    create_session(&origin, work.path(), session).await;
    let listed = rpc(
        &origin,
        "commands/list",
        "goal-catalog",
        json!({"args":{"agentId":session}}),
    )
    .await;
    assert!(listed["value"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["name"] == "goal" && entry["input"]["images"] == true));
    let image = json!({"mediaType":"image/png","data":PNG});
    let command = |line, image: Value| {
        rpc(
            &origin,
            "commands/execute",
            line,
            json!({"args":{"agentId":session,"line":line,"images":[image]}}),
        )
    };
    let invalid = command(
        "/goal Compare screenshot",
        json!({"mediaType":"image/png","data":"!"}),
    )
    .await;
    assert_eq!(invalid["value"]["result"]["kind"], "error");
    let control = command("/goal pause", image.clone()).await;
    assert_eq!(control["value"]["result"]["kind"], "error");
    let missing = command("/goal edit Compare screenshot", image.clone()).await;
    assert!(missing["value"]["result"]["text"]
        .as_str()
        .unwrap()
        .starts_with("No goal is currently set; /goal edit requires one."));
    assert_eq!(projection(&history(&origin, session).await), Value::Null);
    assert!(!profile.path().join("attachments").exists());

    let created = command("/goal Compare screenshot", image.clone()).await;
    assert_eq!(created["value"]["result"]["kind"], "success", "{created}");
    let first = next(&mut calls).await;
    let duplicate = command("/goal Duplicate goal", image.clone()).await;
    assert!(duplicate["value"]["result"]["text"]
        .as_str()
        .unwrap()
        .starts_with("A goal is already active."));
    let objective = format!("Compare the new reference {}", "a".repeat(1024));
    let edited = rpc(
        &origin,
        "commands/execute",
        "long-goal-edit",
        json!({"args":{"agentId":session,"line":format!("/goal edit {objective}"),"images":[image]}}),
    ).await;
    assert_eq!(edited["value"]["result"]["kind"], "success", "{edited}");
    let paused = rpc(
        &origin,
        "commands/execute",
        "pause-followups",
        json!({"args":{"agentId":session,"line":"/goal pause"}}),
    )
    .await;
    assert_eq!(paused["value"]["result"]["kind"], "success");
    let expected = json!({"role":"user","content":[{"type":"image_url","image_url":{"url":format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")}},
        {"type":"text","text":"Reference attachments for the goal objective."}]});
    let has_image = |message: &&Value| {
        message["role"] == "user"
            && message["content"].as_array().is_some_and(|parts| {
                parts.iter().any(|part| part["type"] == "image_url")
            })
    };
    assert_eq!(
        first.payload["messages"].as_array().unwrap().iter().rev().find(has_image),
        Some(&expected)
    );
    first.answer("First reference received.").await;
    let second = next(&mut calls).await;
    let messages = second.payload["messages"].as_array().unwrap();
    assert_eq!(messages.iter().rev().find(has_image), Some(&expected));
    assert_eq!(
        messages
            .iter()
            .filter(|message| **message == expected)
            .count(),
        2
    );
    let mut host = socket(&origin, "events.host").await;
    second.answer("Second reference received.").await;
    idle(&mut host, session).await;

    let stored = history(&origin, session).await;
    let events = history_events(&stored);
    for response in [created, edited] {
        let id = &response["value"]["commandId"];
        let index = events
            .iter()
            .position(|event| event["type"] == "command/run" && event["data"]["commandId"] == *id)
            .unwrap();
        assert_eq!(events[index + 1]["type"], "goal/change");
        assert_eq!(events[index + 2]["type"], "agent/inbox/spliced");
        assert_eq!(events[index + 3]["type"], "command/done");
        let queued = &events[index + 2]["data"]["inserted"][0];
        assert_eq!(queued["source"]["kind"], "user");
        assert!(queued["content"][0]["attachment"]["attachmentId"].is_string());
    }
    assert_eq!(projection(&stored)["roundsStarted"], 0);
    assert_eq!(projection(&stored)["goal"]["objective"], objective);
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history_events(&history(&origin, session).await), events);
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
}

#[tokio::test]
async fn an_active_goal_restarts_disarmed_and_requires_an_explicit_successful_resume() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let session = "goal-restored-active";
    create_session(&origin, work.path(), session).await;
    submit(&origin, session, "Hold the original live agent").await;
    let original = next(&mut calls).await;
    let reference = mutate(
        &origin,
        "goal.create",
        session,
        json!({"objective":"Keep the durable objective","maxGoalRounds":4}),
    )
    .await;
    rejected(
        &origin,
        profile.path(),
        session,
        "goal.resume",
        json!({"ref":reference}),
        "GOAL_INVALID_TRANSITION",
    )
    .await;
    let before = projection(&history(&origin, session).await);
    stop(child).await;
    drop(original);
    let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
    create_session(&origin, work.path(), session).await;
    assert_eq!(projection(&history(&origin, session).await), before);
    assert!(calls.try_recv().is_err());
    let mut host = socket(&origin, "events.host").await;
    submit(
        &origin,
        session,
        "Inspect the restored goal before resuming",
    )
    .await;
    let held = next(&mut calls).await;
    let resumed = mutate(&origin, "goal.resume", session, json!({"ref":reference})).await;
    assert_eq!(resumed["revision"], 2);
    let current = projection(&history(&origin, session).await);
    assert_eq!(current["goal"]["phase"], "active");
    assert_eq!(current["roundsStarted"], 0);
    mutate(&origin, "goal.pause", session, json!({"ref":resumed})).await;
    held.answer("Restored authority was explicitly resumed and then paused.")
        .await;
    idle(&mut host, session).await;
    assert!(calls.try_recv().is_err());
    assert_eq!(
        projection(&history(&origin, session).await)["goal"]["phase"],
        "paused"
    );
    drop(host);
    stop(restarted).await;
}

#[tokio::test]
async fn malformed_complete_goal_changes_are_rejected_on_replay_without_rewriting_the_log() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let mut host = socket(&origin, "events.host").await;
    let session = "goal-corrupt-replay";
    create_session(&origin, work.path(), session).await;
    submit(&origin, session, "Establish durable goal state").await;
    let held = next(&mut calls).await;
    let reference = mutate(
        &origin,
        "goal.create",
        session,
        json!({"objective":"Preserve the original goal","maxGoalRounds":3}),
    )
    .await;
    mutate(&origin, "goal.pause", session, json!({"ref":reference})).await;
    held.answer("The paused goal is durable.").await;
    idle(&mut host, session).await;
    drop(host);
    stop(child).await;
    let path = transcript_path(profile.path(), session);
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let original: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for mutation in 0..5 {
        let mut rows = original.clone();
        let change = rows
            .iter_mut()
            .rev()
            .find(|event| event["type"] == "goal/change")
            .unwrap();
        match mutation {
            0 => change["data"]["goal"]["revision"] = json!(4),
            1 => change["data"]["roundsStarted"] = json!(1),
            2 => change["data"]["extra"] = json!(true),
            3 => {
                change["data"]["goal"]["blockedReason"] =
                    json!({"code":"not-blocked","message":"Invalid on a paused goal"})
            }
            4 => change["data"]["version"] = json!(2),
            _ => unreachable!(),
        }
        let bytes: Vec<_> = rows.into_iter().flat_map(checksummed_frame).collect();
        fs::write(&path, &bytes).unwrap();
        let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
        let refused = rpc(
            &origin,
            "session.history",
            "malformed-goal",
            json!({"sessionId":session}),
        )
        .await;
        assert_ne!(refused["ok"], true, "mutation {mutation}: {refused}");
        assert_eq!(
            fs::read(&path).unwrap(),
            bytes,
            "mutation {mutation} changed durable bytes"
        );
        assert!(calls.try_recv().is_err());
        stop(restarted).await;
    }
}
