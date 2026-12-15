//! Import DeepSeek export archives through the native Host and continue their stored history.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::io::{Cursor, Write};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const INSERTED: &str = "2026-11-01T09:00:00.000Z";

fn archive(entries: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (path, bytes) in entries {
        archive.start_file(path, options).unwrap();
        archive.write_all(&bytes).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

fn bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

fn index(ids: &[(&str, &str)]) -> Vec<u8> {
    bytes(json!(ids
        .iter()
        .map(|(id, updated)| json!({"id":id,"inserted_at":INSERTED,"updated_at":updated}))
        .collect::<Vec<_>>()))
}

fn message(id: u64, parent: Option<u64>, role: &str, fragments: Value) -> Value {
    json!({"id":id,"parent_id":parent,"role":role,"status":"FINISHED",
        "inserted_at":INSERTED,"fragments":fragments})
}

fn conversation(id: &str, title: &str, question: &str, answer: &str) -> Value {
    json!({"id":id,"title":title,"current_message_id":2,"inserted_at":INSERTED,
    "messages":[
        message(1,None,"USER",json!([{"type":"REQUEST","content":question}])),
        message(2,Some(1),"ASSISTANT",json!([{"type":"RESPONSE","content":answer}]))
    ]})
}

fn branched_conversation() -> Value {
    let mut value = conversation(
        "chosen",
        "  Imported\n  DeepSeek title  ",
        "ORIGINAL_QUESTION",
        "unused",
    );
    value["messages"] = json!([
        message(
            1,
            None,
            "USER",
            json!([
                {"type":"REQUEST","content":"ORIGINAL_QUESTION"},
                {"type":"FILE","files":[
                    {"id":"image-file","file_name":"pixel.png","file_size":68,"is_image":true,"export_path":"chat_sessions/chosen_files/pixel.png"},
                    {"id":"missing-document","file_name":"report.txt","file_size":123,"is_image":false,"export_path":null}
                ]}
            ])
        ),
        message(
            2,
            Some(1),
            "ASSISTANT",
            json!([
                {"type":"THINK","content":"ARCHIVED_REASONING","elapsed_secs":1.5},
                {"type":"TOOL_SEARCH","queries":["imported query"],"results":[{"url":"https://example.com/imported","title":"Imported source","snippet":"ARCHIVED_SNIPPET"}],"status":"FINISHED","stage_id":1},
                {"type":"TOOL_OPEN","status":"FINISHED","url":"https://example.com/imported","title":"Imported source","stage_id":1},
                {"type":"RESPONSE","content":"SELECTED_ARCHIVED_ANSWER"}
            ])
        ),
        message(
            3,
            Some(1),
            "ASSISTANT",
            json!([{"type":"RESPONSE","content":"DISCARDED_BRANCH_ANSWER"}])
        )
    ]);
    value
}

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn workspace(origin: &str, path: &Path) -> String {
    call(origin, "workspace.create", json!({"path":path})).await["workspace"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
}

async fn upload(origin: &str, workspace: &str, bytes: Vec<u8>) -> Vec<Value> {
    let mut url =
        reqwest::Url::parse(&format!("{origin}/api/deepseek-chat-import/archive")).unwrap();
    url.query_pairs_mut().append_pair("workspaceId", workspace);
    let response = client()
        .post(url)
        .header("Origin", origin)
        .header("Content-Type", "application/octet-stream")
        .body(bytes)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers()["Content-Type"]
        .to_str()
        .unwrap()
        .starts_with("application/x-ndjson"));
    let text = response.text().await.unwrap();
    let frames = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(frames.last().unwrap()["type"], "outcome", "{text}");
    assert_eq!(
        frames
            .iter()
            .filter(|frame| frame["type"] == "outcome")
            .count(),
        1
    );
    assert!(frames
        .iter()
        .all(|frame| matches!(frame["type"].as_str(), Some("progress" | "outcome"))));
    frames
}

fn imported(frames: &[Value]) -> &Value {
    let outcome = &frames.last().unwrap()["outcome"];
    assert_eq!(outcome["ok"], true, "{outcome}");
    &outcome["value"]
}

async fn history(origin: &str, session: &str) -> Value {
    rpc(
        origin,
        "session.history",
        "import-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await
}

fn snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-deepseek-import.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        web.join("index.html"),
        "<title>DeepSeek chat import</title>",
    )
    .unwrap();
    start_host(profile, web, endpoint).await
}

#[tokio::test]
async fn imported_branch_title_and_tool_history_replay_and_continue_without_reimport() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let workspace_id = workspace(&origin, project.path()).await;
    let limits = call(&origin, "deepseekChatImport/limits", json!({"args":{}})).await;
    assert!(limits["maxSessions"].as_u64().unwrap() > 0);
    assert!(limits["maxUploadBytes"].as_u64().unwrap() > 0);
    let archive = archive(vec![
        (
            "chat_sessions/chosen_files/pixel.png",
            STANDARD.decode(PNG).unwrap(),
        ),
        ("chat_sessions/chosen.json", bytes(branched_conversation())),
        (
            "chat_session_index.json",
            index(&[("chosen", "2026-11-02T09:00:00.000Z")]),
        ),
        ("manifest.json", bytes(json!({"export_format_version":3}))),
        (
            "user.json",
            b"PRIVATE_ACCOUNT_DATA_MUST_NOT_BE_READ".to_vec(),
        ),
    ]);
    let frames = upload(&origin, &workspace_id, archive.clone()).await;
    let receipt = imported(&frames);
    assert_eq!(receipt["workspaceId"], workspace_id);
    assert_eq!(receipt["conversationCount"], 1);
    assert_eq!(receipt["omittedByLimit"], 0);
    assert_eq!(receipt["skipped"], json!([]));
    let session = receipt["sessionIds"][0].as_str().unwrap().to_owned();
    assert_eq!(receipt["sessionIds"].as_array().unwrap().len(), 1);
    let saved = history(&origin, &session).await;
    assert_eq!(saved["ok"], true, "{saved}");
    let events = history_events(&saved);
    assert!(!events.is_empty());
    assert!(events
        .windows(2)
        .all(|pair| pair[0]["time"].as_u64() <= pair[1]["time"].as_u64()));
    assert_eq!(events[0]["time"], 1793523600000u64);
    assert_eq!(
        saved["value"]["projections"]["values"]["title"],
        "Imported DeepSeek title"
    );
    let title = events
        .iter()
        .find(|event| event["type"] == "session/title")
        .unwrap();
    assert_eq!(title["data"]["source"]["kind"], "user");
    assert!(!events.iter().any(|event| event["type"] == "request/header"));
    let encoded = serde_json::to_string(&events).unwrap();
    let question = events
        .iter()
        .find(|event| event["type"] == "user/message")
        .unwrap();
    let attachments = question["data"]["content"].as_array().unwrap();
    let image = attachments
        .iter()
        .find(|block| block["type"] == "image")
        .unwrap()["attachment"]
        .clone();
    assert!(attachments
        .iter()
        .any(|block| block["type"] == "file" && block["attachment"]["name"] == "report.txt"));
    let image_payload = call(
        &origin,
        "session.attachment",
        json!({"sessionId":session,"attachmentId":image["attachmentId"]}),
    )
    .await;
    assert_eq!(image_payload["attachment"], image);
    assert!(!STANDARD
        .decode(image_payload["data"].as_str().unwrap())
        .unwrap()
        .is_empty());
    for present in [
        "ORIGINAL_QUESTION",
        "ARCHIVED_REASONING",
        "SELECTED_ARCHIVED_ANSWER",
        "ARCHIVED_SNIPPET",
    ] {
        assert!(encoded.contains(present), "{present}: {encoded}");
    }
    for absent in [
        "DISCARDED_BRANCH_ANSWER",
        "PRIVATE_ACCOUNT_DATA_MUST_NOT_BE_READ",
    ] {
        assert!(!encoded.contains(absent));
    }
    let tools = events
        .iter()
        .filter(|event| event["type"] == "tool/call")
        .map(|event| event["data"]["name"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        tools,
        json!(["web_search", "web_fetch"])
            .as_array()
            .unwrap()
            .clone()
    );
    for event in events
        .iter()
        .filter(|event| event["type"] == "assistant/message")
    {
        assert_eq!(
            event["data"]["message"]["source"],
            json!({"kind":"model","provider":"deepseek-chat-export","model":"deepseek-chat-export"})
        );
    }
    let workspaces = call(&origin, "workspace.list", json!({})).await;
    assert!(workspaces["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["workspaceId"] == workspace_id
            && item["sessionIds"]
                .as_array()
                .unwrap()
                .contains(&json!(session))));
    assert!(calls.try_recv().is_err());
    let repeated = upload(&origin, &workspace_id, archive).await;
    let repeated = imported(&repeated);
    assert_eq!(repeated["sessionIds"].as_array().unwrap().len(), 1);
    assert_ne!(repeated["sessionIds"][0], session);
    assert!(calls.try_recv().is_err());
    let transcript = transcript_path(profile.path(), &session);
    let stored = fs::read(&transcript).unwrap();
    stop(child).await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, &session).await, saved);
    assert_eq!(fs::read(&transcript).unwrap(), stored);
    assert_eq!(
        call(
            &origin,
            "session.attachment",
            json!({"sessionId":session,"attachmentId":image["attachmentId"]})
        )
        .await,
        image_payload
    );
    call(
        &origin,
        "session.prompt",
        prompt(&session, "Continue the imported answer."),
    )
    .await;
    let request = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let wire = request.payload.to_string();
    assert!(
        wire.contains("ORIGINAL_QUESTION") && wire.contains("SELECTED_ARCHIVED_ANSWER"),
        "{wire}"
    );
    assert!(!wire.contains("DISCARDED_BRANCH_ANSWER"));
    assert!(wire.contains("Continue the imported answer."));
    request.answer("The imported conversation continues.").await;
    timeout(WAIT, async {
        loop {
            if history_events(&history(&origin, &session).await)
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count()
                == 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    snapshot(
        "history",
        json!({"title":"Imported DeepSeek title","selectedBranch":true,"reasoning":true,
        "toolCalls":tools,"privateAccountIgnored":true,"initialModelRequests":0,"repeatImportCreatesNewSession":true,
        "coldHistoryUnchanged":true,"resumeModelRequests":1,"workspaceAttachment":true,
        "imageStoredAndReplayed":true,"missingDocumentCard":true}),
    );
    stop(child).await;
}

#[tokio::test]
async fn newest_import_limit_replaces_a_broken_conversation_with_the_next_valid_one() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"deepseek-chat-import":{"maxSessions":1}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let workspace_id = workspace(&origin, web.path()).await;
    let limits = call(&origin, "deepseekChatImport/limits", json!({"args":{}})).await;
    assert_eq!(limits["maxSessions"], 1);
    let bundle = archive(vec![
        ("manifest.json", bytes(json!({"export_format_version":3}))),
        (
            "chat_session_index.json",
            index(&[
                ("old", "2026-11-01T09:00:00Z"),
                ("broken", "2026-11-03T09:00:00Z"),
                ("middle", "2026-11-02T09:00:00Z"),
            ]),
        ),
        (
            "chat_sessions/old.json",
            bytes(conversation("old", "Older", "OLD_QUESTION", "OLD_ANSWER")),
        ),
        (
            "chat_sessions/middle.json",
            bytes(conversation(
                "middle",
                "Middle",
                "MIDDLE_QUESTION",
                "MIDDLE_ANSWER",
            )),
        ),
        ("chat_sessions/broken.json", b"{broken".to_vec()),
    ]);
    let frames = upload(&origin, &workspace_id, bundle).await;
    let result = imported(&frames);
    assert_eq!(result["conversationCount"], 3);
    assert_eq!(result["sessionIds"].as_array().unwrap().len(), 1);
    assert_eq!(result["omittedByLimit"], 1);
    assert_eq!(result["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(result["skipped"][0]["conversationId"], "broken");
    let id = result["sessionIds"][0].as_str().unwrap();
    let saved = history(&origin, id).await;
    assert_eq!(saved["value"]["projections"]["values"]["title"], "Middle");
    let text = serde_json::to_string(&history_events(&saved)).unwrap();
    assert!(text.contains("MIDDLE_ANSWER") && !text.contains("OLD_ANSWER"));
    assert!(calls.try_recv().is_err());
    snapshot(
        "selection",
        json!({"conversations":3,"imported":1,"skipped":1,"omitted":1,
        "selectedTitle":"Middle","fallbackAfterFailure":true,"modelRequests":0}),
    );
    stop(child).await;
}

#[tokio::test]
async fn malformed_or_unauthorized_archives_leave_sessions_and_workspace_membership_empty() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let workspace_id = workspace(&origin, web.path()).await;
    let path = format!("{origin}/api/deepseek-chat-import/archive?workspaceId={workspace_id}");
    for supplied_origin in [None, Some("http://foreign.invalid")] {
        let mut request = client()
            .post(&path)
            .header("Content-Type", "application/octet-stream")
            .body(vec![1, 2, 3]);
        if let Some(origin) = supplied_origin {
            request = request.header("Origin", origin);
        }
        assert_eq!(request.send().await.unwrap().status(), 403);
    }
    let cases = [
        (vec![1, 2, 3], "unreadable-archive"),
        (
            archive(vec![(
                "chat_session_index.json",
                index(&[("chosen", INSERTED)]),
            )]),
            "missing-manifest",
        ),
        (
            archive(vec![(
                "manifest.json",
                bytes(json!({"export_format_version":2})),
            )]),
            "unsupported-version",
        ),
        (
            archive(vec![(
                "manifest.json",
                bytes(json!({"export_format_version":3})),
            )]),
            "missing-index",
        ),
    ];
    let mut reasons = Vec::new();
    for (archive, reason) in cases {
        let frames = upload(&origin, &workspace_id, archive).await;
        let outcome = &frames.last().unwrap()["outcome"];
        assert_eq!(outcome["ok"], false, "{outcome}");
        assert_eq!(outcome["error"]["reason"], reason);
        reasons.push(reason);
    }
    let sessions = call(&origin, "session.list", json!({})).await;
    assert_eq!(sessions["items"], json!([]));
    let workspaces = call(&origin, "workspace.list", json!({})).await;
    let item = workspaces["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["workspaceId"] == workspace_id)
        .unwrap();
    assert_eq!(item["sessionIds"], json!([]));
    assert!(calls.try_recv().is_err());
    snapshot(
        "rejections",
        json!({"missingOrigin":403,"foreignOrigin":403,"archiveReasons":reasons,
        "sessions":0,"workspaceSessions":0,"modelRequests":0}),
    );
    stop(child).await;
}
