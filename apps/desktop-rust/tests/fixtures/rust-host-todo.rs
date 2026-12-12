//! Exercise the Todo concurrency policy through actual model calls and persisted session replay.

use super::*;

fn seed(profile: &Path, parallel: Option<bool>) {
    let settings = parallel.map_or_else(
        || json!({}),
        |enabled| json!({"tool-todo":{"allowParallelInProgress":enabled}}),
    );
    private_document(&profile.join("settings.yaml"), &settings.to_string());
}

async fn open(
    profile: &Path,
    web: &Path,
    endpoint: &str,
    id: &str,
) -> (Child, String, WebSocketStream<TcpStream>) {
    fs::write(web.join("index.html"), "<title>Todo configuration</title>").unwrap();
    let (child, origin) = start_host(profile, web, endpoint).await;
    let created = rpc(
        &origin,
        "session.create",
        "todo-session",
        json!({"sessionId":id}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let events = socket(&origin, "events.host").await;
    (child, origin, events)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn idle(events: &mut WebSocketStream<TcpStream>, id: &str) {
    timeout(WAIT, async {
        let mut started = false;
        loop {
            let event = next_frame(events).await;
            if event["type"] == "host/session-status" && event["sessionId"] == id {
                started |= event["running"] == true;
                if started && event["running"] == false {
                    return;
                }
            }
        }
    })
    .await
    .unwrap();
}

async fn history(origin: &str, id: &str) -> Value {
    let result = rpc(
        origin,
        "session.history",
        "todo-history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["hasMore"], false);
    result
}

fn description(call: &ModelCall) -> &str {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "todo_write")
        .unwrap()["function"]["description"]
        .as_str()
        .unwrap()
}

fn logged_schema(rows: &[Value], expected: &Value) {
    let mut headers = 0;
    for row in rows.iter().filter(|row| row["type"] == "request/header") {
        let schema = row["data"]["header"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "todo_write")
            .unwrap();
        assert_eq!(schema, expected);
        headers += 1;
    }
    assert!(headers > 0);
}

fn offered_schema(call: &ModelCall) -> Value {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "todo_write")
        .unwrap()["function"]
        .clone()
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

fn parallel() -> Value {
    json!([
        {"content":"First concurrent task","status":"in_progress"},
        {"content":"Second concurrent task","status":"in_progress"},
        {"content":"Verified prerequisite","status":"completed"}
    ])
}

#[tokio::test]
async fn todo_default_and_explicit_false_reject_parallel_replacements_without_changing_the_list() {
    for enabled in [None, Some(false)] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        seed(profile.path(), enabled);
        let (endpoint, mut calls) = start_model().await;
        let id = "single-active-todo";
        let (child, origin, mut events) = open(profile.path(), web.path(), &endpoint, id).await;
        assert_eq!(
            rpc(
                &origin,
                "session.prompt",
                "todo-prompt",
                prompt(
                    id,
                    "Keep the existing checklist if a replacement violates policy."
                )
            )
            .await["ok"],
            true
        );
        let first = next(&mut calls).await;
        let schema = offered_schema(&first);
        assert!(description(&first).contains("keep exactly one todo `in_progress`"));
        assert!(!description(&first).contains("several only for concurrent work"));
        let baseline = json!([{"content":"Preserve this task","status":"in_progress"}]);
        mcp::tool_call(&first, "baseline", "todo_write", json!({"todos":baseline})).await;
        let second = next(&mut calls).await;
        assert_eq!(
            result(&second, "baseline"),
            "Updated todo list: 0 pending, 1 in progress, 0 completed."
        );
        mcp::tool_call(
            &second,
            "parallel-refused",
            "todo_write",
            json!({"todos":parallel()}),
        )
        .await;
        let third = next(&mut calls).await;
        assert_eq!(
            result(&third, "parallel-refused"),
            "At most one task can be in_progress"
        );
        third
            .answer("The existing checklist remains unchanged.")
            .await;
        idle(&mut events, id).await;
        let saved = history(&origin, id).await;
        assert_eq!(saved["value"]["projections"]["values"]["todos"], baseline);
        let rows = history_events(&saved);
        logged_schema(&rows, &schema);
        let writes: Vec<_> = rows
            .iter()
            .filter(|row| row["type"] == "todo/write")
            .collect();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0]["data"]["todos"], baseline);
        let refused = rows
            .iter()
            .find(|row| {
                row["type"] == "tool/result"
                    && row["data"]["message"]["content"][0]["toolCallId"] == "parallel-refused"
            })
            .unwrap();
        assert_eq!(refused["data"]["message"]["content"][0]["isError"], true);
        assert!(calls.try_recv().is_err());
        stop(child).await;
        let (child, reopened) = start_host(profile.path(), web.path(), &endpoint).await;
        let replayed = history(&reopened, id).await;
        assert_eq!(history_events(&replayed), rows);
        assert_eq!(
            replayed["value"]["projections"]["values"]["todos"],
            baseline
        );
        stop(child).await;
    }
}

#[tokio::test]
async fn todo_parallel_policy_logs_two_active_tasks_and_replays_them_after_policy_is_tightened() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    seed(profile.path(), Some(true));
    let (endpoint, mut calls) = start_model().await;
    let id = "parallel-active-todo";
    let (child, origin, mut events) = open(profile.path(), web.path(), &endpoint, id).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "parallel-prompt",
            prompt(id, "Record both concurrent tasks as active.")
        )
        .await["ok"],
        true
    );
    let first = next(&mut calls).await;
    let schema = offered_schema(&first);
    assert!(description(&first).contains("several only for concurrent work"));
    assert!(!description(&first).contains("exactly one todo"));
    let todos = parallel();
    mcp::tool_call(
        &first,
        "parallel-accepted",
        "todo_write",
        json!({"todos":todos}),
    )
    .await;
    let second = next(&mut calls).await;
    assert_eq!(
        result(&second, "parallel-accepted"),
        "Updated todo list: 0 pending, 2 in progress, 1 completed."
    );
    second
        .answer("Both concurrent tasks are recorded as active.")
        .await;
    idle(&mut events, id).await;
    let saved = history(&origin, id).await;
    assert_eq!(saved["value"]["projections"]["values"]["todos"], todos);
    let rows = history_events(&saved);
    logged_schema(&rows, &schema);
    let writes: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "todo/write")
        .collect();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0]["data"]["todos"], todos);
    let result = rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result"
                && row["data"]["message"]["content"][0]["toolCallId"] == "parallel-accepted"
        })
        .unwrap();
    assert_eq!(result["data"]["message"]["content"][0]["isError"], false);
    assert!(calls.try_recv().is_err());
    stop(child).await;

    let file = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    settings["tool-todo"]["allowParallelInProgress"] = json!(false);
    private_document(&file, &settings.to_string());
    let (child, reopened) = start_host(profile.path(), web.path(), &endpoint).await;
    let replayed = history(&reopened, id).await;
    assert_eq!(history_events(&replayed), rows);
    assert_eq!(replayed["value"]["projections"]["values"]["todos"], todos);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
