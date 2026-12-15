//! Generic Anthropic and Responses retain prepared images inside real native tool results.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"].clone()
}

async fn start(profile: &Path, work: &Path) -> (Child, String) {
    fs::write(work.join("index.html"), "<title>Nested tool images</title>").unwrap();
    let mut command = host_command(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    start_command(command).await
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

async fn idle(origin: &str, id: &str, count: usize) -> Vec<Value> {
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

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn anthropic_begin(call: &ModelCall) {
    call.event(json!({"type":"message_start","message":{"id":"msg_image","type":"message","role":"assistant","content":[],"stop_reason":null}})).await;
}

async fn anthropic_end(call: &ModelCall, reason: &str) {
    call.event(
        json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":7}}),
    )
    .await;
    call.event(json!({"type":"message_stop"})).await;
}

async fn response_item(call: &ModelCall, item: &Value) {
    let mut initial = item.clone();
    initial["status"] = json!("in_progress");
    if item["type"] == "function_call" {
        initial["arguments"] = json!("");
    } else {
        initial["content"] = json!([]);
    }
    call.event(json!({"type":"response.output_item.added","output_index":0,"item":initial}))
        .await;
    if item["type"] == "function_call" {
        call.event(json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":item["id"],"delta":item["arguments"]})).await;
    } else {
        call.event(json!({"type":"response.output_text.delta","output_index":0,"item_id":item["id"],"content_index":0,"delta":item["content"][0]["text"]})).await;
    }
    call.event(json!({"type":"response.output_item.done","output_index":0,"item":item}))
        .await;
    call.event(
        json!({"type":"response.completed","response":{"status":"completed","output":[item]}}),
    )
    .await;
}

async fn invoke(call: ModelCall, anthropic: bool) {
    if anthropic {
        anthropic_begin(&call).await;
        call.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_image","name":"read_image","input":{}}})).await;
        call.event(json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"file_path\":\"pixel.png\"}"}})).await;
        call.event(json!({"type":"content_block_stop","index":0}))
            .await;
        anthropic_end(&call, "tool_use").await;
    } else {
        response_item(&call,&json!({"id":"fc_image","type":"function_call","status":"completed","call_id":"call_image","name":"read_image","arguments":"{\"file_path\":\"pixel.png\"}"})).await;
    }
}

async fn answer(call: ModelCall, anthropic: bool, text: &str) {
    if anthropic {
        anthropic_begin(&call).await;
        call.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})).await;
        call.event(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}})).await;
        call.event(json!({"type":"content_block_stop","index":0}))
            .await;
        anthropic_end(&call, "end_turn").await;
    } else {
        response_item(&call,&json!({"id":"msg_image","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":text,"annotations":[]}]})).await;
    }
}

fn nested(call: &ModelCall, anthropic: bool) -> Value {
    if anthropic {
        let results: Vec<_> = call.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .filter(|block| block["type"] == "tool_result" && block["tool_use_id"] == "call_image")
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["is_error"], false);
        results[0]["content"].clone()
    } else {
        let results: Vec<_> = call.payload["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| {
                item["type"] == "function_call_output" && item["call_id"] == "call_image"
            })
            .collect();
        assert_eq!(results.len(), 1);
        results[0]["output"].clone()
    }
}

fn validate(blocks: &Value, anthropic: bool) -> Vec<&str> {
    let blocks = blocks.as_array().unwrap();
    let kinds = blocks
        .iter()
        .map(|block| block["type"].as_str().unwrap())
        .collect::<Vec<_>>();
    if anthropic {
        assert_eq!(kinds, ["text", "text", "image"]);
    } else {
        assert_eq!(kinds, ["input_text", "input_image"]);
    }
    let text = blocks[0]["text"].as_str().unwrap();
    assert!(text.contains("pixel.png</path>\n<type>image</type>"));
    let (mime, data) = if anthropic {
        assert_eq!(blocks[2]["source"]["type"], "base64");
        assert!(!blocks[1]["text"].as_str().unwrap().is_empty());
        (
            blocks[2]["source"]["media_type"].as_str().unwrap(),
            blocks[2]["source"]["data"].as_str().unwrap(),
        )
    } else {
        assert_eq!(blocks[1]["detail"], "auto");
        blocks[1]["image_url"]
            .as_str()
            .unwrap()
            .strip_prefix("data:")
            .unwrap()
            .split_once(";base64,")
            .unwrap()
    };
    let bytes = STANDARD.decode(data).unwrap();
    assert_eq!(data.len(), bytes.len().div_ceil(3) * 4);
    assert!(bytes.len() <= 1024);
    let format = image::guess_format(&bytes).unwrap();
    assert_eq!(
        mime,
        match format {
            ImageFormat::Jpeg => "image/jpeg",
            ImageFormat::WebP => "image/webp",
            ImageFormat::Png => "image/png",
            other => panic!("Unexpected image format: {other:?}"),
        }
    );
    let image = image::load_from_memory(&bytes).unwrap();
    assert!(image.width() <= 2 && image.height() <= 2 && image.width() * image.height() <= 4);
    kinds
}

