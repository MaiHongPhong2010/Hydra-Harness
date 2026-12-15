//! Replay Host-owned Schedule tools, persistence and destination admission over HTTP.

use super::*;

const TOOLS: [&str; 4] = [
    "schedule_create",
    "schedule_list",
    "schedule_view",
    "schedule_edit",
];
const RULE: &str = "DTSTART:20990101T000000Z\nRRULE:FREQ=DAILY;COUNT=1";

async fn start(profile: &Path, web: &Path, endpoint: &str, session: &str) -> (Child, String) {
    fs::write(web.join("index.html"), "<title>Native Schedule</title>").unwrap();
    let (child, origin) = start_host(profile, web, endpoint).await;
    create_session(&origin, web, session, "standard").await;
    (child, origin)
}

async fn create_session(origin: &str, web: &Path, session: &str, preset: &str) {
    let workspace = call(origin, "workspace.create", json!({"path":web})).await;
    call(origin, "session.create", json!({"sessionId":session,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":preset})).await;
}

async fn call(origin: &str, method: &str, args: Value) -> Value {
    let result = rpc(origin, method, method, args).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn submit(origin: &str, session: &str, text: &str) {
    call(origin, "session.prompt", prompt(session, text)).await;
}

async fn idle(origin: &str, session: &str) {
    timeout(WAIT, async {
        loop {
            let list = call(origin, "session.list", json!({})).await;
            if list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["sessionId"] == session)
                .is_some_and(|row| row["running"] == false)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "schedule-session-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["hasMore"], false);
    history_events(&result)
}

fn offered(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

fn assert_schedule_tools(call: &ModelCall) {
    let names = offered(call);
    for name in TOOLS {
        assert!(names.contains(&name), "{name} absent: {names:?}");
    }
    assert!(!names.contains(&"schedule_delete"));
}

fn tool_text<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap()
}

fn tool_value(call: &ModelCall, id: &str) -> Value {
    serde_json::from_str(tool_text(call, id)).unwrap()
}

fn assert_committed(events: &[Value], call: &ModelCall, id: &str) {
    let results: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .collect();
    assert_eq!(results.len(), 1, "{events:?}");
    let block = &results[0]["data"]["message"]["content"][0];
    assert_eq!(block["isError"], false);
    assert_eq!(block["content"][0]["text"], tool_text(call, id));
}

fn summary(task: &Value) -> Value {
    let mut value = json!({"kind":task["kind"],"title":task["title"],"prompt":task["prompt"],"target":task["target"],"status":task["status"]});
    for key in ["rrule", "afterSeconds", "everySeconds"] {
        if let Some(field) = task.get(key) {
            value[key] = field.clone();
        }
    }
    value
}

fn snapshot(name: &str, actual: Value) {
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/snapshots")
                .join(name),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        actual,
        expected,
        "{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

async fn task(origin: &str, title: &str, prompt: &str, seconds: u64, target: Value) -> Value {
    call(
        origin,
        "schedule.create",
        json!({"title":title,"prompt":prompt,
        "timing":{"kind":"after","after_seconds":seconds},"target":target}),
    )
    .await
}

async fn view(origin: &str, id: &str) -> Value {
    call(origin, "schedule.view", json!({"id":id})).await
}

async fn delivery(origin: &str, id: &str) -> Value {
    let history = call(origin, "schedule.history", json!({"id":id,"limit":100})).await;
    assert_eq!(history["records"].as_array().unwrap().len(), 1, "{history}");
    history["records"][0].clone()
}

fn delivered_message<'a>(events: &'a [Value], receipt: &Value, prompt: &str) -> &'a Value {
    let rows: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["id"] == receipt["messageId"]
        })
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "receipt must name one durable inbox message: {receipt}, {events:?}"
    );
    assert!(
        rows[0]["data"]["content"].to_string().contains(prompt),
        "{}",
        rows[0]
    );
    rows[0]
}

#[tokio::test]
async fn four_root_schedule_tools_share_host_management_and_commit_model_results() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "schedule-tool-root";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session).await;
    let invalid = rpc(&origin, "schedule.create", "invalid-schedule", json!({
        "title":"Invalid delay","prompt":"Must not be stored","timing":{"kind":"after","after_seconds":0},
        "target":{"kind":"session","sessionId":session}})).await;
    assert_eq!(invalid["ok"], false, "{invalid}");
    assert_eq!(invalid["error"]["code"], "schedule/input-invalid");
    assert_eq!(invalid["error"]["details"]["code"], "invalid_rule");
    assert!(call(&origin, "schedule.catalog", json!({}))
        .await
        .as_array()
        .unwrap()
        .is_empty());
    let seed = task(
        &origin,
        "Management task",
        "SCHEDULE_MANAGEMENT_TASK",
        86400,
        json!({"kind":"session","sessionId":session}),
    )
    .await;
    let seed_id = seed["id"].as_str().unwrap();
    assert_eq!(
        call(&origin, "schedule.catalog", json!({}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        call(&origin, "schedule.deliveryLimits", json!({})).await["newSessionIntervalSeconds"],
        60
    );
    submit(
        &origin,
        session,
        "Create, list, inspect, pause and delete the requested scheduled task.",
    )
    .await;
    let first = next(&mut calls).await;
    assert_schedule_tools(&first);
    let schema = &first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "schedule_create")
        .unwrap()["function"]["parameters"];
    for field in ["title", "prompt", "rrule", "target"] {
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!(field)),
            "{schema}"
        );
    }
    assert_eq!(
        schema["properties"]["target"]["enum"],
        json!(["this_session", "new_once", "new"])
    );
    mcp::tool_call(
        &first,
        "schedule-create",
        "schedule_create",
        json!({
        "title":"Model task","prompt":"SCHEDULE_MODEL_TASK","rrule":RULE,"target":"this_session"}),
    )
    .await;
    let created_call = next(&mut calls).await;
    let created = tool_value(&created_call, "schedule-create");
    let id = created["id"].as_str().unwrap();
    assert!(!id.is_empty());
    assert_ne!(id, seed_id);
    assert_eq!(created["scheduledAt"], "2099-01-01T00:00:00.000Z");
    assert!(created["scheduledAtLocal"]
        .as_str()
        .is_some_and(|text| text.contains("2099")));
    for hidden in [
        "involvedSessionIds",
        "createdAt",
        "executionActive",
        "deliveryFloorEndsAt",
    ] {
        assert!(
            created.get(hidden).is_none(),
            "Host bookkeeping leaked into model task: {created}"
        );
    }
    assert_committed(
        &history(&origin, session).await,
        &created_call,
        "schedule-create",
    );
    mcp::tool_call(
        &created_call,
        "schedule-list",
        "schedule_list",
        json!({"active":true,"limit":5,"offset":0}),
    )
    .await;
    let listed_call = next(&mut calls).await;
    let listed = tool_value(&listed_call, "schedule-list");
    assert_eq!(listed["shown"], 2);
    assert_eq!(listed["total"], 2);
    assert_eq!(listed["limit"], 5);
    assert_eq!(listed["offset"], 0);
    let titles: Vec<_> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["title"].clone())
        .collect();
    assert_eq!(
        titles,
        json!(["Management task", "Model task"])
            .as_array()
            .unwrap()
            .clone()
    );
    assert_committed(
        &history(&origin, session).await,
        &listed_call,
        "schedule-list",
    );
    mcp::tool_call(
        &listed_call,
        "schedule-view",
        "schedule_view",
        json!({"id":id}),
    )
    .await;
    let viewed_call = next(&mut calls).await;
    assert_eq!(tool_value(&viewed_call, "schedule-view"), created);
    assert_committed(
        &history(&origin, session).await,
        &viewed_call,
        "schedule-view",
    );
    mcp::tool_call(&viewed_call, "schedule-pause", "schedule_edit", json!({
        "id":id,"action":"update","title":"Paused model task","active":false,"expectedUpdatedAt":created["updatedAt"]})).await;
    let edited_call = next(&mut calls).await;
    let edited = tool_value(&edited_call, "schedule-pause");
    assert_eq!(edited["status"], "paused");
    assert_eq!(edited["title"], "Paused model task");
    assert_eq!(edited["scheduledAt"], created["scheduledAt"]);
    assert_committed(
        &history(&origin, session).await,
        &edited_call,
        "schedule-pause",
    );
    let stale = call(&origin, "schedule.edit", json!({"id":id,"action":"update","patch":{"title":"Must not replace"},"expectedUpdatedAt":created["updatedAt"]})).await;
    assert_eq!(stale, json!({"id":id,"code":"schedule_conflict"}));
    assert_eq!(view(&origin, id).await["title"], "Paused model task");
    mcp::tool_call(
        &edited_call,
        "schedule-delete",
        "schedule_edit",
        json!({"id":id,"action":"delete","expectedUpdatedAt":edited["updatedAt"]}),
    )
    .await;
    let deleted_call = next(&mut calls).await;
    assert_eq!(
        tool_value(&deleted_call, "schedule-delete"),
        json!({"id":id,"deleted":true})
    );
    assert_committed(
        &history(&origin, session).await,
        &deleted_call,
        "schedule-delete",
    );
    assert_eq!(
        view(&origin, id).await,
        json!({"id":id,"code":"schedule_not_found"})
    );
    snapshot(
        "native-schedule-tools.json",
        json!({"tools":TOOLS,"created":summary(&created),
        "listed":{"titles":titles,"shown":listed["shown"],"total":listed["total"],"limit":listed["limit"],"offset":listed["offset"]},
        "edited":summary(&edited),"deleted":true,"staleRevision":"schedule_conflict","missing":"schedule_not_found"}),
    );
    deleted_call
        .answer("The requested schedule lifecycle is complete.")
        .await;
    idle(&origin, session).await;
    create_session(&origin, web.path(), "schedule-code-root", "code").await;
    submit(
        &origin,
        "schedule-code-root",
        "Inspect the tools available to Code Mode.",
    )
    .await;
    let code = next(&mut calls).await;
    assert_eq!(offered(&code), ["ask_user_question", "run_code"]);
    let program = format!("const names = Object.keys(tools).filter(name => name.startsWith('schedule_')).sort(); return {{ names, task: await tools.schedule_view({{ id: {} }}) }};", json!(seed_id));
    mcp::tool_call(
        &code,
        "schedule-code-sdk",
        "run_code",
        json!({"code":program,"description":"Inspect Schedule through the Code Mode SDK"}),
    )
    .await;
    let executed = next(&mut calls).await;
    let result = tool_value(&executed, "schedule-code-sdk");
    let mut registered = TOOLS;
    registered.sort_unstable();
    assert_eq!(result["names"], json!(registered));
    assert_eq!(result["task"]["id"], seed_id);
    assert_eq!(summary(&result["task"]), summary(&seed));
    let code_events = history(&origin, "schedule-code-root").await;
    assert_committed(&code_events, &executed, "schedule-code-sdk");
    assert!(code_events
        .iter()
        .any(|event| event["type"] == "tool/code-dispatch"
            && event["data"]["name"] == "schedule_view"
            && event["data"]["arguments"]["id"] == seed_id));
    executed
        .answer("All four Schedule SDK functions are registered and the task was read.")
        .await;
    idle(&origin, "schedule-code-root").await;
    call(
        &origin,
        "schedule.edit",
        json!({"id":seed_id,"action":"delete"}),
    )
    .await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn an_existing_blank_target_survives_restart_and_blocks_archive_until_its_timer_ends() {
    let profile = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let web = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "schedule-existing-blank-root";
    let marker = "SCHEDULE_EXISTING_BLANK_AFTER_RESTART";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session).await;
    let sessions = call(&origin, "session.list", json!({})).await;
    let blank = sessions["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["sessionId"] == session)
        .unwrap();
    assert_eq!(blank["blank"], true);
    assert_eq!(blank["running"], false);
    assert!(calls.try_recv().is_err());

    let created = task(
        &origin,
        "Blank target restart reminder",
        marker,
        3,
        json!({"kind":"session","sessionId":session}),
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let storage = profile.path().join("storages").join("schedule.json");
    let committed = fs::read(&storage).unwrap();
    let durable: Value = serde_json::from_slice(&committed).unwrap();
    assert_eq!(durable["tables"]["tasks"][id]["record"]["id"], id);
    assert_eq!(durable["tables"]["tasks"][id]["target"], created["target"]);
    assert_eq!(durable["tables"]["tasks"][id]["status"], "active");
    let text = zstd::decode_all(fs::File::open(transcript_path(profile.path(), session)).unwrap())
        .unwrap();
    let events: Vec<Value> = text
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    assert_eq!(events[0]["id"], session);
    assert!(!events.iter().any(|event| event["type"] == "user/message"));
    let refused = rpc(
        &origin,
        "workspace.archiveSession",
        "schedule-active-archive",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["error"]["code"], "schedule/target-active");
    assert_eq!(refused["error"]["details"]["sessionId"], session);
    assert_eq!(fs::read(&storage).unwrap(), committed);
    assert!(calls.try_recv().is_err());
    stop(child).await;

    let (restarted, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let delivered = next(&mut calls).await;
    assert!(delivered.payload["messages"].to_string().contains(marker));
    let current = view(&origin, id).await;
    assert_eq!(current["id"], created["id"]);
    assert_eq!(current["status"], "ended");
    assert_eq!(
        current["target"],
        json!({"kind":"session","sessionId":session})
    );
    let receipt = delivery(&origin, id).await;
    assert_eq!(receipt["scheduledAt"], created["scheduledAt"]);
    assert_eq!(receipt["targetSessionId"], session);
    assert_eq!(receipt["prompt"], marker);
    delivered
        .answer("The existing blank conversation received its persisted reminder.")
        .await;
    idle(&origin, session).await;
    let events = history(&origin, session).await;
    delivered_message(&events, &receipt, marker);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "schedule")
            .count(),
        1
    );
    let archived = call(
        &origin,
        "workspace.archiveSession",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(archived["archivedSessionIds"], json!([session]));
    stop(restarted).await;

    let (again, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(view(&origin, id).await["status"], "ended");
    assert_eq!(delivery(&origin, id).await, receipt);
    let workspaces = call(&origin, "workspace.list", json!({})).await;
    assert_eq!(workspaces["archivedSessionIds"], json!([session]));
    assert!(timeout(Duration::from_millis(150), calls.recv())
        .await
        .is_err());
    stop(again).await;
}

#[tokio::test]
async fn a_durable_timer_reopens_its_reserved_target_after_host_restart_once() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(
        profile.path(),
        web.path(),
        &endpoint,
        "schedule-timer-owner",
    )
    .await;
    let created = task(
        &origin,
        "Restart reminder",
        "SCHEDULE_AFTER_RESTART",
        5,
        json!({"kind":"new_once","create":{"cwd":web.path(),"agentPreset":"standard"}}),
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let target = created["target"]["sessionId"].as_str().unwrap();
    let sessions = call(&origin, "session.list", json!({})).await;
    assert!(
        !sessions["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["sessionId"] == target),
        "new_once must reserve without creating its target"
    );
    let queued = view(&origin, id).await;
    assert_eq!(queued["id"], created["id"]);
    assert_eq!(queued["target"], created["target"]);
    assert_eq!(queued["status"], "active");
    assert!(queued.get("lastDelivery").is_none());
    let saved: Value = serde_json::from_slice(
        &fs::read(profile.path().join("storages").join("schedule.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["tables"]["tasks"][id]["target"], created["target"]);
    assert!(calls.try_recv().is_err());
    stop(child).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (restarted, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let delivered = next(&mut calls).await;
    assert!(delivered.payload["messages"]
        .to_string()
        .contains("SCHEDULE_AFTER_RESTART"));
    let current = view(&origin, id).await;
    assert_eq!(current["id"], created["id"]);
    assert_eq!(current["status"], "ended");
    assert_eq!(
        current["target"],
        json!({"kind":"session","sessionId":target})
    );
    assert_eq!(current["lastDelivery"]["targetSessionId"], target);
    let receipt = delivery(&origin, id).await;
    assert_eq!(receipt["scheduledAt"], created["scheduledAt"]);
    assert_eq!(receipt["targetSessionId"], target);
    assert_eq!(receipt["prompt"], "SCHEDULE_AFTER_RESTART");
    delivered
        .answer("The reminder survived restart and reached its reserved conversation.")
        .await;
    idle(&origin, target).await;
    let events = history(&origin, target).await;
    let message = delivered_message(&events, &receipt, "SCHEDULE_AFTER_RESTART");
    snapshot(
        "native-schedule-restart.json",
        json!({"targetKind":current["target"]["kind"],
        "status":current["status"],"prompt":receipt["prompt"],"reservedTargetReused":receipt["targetSessionId"]==created["target"]["sessionId"],
        "messageSource":message["data"]["source"],"deliveries":1}),
    );
    stop(restarted).await;
    let (again, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(view(&origin, id).await["status"], "ended");
    assert_eq!(delivery(&origin, id).await, receipt);
    assert_eq!(history(&origin, target).await, events);
    assert!(timeout(Duration::from_millis(150), calls.recv())
        .await
        .is_err());
    assert_eq!(
        call(&origin, "schedule.deleteInactive", json!({})).await,
        json!({"deleted":1})
    );
    assert_eq!(
        view(&origin, id).await,
        json!({"id":id,"code":"schedule_not_found"})
    );
    stop(again).await;
}

#[tokio::test]
async fn existing_destination_queues_behind_a_busy_root_and_rejects_overlapping_execution() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "schedule-busy-root";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session).await;
    submit(
        &origin,
        session,
        "Hold the original user turn before processing reminders.",
    )
    .await;
    let original = next(&mut calls).await;
    let created = task(
        &origin,
        "Busy root reminder",
        "SCHEDULE_BUSY_FIRST",
        86400,
        json!({"kind":"session","sessionId":session}),
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let accepted = call(&origin, "schedule.run", json!({"id":id})).await;
    assert_eq!(accepted["executionActive"], true);
    assert_eq!(accepted["scheduledAt"], created["scheduledAt"]);
    assert_eq!(accepted["status"], "active");
    assert_eq!(accepted["lastDelivery"]["targetSessionId"], session);
    let pending = call(&origin, "schedule.run", json!({"id":id})).await;
    assert_eq!(
        pending,
        json!({"id":id,"code":"schedule_execution_pending"})
    );
    assert!(
        calls.try_recv().is_err(),
        "a scheduled delivery started beside the busy root"
    );
    original
        .answer("The original user request is finished.")
        .await;
    let first = next(&mut calls).await;
    assert!(first.payload["messages"]
        .to_string()
        .contains("SCHEDULE_BUSY_FIRST"));
    let second_task = task(
        &origin,
        "Second root reminder",
        "SCHEDULE_BUSY_SECOND",
        86400,
        json!({"kind":"session","sessionId":session}),
    )
    .await;
    let second_id = second_task["id"].as_str().unwrap();
    let second_accepted = call(&origin, "schedule.run", json!({"id":second_id})).await;
    assert_eq!(second_accepted["lastDelivery"]["targetSessionId"], session);
    assert!(
        calls.try_recv().is_err(),
        "the shared root ran two model requests simultaneously"
    );
    first
        .answer("The first scheduled reminder has finished.")
        .await;
    let second = next(&mut calls).await;
    assert!(second.payload["messages"]
        .to_string()
        .contains("SCHEDULE_BUSY_SECOND"));
    second
        .answer("The second scheduled reminder has finished.")
        .await;
    idle(&origin, session).await;
    let first_receipt = delivery(&origin, id).await;
    let second_receipt = delivery(&origin, second_id).await;
    assert_ne!(first_receipt["messageId"], second_receipt["messageId"]);
    let events = history(&origin, session).await;
    delivered_message(&events, &first_receipt, "SCHEDULE_BUSY_FIRST");
    delivered_message(&events, &second_receipt, "SCHEDULE_BUSY_SECOND");
    assert!(view(&origin, id).await.get("executionActive").is_none());
    assert!(view(&origin, second_id)
        .await
        .get("executionActive")
        .is_none());
    snapshot(
        "native-schedule-busy.json",
        json!({"target":"same-root","firstStatus":accepted["status"],
        "secondStatus":second_accepted["status"],"overlapCode":pending["code"],"scheduledAtUnchanged":accepted["scheduledAt"]==created["scheduledAt"],
        "distinctDurableMessages":first_receipt["messageId"]!=second_receipt["messageId"],"deliveries":2}),
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn fresh_destinations_create_distinct_root_sessions_and_run_concurrently() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(
        profile.path(),
        web.path(),
        &endpoint,
        "schedule-fresh-owner",
    )
    .await;
    let mut tasks: Vec<(Value, &str)> = Vec::new();
    let mut targets = Vec::new();
    let mut held = Vec::new();
    for (title, prompt) in [
        ("Fresh task one", "SCHEDULE_FRESH_ONE"),
        ("Fresh task two", "SCHEDULE_FRESH_TWO"),
    ] {
        let created = task(
            &origin,
            title,
            prompt,
            86400,
            json!({"kind":"new","create":{"cwd":web.path(),"agentPreset":"standard"}}),
        )
        .await;
        let accepted = call(&origin, "schedule.run", json!({"id":created["id"]})).await;
        assert_eq!(accepted["status"], "active");
        assert_eq!(accepted["scheduledAt"], created["scheduledAt"]);
        assert!(accepted.get("executionActive").is_none());
        let target = accepted["lastDelivery"]["targetSessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(target, "schedule-fresh-owner");
        let request = next(&mut calls).await;
        assert!(request.payload["messages"].to_string().contains(prompt));
        for (_, previous) in &tasks {
            assert!(
                !request.payload["messages"].to_string().contains(*previous),
                "a fresh destination inherited an earlier task's instruction"
            );
        }
        assert_schedule_tools(&request);
        targets.push(target);
        held.push(request);
        tasks.push((created, prompt));
    }
    assert_ne!(targets[0], targets[1]);
    let sessions = call(&origin, "session.list", json!({})).await;
    for target in &targets {
        let row = sessions["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["sessionId"] == *target)
            .unwrap();
        assert_eq!(row["running"], true);
        assert!(
            row.get("parentId").is_none(),
            "fresh scheduled tasks must not become delegated children: {row}"
        );
    }
    assert!(calls.try_recv().is_err());
    while let Some(request) = held.pop() {
        request
            .answer("This independent scheduled root is complete.")
            .await;
    }
    for (index, (created, prompt)) in tasks.iter().enumerate() {
        idle(&origin, &targets[index]).await;
        let receipt = delivery(&origin, created["id"].as_str().unwrap()).await;
        assert_eq!(receipt["targetSessionId"], targets[index]);
        delivered_message(&history(&origin, &targets[index]).await, &receipt, prompt);
    }
    snapshot(
        "native-schedule-fresh.json",
        json!({"targetKind":"new","distinctRootSessions":targets[0]!=targets[1],
        "simultaneousModelRequests":2,"separateHistories":true,"deliveries":2}),
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
