//! Route image history to a text-only summarizer without changing the vision conversation.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat};
use std::io::Cursor;

const SUMMARY_MODEL: &str = "summary-text";
const SUMMARY: &str = "Preserve the original task and the recent image.";
const SHORT_REF: &str =
    "[image omitted because this model accepts text only; attachment sha256:e68bb682]";

fn recent_image() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(2, 1)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn configure(profile: &Path, endpoint: &str, pre_offload: bool) {
    let provider = if pre_offload {
        "deepseek-official"
    } else {
        "fixture"
    };
    let mut settings = json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":1000000},
                {"id":SUMMARY_MODEL,"input":["text"],"contextWindow":1000000}],
            "retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":provider,"model":MODEL_ID},
        "compaction-basic":{"auto":false,"retainTokens":128,"maxTokens":64,
            "summarizationProvider":"fixture","summarizationModel":SUMMARY_MODEL}
    });
    if pre_offload {
        settings["llm-deepseek"] = json!({"baseURL":endpoint,
            "apiKeyEnv":"HYDRA_COMPACTION_IMAGE_KEY","maxRequestImageBytes":1,
            "models":[{"id":MODEL_ID,"inputModalities":["text","image"],"contextWindow":1000000}],
            "retryPolicy":{"mode":"normal","maxRetries":0}});
        private_document(
            &profile.join(".env"),
            "HYDRA_COMPACTION_IMAGE_KEY=fixture-compaction-key\n",
        );
    }
    private_document(&profile.join("settings.yaml"), &settings.to_string());
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove("HYDRA_COMPACTION_IMAGE_KEY")
        .env_remove("DEEPSEEK_BASE_URL");
    start_command(command).await
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let value = rpc(
        origin,
        "session.history",
        "image-summary-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["value"]["hasMore"], false);
    history_events(&value)
}

async fn upload(origin: &str, session: &str, text: &str, data: &str, name: &str) {
    let mut payload = prompt(session, text);
    payload["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"image","mediaType":"image/png","data":data,"name":name}));
    let result = rpc(
        origin,
        "session.prompt",
        &format!("image-summary-{name}"),
        payload,
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}

fn images(call: &ModelCall) -> Vec<&str> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter_map(|part| part["image_url"]["url"].as_str())
        .collect()
}

fn offloads(events: &[Value]) -> usize {
    events
        .iter()
        .filter(|event| event["type"] == "image/offload")
        .count()
}

fn image_row<'a>(events: &'a [Value], name: &str) -> &'a Value {
    events
        .iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["content"].as_array().is_some_and(|parts| {
                    parts.iter().any(|part| part["attachment"]["name"] == name)
                })
        })
        .unwrap()
}

fn reference(row: &Value) -> &Value {
    &row["data"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["type"] == "image")
        .unwrap()["attachment"]
}

