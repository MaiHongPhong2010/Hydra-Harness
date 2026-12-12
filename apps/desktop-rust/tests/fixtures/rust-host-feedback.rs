//! Verify local feedback through the packaged client's Remote names and durable session log.

use super::*;

async fn remote(origin: &str, method: &str, request: Value) -> Value {
    let result = rpc(
        origin,
        method,
        &uuid::Uuid::new_v4().to_string(),
        json!({"args":{"request":request}}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"].clone()
}

async fn events(origin: &str, id: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "feedback-history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    history_events(&result)
}

async fn completed(origin: &str, id: &str, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let history = events(origin, id).await;
            if history
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count()
                == turns
            {
                return history;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn feedback_commands_and_message_revisions_survive_restart_without_model_input() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Native feedback</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let created = rpc(
        &origin,
        "session.create",
        "feedback-create",
        json!({"cwd":work.path()}),
    )
    .await;
    let id = created["value"]["sessionId"].as_str().unwrap();
    let empty = remote(&origin, "messageFeedback/list", json!({"sessionId":id})).await;
    assert_eq!(empty, json!({"ok":true,"value":{"items":[]}}));
    let prompt_result = rpc(
        &origin,
        "session.prompt",
        "feedback-human",
        prompt(id, "Give the fixture answer."),
    )
    .await;
    assert_eq!(prompt_result["ok"], true);
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    first.answer("A response to rate.").await;
    let history = completed(&origin, id, 1).await;
    let message = history
        .iter()
        .find(|event| event["type"] == "assistant/message")
        .unwrap()["data"]["message"]["id"]
        .clone();
    let before = history.len();

    let bad_target = remote(
        &origin,
        "messageFeedback/put",
        json!({"sessionId":id,"messageId":"unknown","rating":"positive","ifVersion":null}),
    )
    .await;
    assert_eq!(bad_target["error"]["code"], "target-not-found");
    let blank = remote(&origin, "messageFeedback/put", json!({"sessionId":id,"messageId":message,"rating":"negative","note":"  ","ifVersion":null})).await;
    assert_eq!(blank, json!({"ok":false,"error":{"code":"note-blank"}}));
    let too_large = remote(&origin, "messageFeedback/put", json!({"sessionId":id,"messageId":message,"rating":"negative","note":"é".repeat(4097),"ifVersion":null})).await;
    assert_eq!(
        too_large,
        json!({"ok":false,"error":{"code":"note-too-large","maxBytes":8192,"actualBytes":8194}})
    );
    assert_eq!(events(&origin, id).await.len(), before);

    let made = remote(&origin, "messageFeedback/put", json!({"sessionId":id,"messageId":message,"rating":"positive","note":"  Exact note  ","category":"task-result","ifVersion":null})).await;
    assert_eq!(made["ok"], true, "{made}");
    let item = made["value"].clone();
    assert_eq!(item["note"], "  Exact note  ");
    assert_eq!(item["category"], "task-result");
    let retry = remote(&origin, "messageFeedback/put", json!({"sessionId":id,"messageId":message,"rating":"positive","note":"  Exact note  ","category":"task-result","ifVersion":item["version"]})).await;
    assert_eq!(retry, made);
    let conflict = remote(
        &origin,
        "messageFeedback/put",
        json!({"sessionId":id,"messageId":message,"rating":"negative","ifVersion":null}),
    )
    .await;
    assert_eq!(
        conflict,
        json!({"ok":false,"error":{"code":"version-conflict","current":item}})
    );
    assert_eq!(events(&origin, id).await.len(), before + 1);

    let command = rpc(
        &origin,
        "commands/execute",
        "feedback-command",
        json!({"args":{"agentId":id,"line":"/feedback  Useful reply  ","images":[]}}),
    )
    .await;
    assert_eq!(command["value"]["result"]["kind"], "success");
    assert!(command["value"]["result"]["text"]
        .as_str()
        .unwrap()
        .starts_with(&format!(
            "Feedback recorded for session {id}\nAnonymous user: "
        )));
    let recorded = remote(
        &origin,
        "sessionFeedback/record",
        json!({"sessionId":id,"category":"product-interaction"}),
    )
    .await;
    assert_eq!(recorded, json!({"ok":true,"value":{"recorded":true}}));
    let history = events(&origin, id).await;
    let run = history
        .iter()
        .find(|event| event["type"] == "command/run" && event["data"]["name"] == "feedback")
        .unwrap();
    assert!(run["data"].get("args").is_none());
    assert!(history
        .iter()
        .any(|event| event["type"] == "feedback/record"
            && event["data"] == json!({"text":"Useful reply"})));
    assert_eq!(
        history
            .iter()
            .filter(|event| event["type"] == "turn/start")
            .count(),
        1
    );
    assert!(calls.try_recv().is_err());
    let next_prompt = rpc(
        &origin,
        "session.prompt",
        "after-feedback",
        prompt(id, "Continue the conversation."),
    )
    .await;
    assert_eq!(next_prompt["ok"], true);
    let continued = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let wire = continued.payload["messages"].to_string();
    for private in ["Exact note", "Useful reply", "product-interaction"] {
        assert!(
            !wire.contains(private),
            "feedback entered model context: {wire}"
        );
    }
    continued.answer("The conversation continued.").await;
    completed(&origin, id, 2).await;
    stop(child).await;

    let (restarted, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let listed = remote(&origin, "messageFeedback/list", json!({"sessionId":id})).await;
    assert_eq!(listed, json!({"ok":true,"value":{"items":[item]}}));
    let changed = remote(
        &origin,
        "messageFeedback/put",
        json!({"sessionId":id,"messageId":message,"rating":"negative","ifVersion":item["version"]}),
    )
    .await;
    assert_eq!(changed["ok"], true);
    assert_ne!(changed["value"]["version"], item["version"]);
    assert_eq!(changed["value"]["createdAt"], item["createdAt"]);
    let stale = remote(
        &origin,
        "messageFeedback/delete",
        json!({"sessionId":id,"messageId":message,"ifVersion":item["version"]}),
    )
    .await;
    assert_eq!(stale["error"]["code"], "version-conflict");
    let deleted = remote(
        &origin,
        "messageFeedback/delete",
        json!({"sessionId":id,"messageId":message,"ifVersion":changed["value"]["version"]}),
    )
    .await;
    assert_eq!(deleted, json!({"ok":true,"value":{"absent":true}}));
    assert_eq!(
        remote(
            &origin,
            "messageFeedback/delete",
            json!({"sessionId":id,"messageId":message,"ifVersion":changed["value"]["version"]})
        )
        .await,
        deleted
    );
    let empty = remote(&origin, "messageFeedback/list", json!({"sessionId":id})).await;
    assert_eq!(empty, json!({"ok":true,"value":{"items":[]}}));
    let final_history = events(&origin, id).await;
    assert_eq!(
        final_history
            .iter()
            .filter(|event| event["type"] == "turn/start")
            .count(),
        2
    );
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
    let types: Vec<_> = final_history
        .iter()
        .filter_map(|event| {
            event["type"]
                .as_str()
                .filter(|kind| kind.starts_with("feedback/"))
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(
        types,
        serde_json::from_str::<Vec<String>>(include_str!("../snapshots/native-feedback.json"))
            .unwrap()
    );
}

#[tokio::test]
async fn feedback_unknown_session_and_invalid_wire_requests_leave_storage_unchanged() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Rejected feedback</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let missing = rpc(
        &origin,
        "messageFeedback/list",
        "missing",
        json!({"args":{"request":{"sessionId":"missing"}}}),
    )
    .await;
    assert_eq!(missing["ok"], false);
    let rejected = rpc(&origin, "messageFeedback/put", "invalid-rating", json!({"args":{"request":{"sessionId":"missing","messageId":"message","rating":"maybe","ifVersion":null}}})).await;
    assert_eq!(rejected["ok"], false);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