#[tokio::test]
async fn configured_anthropic_and_responses_embed_prepared_read_image_results_and_replay_after_restart(
) {
    let mut observed = Vec::new();
    for anthropic in [true, false] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (api, path) = if anthropic {
            ("anthropic-messages", "/v1/messages")
        } else {
            ("openai-responses", "/v1/responses")
        };
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], path).await;
        private_document(&profile.path().join("settings.yaml"),&json!({"llm-pi-ai":{"providers":{"fixture":{"api":api,"baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":["text","image"],"maxTokens":256,"contextWindow":1_000_000}],"retryPolicy":{"mode":"normal","maxRetries":0},
            "requestImageBudgetCount":1,"requestImagePixelBudget":4,"requestImageMaxDimension":2,"requestImageMaxBytes":1024}}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID},"compaction-basic":{"auto":false}}).to_string());
        let image = RgbImage::from_fn(16, 8, |x, y| {
            image::Rgb([(x * 15) as u8, (y * 30) as u8, 80])
        });
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image)
            .write_to(&mut encoded, ImageFormat::Png)
            .unwrap();
        let bytes = encoded.into_inner();
        fs::write(work.path().join("pixel.png"), &bytes).unwrap();
        let (child, origin) = start(profile.path(), work.path()).await;
        let id = "nested-image";
        let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
        let created=request(
            &origin,
            "session.create",
            json!({"sessionId":id,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"}),
        )
        .await;
        assert_eq!(created["agentPreset"], "standard");
        request(
            &origin,
            "session.prompt",
            prompt(id, "Inspect pixel.png using read_image."),
        )
        .await;
        let initial = next(&mut calls).await;
        assert!(
            initial.payload["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "read_image"),
            "read_image is absent: {}",
            initial.payload["tools"]
        );
        invoke(initial, anthropic).await;
        let first = next(&mut calls).await;
        let pending = history(&origin, id).await;
        let result = pending
            .iter()
            .find(|row| {
                row["type"] == "tool/result"
                    && row["data"]["message"]["source"]["callId"] == "call_image"
            })
            .unwrap();
        assert_eq!(
            result["data"]["message"]["content"][0]["isError"], false,
            "read_image failed: {result:#}"
        );
        let first_nested = nested(&first, anthropic);
        let kinds = validate(&first_nested, anthropic)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let rows = history(&origin, id).await;
        let tool = rows
            .iter()
            .find(|row| {
                row["type"] == "tool/result"
                    && row["data"]["message"]["source"]["callId"] == "call_image"
            })
            .unwrap()
            .clone();
        let attachment = tool["data"]["message"]["content"][0]["content"][1]["attachment"].clone();
        assert_eq!(attachment["width"], 16);
        assert_eq!(attachment["height"], 8);
        let data = STANDARD.encode(&bytes);
        assert_eq!(
            request(
                &origin,
                "session.attachment",
                json!({"sessionId":id,"attachmentId":attachment["attachmentId"]})
            )
            .await,
            json!({"attachment":attachment,"data":data})
        );
        fs::remove_file(work.path().join("pixel.png")).unwrap();
        answer(first, anthropic, "Prepared tool image inspected.").await;
        let saved = idle(&origin, id, 1).await;
        stop(child).await;
        let (child, origin) = start(profile.path(), work.path()).await;
        assert_eq!(history(&origin, id).await, saved);
        request(
            &origin,
            "session.prompt",
            prompt(id, "Recall the saved image after restart."),
        )
        .await;
        let replay = next(&mut calls).await;
        assert_eq!(nested(&replay, anthropic), first_nested);
        answer(replay, anthropic, "Saved image replayed.").await;
        let rows = idle(&origin, id, 2).await;
        assert_eq!(
            rows.iter()
                .find(|row| row["type"] == "tool/result")
                .unwrap(),
            &tool
        );
        assert!(!rows
            .iter()
            .any(|row| row["type"] == "image/offload" || row["type"] == "llm/retry"));
        assert_eq!(
            request(
                &origin,
                "session.attachment",
                json!({"sessionId":id,"attachmentId":attachment["attachmentId"]})
            )
            .await,
            json!({"attachment":attachment,"data":data})
        );
        stop(child).await;
        observed.push(json!({"api":api,"nestedTypes":kinds,"sourceDimensions":[16,8],"requestMaxDimension":2,"requestMaxPixels":4,"requestRawBytesCap":1024,
            "modelCalls":3,"restartNestedExact":true,"sourceRemoved":true,"durableToolUnchanged":true,"sourceAttachmentBytesExact":true,"providerRetries":0,"finalText":"Saved image replayed."}));
    }
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-pi-ai-tool-images.json")).unwrap();
    assert_eq!(
        json!(observed),
        expected,
        "Actual nested provider tool images: {observed:#?}"
    );
}
