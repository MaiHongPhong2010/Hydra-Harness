//! Exercise durable review records and hash-guarded undo through the Web RPCs.

use super::*;

async fn emit_calls(model: &ModelCall, calls: &[(&str, &str, Value)]) {
    let calls: Vec<_> = calls.iter().enumerate().map(|(index, (id, name, arguments))| {
        json!({"index":index,"id":id,"function":{"name":name,"arguments":arguments.to_string()}})
    }).collect();
    model
        .event(json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]}))
        .await;
    model.send("data: [DONE]\n\n").await;
}

async fn next_model(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn list(origin: &str, id: &Value) -> Vec<Value> {
    let registered = rpc(
        origin,
        "review.list",
        "review-list",
        json!({"sessionId":id,"includeChildren":true}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    registered["value"]["changes"].as_array().unwrap().clone()
}

async fn act(origin: &str, action: &str, owner: &Value, change: &Value) -> Value {
    rpc(
        origin,
        action,
        "review-action",
        json!({"sessionId":owner,"changeId":change["id"]}),
    )
    .await
}

#[tokio::test]
async fn native_review_restores_exact_bytes_and_preserves_intervening_changes() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native Review</title>",
    )
    .unwrap();
    let note = root.path().join("note.txt");
    let generated = root.path().join("generated.txt");
    let original = b"\xef\xbb\xbforiginal\r\nsecond\r\n";
    fs::write(&note, original).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let added = rpc(
        &origin,
        "workspace.create",
        "project",
        json!({"path":root.path()}),
    )
    .await;
    let workspace = &added["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string(), "{added}");
    let opened = rpc(
        &origin,
        "session.create",
        "open",
        json!({"workspaceId":workspace}),
    )
    .await;
    let session = &opened["value"]["sessionId"];
    let id = session.as_str().unwrap();
    assert!(list(&origin, session).await.is_empty());
    let mut mux = socket(&origin, "events.mux").await;
    let mut host = socket(&origin, "events.host").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "change-files",
            prompt(id, "Change workspace files")
        )
        .await["ok"],
        true
    );
    let first = next_model(&mut calls).await;
    emit_calls(
        &first,
        &[
            ("review-read", "read", json!({"file_path":"note.txt"})),
            (
                "review-first",
                "edit",
                json!({"file_path":"note.txt","old_string":"original","new_string":"updated"}),
            ),
        ],
    )
    .await;
    let second = next_model(&mut calls).await;
    emit_calls(
        &second,
        &[
            (
                "review-second",
                "edit",
                json!({"file_path":"note.txt","old_string":"updated","new_string":"final"}),
            ),
            (
                "review-create",
                "write",
                json!({"file_path":"generated.txt","content":"generated\n"}),
            ),
        ],
    )
    .await;
    next_model(&mut calls).await.finish().await;
    while next_event(&mut mux).await["type"] != "turn/end" {}
    for _ in 0..3 {
        timeout(WAIT, async {
            loop {
                let frame = next_frame(&mut host).await;
                if frame["event"] == "file-review/changed" {
                    assert_eq!(frame["args"], json!([session]));
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
    let changes = list(&origin, session).await;
    assert_eq!(changes.len(), 3);
    let [first, second, created] = changes.as_slice() else {
        unreachable!()
    };
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session}),
    )
    .await;
    let history = history_events(&history);
    let turn = history
        .iter()
        .find(|event| event["type"] == "turn/start")
        .unwrap();
    let step = history
        .iter()
        .find(|event| event["type"] == "step/start")
        .unwrap();
    assert_eq!(first["turnSeq"], turn["seq"]);
    assert_eq!(first["stepSeq"], step["seq"]);
    assert_eq!(first["rootCallId"], "review-first");
    assert_eq!(first["beforeHash"].as_str().unwrap().len(), 64);
    assert_eq!(second["beforeHash"], first["afterHash"]);
    assert_eq!(created["beforeHash"], Value::Null);
    let transcript = transcript_path(profile.path(), id);
    let persisted_chat = fs::read(&transcript).unwrap();

    let kept = act(&origin, "review.keep", session, first).await;
    assert_eq!(kept["value"]["status"], "kept");
    assert_eq!(kept["value"]["change"]["reversible"], true);
    assert_eq!(fs::read(&note).unwrap(), b"\xef\xbb\xbffinal\r\nsecond\r\n");
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let reopened = list(&origin, session).await;
    assert_eq!(reopened.len(), 3);
    assert_eq!(reopened[0]["state"], "kept");
    assert_eq!(
        act(&origin, "review.undo", &json!("unrelated"), second).await["ok"],
        false
    );
    let conflict = act(&origin, "review.undo", session, first).await;
    assert_eq!(conflict["value"]["status"], "conflict");
    assert_eq!(conflict["value"]["change"]["state"], "kept");
    let journal = fs::read_dir(profile.path().join("review-changes"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let folder = journal.join(second["id"].as_str().unwrap());
    let meta = folder.join("meta.json");
    let saved_meta = fs::read(&meta).unwrap();
    let mut interrupted: Value = serde_json::from_slice(&saved_meta).unwrap();
    interrupted["state"] = json!("undoing");
    fs::write(&meta, interrupted.to_string()).unwrap();
    let unavailable = act(&origin, "review.undo", session, second).await;
    assert_eq!(unavailable["value"]["status"], "unavailable");
    fs::write(&meta, saved_meta).unwrap();
    let before = folder.join("before");
    let saved_before = fs::read(&before).unwrap();
    fs::write(&before, "corrupt snapshot").unwrap();
    assert_eq!(
        act(&origin, "review.undo", session, second).await["ok"],
        false
    );
    assert_eq!(fs::read(&note).unwrap(), b"\xef\xbb\xbffinal\r\nsecond\r\n");
    fs::write(&before, saved_before).unwrap();
    fs::write(&generated, "external edit\n").unwrap();
    assert_eq!(
        act(&origin, "review.undo", session, created).await["value"]["status"],
        "conflict"
    );
    assert_eq!(fs::read_to_string(&generated).unwrap(), "external edit\n");
    fs::write(&generated, "generated\n").unwrap();
    assert_eq!(
        act(&origin, "review.undo", session, created).await["value"]["status"],
        "rolledBack"
    );
    assert!(!generated.exists());
    assert_eq!(
        act(&origin, "review.undo", session, second).await["value"]["status"],
        "rolledBack"
    );
    assert_eq!(
        fs::read(&note).unwrap(),
        b"\xef\xbb\xbfupdated\r\nsecond\r\n"
    );
    assert_eq!(
        act(&origin, "review.undo", session, first).await["value"]["status"],
        "rolledBack"
    );
    assert_eq!(fs::read(&note).unwrap(), original);
    assert_eq!(
        act(&origin, "review.undo", session, first).await["value"]["status"],
        "alreadyRolledBack"
    );
    assert_eq!(fs::read(&transcript).unwrap(), persisted_chat);
    let snapshot = changes
        .iter()
        .map(|change| {
            json!({
                "path":change["path"],"operation":change["operation"],"status":change["status"],
                "additions":change["additions"],"deletions":change["deletions"],
                "hunks":change["hunks"],
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(
        json!(snapshot),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-review.json")).unwrap()
    );
    stop(child).await;
}
