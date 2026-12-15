//! Model modality changes project historical images without changing durable image content.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

const TEXT_MODEL: &str = "fixture-text-only";
const KEY: &str = "HYDRA_TEXT_HISTORY_FIXTURE_KEY";
const SECRET: &str = "fixture-text-history-key";

fn png(tool: bool) -> Vec<u8> {
    let pixels = if tool {
        vec![255, 0, 0, 0, 255, 0]
    } else {
        vec![0, 0, 255, 255, 255, 0]
    };
    let image = RgbImage::from_raw(2, 1, pixels).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let value = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(value["ok"], true, "{value}");
    value["value"].clone()
}

async fn start(profile: &Path, work: &Path) -> (Child, String) {
    fs::write(
        work.join("index.html"),
        "<title>Text-only image history</title>",
    )
    .unwrap();
    let mut command = host_command(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove(KEY);
    start_command(command).await
}

async fn submit(origin: &str, id: &str, text: &str) {
    request(origin, "session.prompt", prompt(id, text)).await;
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    request(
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

async fn ended(origin: &str, id: &str, count: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == count {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>, model: &str) -> ModelCall {
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        call.authorization.as_deref(),
        Some("Bearer fixture-text-history-key")
    );
    assert_eq!(call.payload["model"], model);
    call
}

fn images(call: &ModelCall) -> Vec<String> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "image_url")
        .map(|part| part["image_url"]["url"].as_str().unwrap().to_owned())
        .collect()
}

fn text(call: &ModelCall) -> String {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| {
            if let Some(text) = message["content"].as_str() {
                return vec![text];
            }
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part["text"].as_str())
                .collect()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn placeholder(attachment: &Value) -> String {
    let digest = attachment["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    format!(
        "[image omitted because this model accepts text only; attachment sha256:{}]",
        &digest[..8]
    )
}

fn text_only(call: &ModelCall, attachments: &[Value], user_data: &str, tool_data: &str) {
    assert!(images(call).is_empty());
    assert!(!call.payload.to_string().contains(user_data));
    assert!(!call.payload.to_string().contains(tool_data));
    let visible = text(call);
    for attachment in attachments {
        assert_eq!(
            visible.matches(&placeholder(attachment)).count(),
            1,
            "{visible}"
        );
    }
}

async fn readable(origin: &str, id: &str, attachment: &Value, data: &str) {
    assert_eq!(
        request(
            origin,
            "session.attachment",
            json!({"sessionId":id,"attachmentId":attachment["attachmentId"]})
        )
        .await,
        json!({"attachment":attachment,"data":data})
    );
}

async fn select(origin: &str, id: &str, model: &str) {
    let selected = request(
        origin,
        "session.selectModel",
        json!({"sessionId":id,"provider":"fixture","model":model}),
    )
    .await;
    assert_eq!(selected["selected"]["model"], model);
}

#[tokio::test]
async fn historical_user_and_tool_images_project_for_text_only_models_and_restore_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[MODEL_ID, TEXT_MODEL]).await;
    private_document(&profile.path().join("settings.yaml"),&json!({"llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,"apiKeyEnv":KEY,
        "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":1_000_000},{"id":TEXT_MODEL,"input":["text"],"contextWindow":1_000_000}],"retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},"compaction-basic":{"auto":false}}).to_string());
    private_document(&profile.path().join(".env"), &format!("{KEY}={SECRET}\n"));
    let user_data = STANDARD.encode(png(false));
    let tool_bytes = png(true);
    let tool_data = STANDARD.encode(&tool_bytes);
    fs::write(work.path().join("tool.png"), tool_bytes).unwrap();
    let (child, origin) = start(profile.path(), work.path()).await;
    let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
    let id = "text-only-image-history";
    request(&origin,"session.create",json!({"sessionId":id,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"})).await;
    let mut input = prompt(id, "Inspect the attached image and tool.png.");
    input["content"].as_array_mut().unwrap().push(
        json!({"type":"image","mediaType":"image/png","data":user_data,"name":"vision-user.png"}),
    );
    request(&origin, "session.prompt", input).await;
    let first = next(&mut calls, MODEL_ID).await;
    assert_eq!(images(&first).len(), 1);
    assert!(first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "read_image"));
    mcp::tool_call(
        &first,
        "vision-image-read",
        "read_image",
        json!({"file_path":"tool.png"}),
    )
    .await;
    drop(first);
    let after_read = next(&mut calls, MODEL_ID).await;
    let vision_images = images(&after_read);
    assert_eq!(vision_images.len(), 2);
    let rows = history(&origin, id).await;
    let original_user = rows
        .iter()
        .find(|row| row["type"] == "user/message" && row["data"]["source"]["kind"] == "user")
        .unwrap()
        .clone();
    let original_tool = rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result"
                && row["data"]["message"]["source"]["callId"] == "vision-image-read"
        })
        .unwrap()
        .clone();
    assert_eq!(
        original_tool["data"]["message"]["content"][0]["isError"], false,
        "{original_tool:#}"
    );
    let user_attachment = original_user["data"]["content"][1]["attachment"].clone();
    let tool_attachment =
        original_tool["data"]["message"]["content"][0]["content"][1]["attachment"].clone();
    let attachments = [user_attachment.clone(), tool_attachment.clone()];
    assert_ne!(
        user_attachment["attachmentId"],
        tool_attachment["attachmentId"]
    );
    after_read.answer("Both images inspected.").await;
    ended(&origin, id, 1).await;
    select(&origin, id, TEXT_MODEL).await;
    let before_rejection = history(&origin, id).await;
    let denied=rpc(&origin,"session.prompt","new-image-text-only",json!({"sessionId":id,"mode":"queue","content":[{"type":"image","mediaType":"image/png","data":user_data}]})).await;
    assert_eq!(denied["ok"], false);
    assert_eq!(
        denied["error"]["details"]["reason"],
        "MODEL_DOES_NOT_SUPPORT_IMAGES"
    );
    assert_eq!(history(&origin, id).await, before_rejection);
    assert!(calls.try_recv().is_err());
    submit(
        &origin,
        id,
        "Continue from historical images using text only.",
    )
    .await;
    let reduced = next(&mut calls, TEXT_MODEL).await;
    text_only(&reduced, &attachments, &user_data, &tool_data);
    mcp::tool_call(
        &reduced,
        "text-image-read",
        "read_image",
        json!({"file_path":"missing.png"}),
    )
    .await;
    drop(reduced);
    let refused = next(&mut calls, TEXT_MODEL).await;
    text_only(&refused, &attachments, &user_data, &tool_data);
    let rows = history(&origin, id).await;
    assert!(rows.iter().any(|row| {
        row["type"] == "request/header"
            && row["data"]["header"]["config"]["model"] == TEXT_MODEL
            && row["data"]["header"]["config"]["imageProjection"] == "text-only-v1"
    }));
    assert!(rows.iter().any(|row| {
        row["type"] == "llm/call-start"
            && row["data"]["model"] == TEXT_MODEL
            && row["data"]["imageProjection"] == "text-only-v1"
    }));
    let refusal = rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result"
                && row["data"]["message"]["source"]["callId"] == "text-image-read"
        })
        .unwrap();
    assert_eq!(refusal["data"]["message"]["content"][0]["isError"], true);
    assert_eq!(
        refusal["data"]["error"],
        json!({"name":"ImageInputError","code":"MODEL_DOES_NOT_SUPPORT_IMAGES"})
    );
    assert!(!rows.iter().any(|row| row["type"] == "image/offload"));
    refused
        .answer("Historical image descriptions retained; new reads require vision.")
        .await;
    ended(&origin, id, 2).await;
    select(&origin, id, MODEL_ID).await;
    submit(
        &origin,
        id,
        "Restore vision for the original image history.",
    )
    .await;
    let restored = next(&mut calls, MODEL_ID).await;
    assert_eq!(images(&restored), vision_images);
    assert!(attachments
        .iter()
        .all(|attachment| !text(&restored).contains(&placeholder(attachment))));
    restored
        .answer("Original image occurrences restored.")
        .await;
    let saved = ended(&origin, id, 3).await;
    assert_eq!(
        saved
            .iter()
            .find(|row| row["seq"] == original_user["seq"])
            .unwrap(),
        &original_user
    );
    assert_eq!(
        saved
            .iter()
            .find(|row| row["seq"] == original_tool["seq"])
            .unwrap(),
        &original_tool
    );
    readable(&origin, id, &user_attachment, &user_data).await;
    readable(&origin, id, &tool_attachment, &tool_data).await;
    fs::remove_file(work.path().join("tool.png")).unwrap();
    stop(child).await;
    let (child, origin) = start(profile.path(), work.path()).await;
    assert_eq!(history(&origin, id).await, saved);
    readable(&origin, id, &user_attachment, &user_data).await;
    readable(&origin, id, &tool_attachment, &tool_data).await;
    submit(
        &origin,
        id,
        "Recall original images after restart and source removal.",
    )
    .await;
    let replay = next(&mut calls, MODEL_ID).await;
    assert_eq!(images(&replay), vision_images);
    replay.answer("Original images survive restart.").await;
    let rows = ended(&origin, id, 4).await;
    assert!(!rows
        .iter()
        .any(|row| row["type"] == "image/offload" || row["type"] == "llm/retry"));
    stop(child).await;
    let observed = json!({"physicalImageCounts":[1,2,0,0,2,2],"textOnlyPlaceholder":"[image omitted because this model accepts text only; attachment sha256:FIRST8HEX]",
        "placeholderOccurrencesPerTextRequest":2,"newImageAdmission":"MODEL_DOES_NOT_SUPPORT_IMAGES","textOnlyReadImage":"MODEL_DOES_NOT_SUPPORT_IMAGES",
        "offloadEvents":0,"providerRetries":0,"visionImagesRestored":true,"sourceMessagesUnchanged":true,"restartExact":true,"originalAttachmentBytesExact":true,"finalText":"Original images survive restart."});
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-text-only-image-history.json"
    ))
    .unwrap();
    assert_eq!(
        observed, expected,
        "Actual text-only image history: {observed:#}"
    );
}