#[tokio::test]
async fn text_only_summary_uses_short_image_refs_and_preserves_vision_and_prior_offload_state() {
    let mut observed = Vec::new();
    for pre_offload in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        fs::write(
            assets.path().join("index.html"),
            "<title>Text-only image summary</title>",
        )
        .unwrap();
        let (endpoint, mut calls) = start_model_with_ids(&[MODEL_ID, SUMMARY_MODEL]).await;
        configure(profile.path(), &endpoint, pre_offload);
        let (child, origin) = start(profile.path(), assets.path()).await;
        let session = if pre_offload {
            "summary-offloaded-images"
        } else {
            "summary-retained-images"
        };
        let workspace = rpc(
            &origin,
            "workspace.create",
            "summary-workspace",
            json!({"path":work.path()}),
        )
        .await;
        assert_eq!(workspace["ok"], true, "{workspace}");
        let created = rpc(&origin,"session.create","summary-create",json!({"sessionId":session,"workspaceId":workspace["value"]["workspace"]["workspaceId"]})).await;
        assert_eq!(created["ok"], true, "{created}");
        let mut mux = socket(&origin, "events.mux").await;
        upload(
            &origin,
            session,
            &"OLD_IMAGE_CONTEXT ".repeat(800),
            PNG,
            "old.png",
        )
        .await;
        let first = next(&mut calls).await;
        assert_eq!(first.payload["model"], MODEL_ID);
        assert_eq!(images(&first).len(), usize::from(!pre_offload));
        first.answer("Old image recorded.").await;
        ended(&mut mux).await;
        let recent = STANDARD.encode(recent_image());
        let recent_url = format!("data:image/png;base64,{recent}");
        upload(
            &origin,
            session,
            &"RECENT_IMAGE_CONTEXT ".repeat(50),
            &recent,
            "recent.png",
        )
        .await;
        let second = next(&mut calls).await;
        if pre_offload {
            assert!(images(&second).is_empty());
        } else {
            assert!(images(&second).contains(&recent_url.as_str()));
        }
        second.finish().await;
        ended(&mut mux).await;
        let before = history(&origin, session).await;
        assert_eq!(
            before
                .iter()
                .filter(|row| row["type"] == "assistant/message")
                .count(),
            1
        );
        let failed_turn = before
            .iter()
            .rev()
            .find(|row| row["type"] == "turn/end")
            .unwrap();
        assert_eq!(failed_turn["data"]["reason"]["kind"], "error");
        assert_eq!(
            failed_turn["data"]["reason"]["error"]["code"],
            "EMPTY_RESPONSE"
        );
        let old_row = image_row(&before, "old.png").clone();
        let recent_row = image_row(&before, "recent.png").clone();
        assert_eq!(offloads(&before), if pre_offload { 2 } else { 0 });
        let request = tokio::spawn({
            let origin = origin.clone();
            async move {
                rpc(
                    &origin,
                    "commands/execute",
                    "text-only-summary",
                    json!({"args":{"agentId":session,"line":"/compact"}}),
                )
                .await
            }
        });
        let summary = next(&mut calls).await;
        assert_eq!(summary.payload["model"], SUMMARY_MODEL);
        assert_eq!(summary.payload["max_tokens"], 64);
        assert!(images(&summary).is_empty());
        let summary_wire = summary.payload.to_string();
        assert_eq!(summary_wire.matches(SHORT_REF).count(), 1, "{summary_wire}");
        assert!(!summary_wire.contains(reference(&old_row)["attachmentId"].as_str().unwrap()));
        assert!(!summary_wire.contains("data:image/"));
        assert!(!summary_wire.contains(PNG));
        assert!(!summary_wire.contains(NORMALIZED_PNG_WEBP));
        assert!(!summary_wire.contains(&recent));
        assert!(!summary_wire.contains("[image omitted to fit request image limits;"));
        summary.answer(SUMMARY).await;
        let receipt = request.await.unwrap();
        assert_eq!(receipt["value"]["result"]["kind"], "success", "{receipt}");
        let compacted = history(&origin, session).await;
        assert_eq!(offloads(&compacted), offloads(&before));
        assert!(compacted.contains(&old_row) && compacted.contains(&recent_row));
        let saved = compacted
            .iter()
            .find(|row| row["type"] == "compaction/summary")
            .unwrap();
        assert_eq!(saved["data"]["provider"], "fixture");
        assert_eq!(saved["data"]["model"], SUMMARY_MODEL);
        assert_eq!(saved["data"]["imageProjection"], "text-only-v1");
        let shadowed = saved["data"]["shadowedSeqs"].as_array().unwrap();
        assert!(shadowed.contains(&old_row["seq"]));
        assert!(!shadowed.contains(&recent_row["seq"]));
        assert_eq!(
            rpc(
                &origin,
                "session.prompt",
                "summary-followup",
                prompt(session, "Continue with the retained recent image.")
            )
            .await["ok"],
            true
        );
        let resumed = next(&mut calls).await;
        assert_eq!(resumed.payload["model"], MODEL_ID);
        assert!(resumed.payload.to_string().contains(SUMMARY));
        assert!(!resumed.payload.to_string().contains("OLD_IMAGE_CONTEXT"));
        if pre_offload {
            assert!(images(&resumed).is_empty());
        } else {
            assert_eq!(images(&resumed), vec![recent_url.as_str()]);
        }
        resumed.answer("Continued with the retained state.").await;
        ended(&mut mux).await;
        let saved_history = history(&origin, session).await;
        assert_eq!(offloads(&saved_history), offloads(&before));
        stop(child).await;
        let (child, origin) = start(profile.path(), assets.path()).await;
        assert_eq!(history(&origin, session).await, saved_history);
        for (row, data) in [
            (&old_row, NORMALIZED_PNG_WEBP),
            (&recent_row, recent.as_str()),
        ] {
            let attachment = reference(row);
            let fetched = rpc(
                &origin,
                "session.attachment",
                &format!("summary-source-{}", attachment["name"].as_str().unwrap()),
                json!({"sessionId":session,"attachmentId":attachment["attachmentId"]}),
            )
            .await;
            assert_eq!(
                fetched["value"],
                json!({"attachment":attachment,"data":data})
            );
        }
        observed.push(
            json!({"case":if pre_offload {"already-offloaded"} else {"vision-retained"},
            "summaryModel":SUMMARY_MODEL,"summaryImageRef":SHORT_REF,"summaryWireImages":0,
            "offloadsBefore":offloads(&before),"offloadsAfter":offloads(&saved_history),
            "oldSourceShadowed":true,"recentSourceRetained":true,"sourceRowsUnchanged":true,
            "retainedImageWire":if pre_offload {"previously-offloaded"} else {"exact-original"},
            "attachmentBytesUnchanged":true,"historyUnchangedAfterRestart":true}),
        );
        stop(child).await;
    }
    assert_eq!(
        json!(observed),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-compaction-images.json"))
            .unwrap()
    );
}
