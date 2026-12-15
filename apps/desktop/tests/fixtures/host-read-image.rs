//! Read workspace images through the native tool and replay their immutable attachments.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

fn png() -> Vec<u8> {
    let image = RgbImage::from_raw(2, 1, vec![255, 0, 0, 0, 255, 0]).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

async fn start(profile: &Path, assets: &Path, endpoint: &str, vision: bool) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>Native read_image</title>",
    )
    .unwrap();
    private_document(&profile.join("settings.yaml"), &json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":if vision {json!(["text","image"])} else {json!(["text"])}}],
            "retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID}
    }).to_string());
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    start_command(command).await
}

async fn create(origin: &str, work: &Path, session: &str, preset: &str) {
    let workspace = rpc(
        origin,
        "workspace.create",
        "image-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let result = rpc(
        origin,
        "session.create",
        "image-session",
        json!({
            "sessionId":session,"workspaceId":workspace["value"]["workspace"]["workspaceId"],
            "agentPreset":preset
        }),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["agentPreset"], preset);
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn submit(origin: &str, session: &str, id: &str) {
    let result = rpc(
        origin,
        "session.prompt",
        id,
        prompt(session, "Inspect pixel.png"),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "image-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    history_events(&result)
}

fn assert_relay(call: &ModelCall, data: &str) {
    let images = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "image_url")
        .collect::<Vec<_>>();
    assert_eq!(
        images,
        vec![
            &json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{data}")}})
        ]
    );
    for message in call.payload["messages"].as_array().unwrap() {
        if let Some(text) = message["content"].as_str() {
            assert!(!text.contains(data));
        }
    }
}

fn image_result<'a>(rows: &'a [Value], call_id: &str) -> &'a Value {
    &rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result" && row["data"]["message"]["source"]["callId"] == call_id
        })
        .unwrap()["data"]["message"]["content"][0]
}

#[tokio::test]
async fn standard_read_image_replays_exact_bytes_after_source_deletion_and_host_restart() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let bytes = png();
    let data = STANDARD.encode(&bytes);
    fs::write(work.path().join("pixel.png"), &bytes).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), assets.path(), &endpoint, true).await;
    create(&origin, work.path(), "read-image-standard", "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, "read-image-standard", "first").await;
    let initial = next(&mut calls).await;
    assert!(initial.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "read_image"));
    mcp::tool_call(
        &initial,
        "image-read",
        "read_image",
        json!({"file_path":"pixel.png"}),
    )
    .await;
    drop(initial);
    let after = next(&mut calls).await;
    assert_relay(&after, &data);
    let rows = history(&origin, "read-image-standard").await;
    assert!(!json!(rows).to_string().contains(&data));
    let result = image_result(&rows, "image-read");
    assert_eq!(result["isError"], false);
    let content = result["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    let reference = content[1]["attachment"].clone();
    assert_eq!(reference["mediaType"], "image/png");
    assert_eq!(reference["width"], 2);
    assert_eq!(reference["height"], 1);
    assert_eq!(reference["bytes"], bytes.len());
    assert_eq!(reference["name"], "pixel.png");
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.starts_with("<path>"));
    assert!(text.contains("pixel.png</path>\n<type>image</type>\n<content>\n"));
    assert!(text.ends_with(&format!(
        "image/png image, 2x1 px, {} bytes\n</content>",
        bytes.len()
    )));
    let request =
        json!({"sessionId":"read-image-standard","attachmentId":reference["attachmentId"]});
    let fetched = rpc(
        &origin,
        "session.attachment",
        "image-fetch",
        request.clone(),
    )
    .await;
    assert_eq!(
        fetched["value"],
        json!({"attachment":reference,"data":data})
    );
    fs::remove_file(work.path().join("pixel.png")).unwrap();
    after.answer("Two colored pixels inspected.").await;
    ended(&mut mux).await;
    stop(child).await;

    let (child, origin) = start(profile.path(), assets.path(), &endpoint, true).await;
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "reopen",
            json!({"sessionId":"read-image-standard"})
        )
        .await["ok"],
        true
    );
    let mut mux = socket(&origin, "events.mux").await;
    let reopened = history(&origin, "read-image-standard").await;
    assert_eq!(image_result(&reopened, "image-read"), result);
    assert!(!json!(reopened).to_string().contains(&data));
    assert_eq!(
        rpc(
            &origin,
            "session.attachment",
            "image-fetch-reopened",
            request
        )
        .await["value"],
        fetched["value"]
    );
    submit(&origin, "read-image-standard", "followup").await;
    let replayed = next(&mut calls).await;
    assert_relay(&replayed, &data);
    replayed.answer("The saved image is still available.").await;
    ended(&mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn code_read_image_keeps_native_value_and_relays_nested_image() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let bytes = png();
    let data = STANDARD.encode(&bytes);
    fs::write(work.path().join("pixel.png"), &bytes).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), assets.path(), &endpoint, true).await;
    create(&origin, work.path(), "read-image-code", "code").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, "read-image-code", "nested").await;
    let initial = next(&mut calls).await;
    assert!(initial.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "run_code"));
    mcp::tool_call(&initial, "image-code", "run_code", json!({
        "description":"Read native image dimensions",
        "code":"const r = await tools.read_image({file_path:'pixel.png'}); print(JSON.stringify({width:r.image.width,height:r.image.height,mediaType:r.image.mediaType,name:r.image.name,normalizedPath:r.path,image:r.image,attachment:r.attachment})); inspect(r);"
    })).await;
    drop(initial);
    let after = next(&mut calls).await;
    assert_relay(&after, &data);
    let tool = after.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "image-code")
        .unwrap();
    let tool_text = tool["content"].as_str().unwrap();
    let mut values = serde_json::Deserializer::from_str(tool_text).into_iter::<Value>();
    let mut value = values.next().unwrap().unwrap();
    let preview = tool_text[values.byte_offset()..]
        .trim_start_matches(char::is_whitespace)
        .to_owned();
    let messages = after.payload["messages"].as_array().unwrap();
    let tool_index = messages.iter().position(|message| message == tool).unwrap();
    let relay = &messages[tool_index + 1];
    assert_eq!(messages.last(), Some(relay));
    assert_eq!(relay["role"], "user");
    assert_eq!(
        relay["content"][0],
        json!({"type":"text","text":"Attached image(s) from tool result:"})
    );
    assert_eq!(relay["content"].as_array().unwrap().len(), 2);
    after.answer("Nested image read completed.").await;
    ended(&mut mux).await;
    let rows = history(&origin, "read-image-code").await;
    assert!(!json!(rows).to_string().contains(&data));
    let dispatch = rows
        .iter()
        .find(|row| row["type"] == "tool/code-dispatch" && row["data"]["name"] == "read_image")
        .unwrap();
    assert_eq!(dispatch["data"]["content"][1]["type"], "image");
    assert_eq!(
        dispatch["data"]["content"][1]["attachment"]["bytes"],
        bytes.len()
    );
    let reference = &dispatch["data"]["content"][1]["attachment"];
    assert_eq!(value["image"], *reference);
    assert_eq!(value["attachment"], *reference);
    let digest = reference["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    let normalized = normalized_fixture_image(profile.path(), digest);
    assert_eq!(value["normalizedPath"], json!(normalized));
    assert_eq!(fs::read(&normalized).unwrap(), bytes);
    let raw_source_path = dispatch["data"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .strip_prefix("<path>")
        .unwrap()
        .split_once("</path>")
        .unwrap()
        .0;
    assert_eq!(
        Path::new(raw_source_path).canonicalize().unwrap(),
        work.path().join("pixel.png").canonicalize().unwrap()
    );
    assert_eq!(
        rpc(
            &origin,
            "session.attachment",
            "code-source-image",
            json!({"sessionId":"read-image-code","attachmentId":reference["attachmentId"]})
        )
        .await["value"],
        json!({"attachment":reference,"data":data})
    );
    let preview_suffix = preview
        .strip_prefix(&format!(
            "Image {} ({})",
            json!("pixel.png"),
            reference["attachmentId"].as_str().unwrap()
        ))
        .unwrap();
    let normalized_json = json!(normalized.to_str().unwrap()).to_string();
    assert_eq!(preview_suffix, format!("; request preview 2x1px. Normalized copy (read-only; may be resized or re-encoded): {normalized_json} (2x1px, image/png). Source dimensions, format, and byte size may differ. Copy to a writable path ending in .png before editing."));
    let preview_suffix = preview_suffix.replace(&normalized_json, "\"{{sourceCAS}}\"");
    value.as_object_mut().unwrap().remove("image");
    value.as_object_mut().unwrap().remove("attachment");
    value["normalizedPath"] = json!("{{sourceCAS}}");
    let observed = json!({"programValue":value,"nestedImage":{
        "type":dispatch["data"]["content"][1]["type"],
        "mediaType":dispatch["data"]["content"][1]["attachment"]["mediaType"],
        "width":dispatch["data"]["content"][1]["attachment"]["width"],
        "height":dispatch["data"]["content"][1]["attachment"]["height"]
    },"modelPreviewSuffix":preview_suffix,"attachmentAliasesMatch":true});
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-read-image-code.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn nonvision_read_image_refuses_before_resolving_a_missing_workspace_file() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), assets.path(), &endpoint, false).await;
    create(&origin, work.path(), "read-image-text", "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, "read-image-text", "no-vision").await;
    let initial = next(&mut calls).await;
    mcp::tool_call(
        &initial,
        "image-refused",
        "read_image",
        json!({"file_path":"missing.png"}),
    )
    .await;
    drop(initial);
    let after = next(&mut calls).await;
    assert!(after.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|message| message["content"]
            .as_array()
            .is_none_or(|parts| parts.iter().all(|part| part["type"] != "image_url"))));
    after.answer("Switch to an image-capable model.").await;
    ended(&mut mux).await;
    let rows = history(&origin, "read-image-text").await;
    let result = image_result(&rows, "image-refused");
    assert_eq!(result["isError"], true);
    let row = rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result"
                && row["data"]["message"]["source"]["callId"] == "image-refused"
        })
        .unwrap();
    assert_eq!(
        row["data"]["error"],
        json!({"name":"ImageInputError","code":"MODEL_DOES_NOT_SUPPORT_IMAGES"})
    );
    assert!(!profile.path().join("attachments/v1/objects").exists());
    stop(child).await;
}
