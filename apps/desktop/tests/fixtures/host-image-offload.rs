//! Exercise durable image omission through agent recovery, detached replay and summary recovery.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

const PROVIDER: &str = "deepseek-official";
const KEY: &str = "HYDRA_IMAGE_OFFLOAD_FIXTURE_KEY";

pub(super) fn expected_placeholder(reference: &Value) -> String {
    let id = reference["attachmentId"].as_str().unwrap();
    let identity = match reference["name"].as_str() {
        Some(name) => format!("{} ({id})", json!(name)),
        None => id.to_owned(),
    };
    format!("[image omitted to fit request image limits; {identity}. No local normalized image path is available; ask the user to attach it again if needed.]")
}

fn png(red: bool) -> Vec<u8> {
    let pixels = if red {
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

fn configure(profile: &Path, endpoint: &str, summary_only: bool) {
    let mut value = json!({"llm-deepseek":{"baseURL":endpoint.strip_suffix("/chat/completions").unwrap(),"apiKeyEnv":KEY,
        "models":[{"id":MODEL_ID,"inputModalities":["text","image"],"contextWindow":1_000_000}],
        "maxRequestImageBytes":1,"retryPolicy":{"mode":"normal","maxRetries":0}},
        "agent-default-model":{"provider":PROVIDER,"model":MODEL_ID},
        "compaction-basic":{"auto":false,"maxTokens":64,"compactionRetries":0,"retainTokens":0}});
    if summary_only {
        value["llm-pi-ai"] = json!({"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":1_000_000}],"retryPolicy":{"mode":"normal","maxRetries":0}}}});
        value["agent-default-model"] = json!({"provider":"fixture","model":MODEL_ID});
        value["compaction-basic"]["summarizationProvider"] = json!(PROVIDER);
        value["compaction-basic"]["summarizationModel"] = json!(MODEL_ID);
    }
    private_document(&profile.join("settings.yaml"), &value.to_string());
    private_document(
        &profile.join(".env"),
        &format!("{KEY}=fixture-image-offload-key\n"),
    );
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>Durable image offload</title>",
    )
    .unwrap();
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove(KEY)
        .env_remove("DEEPSEEK_BASE_URL");
    start_command(command).await
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await
}

async fn create(origin: &str, work: &Path, id: &str) {
    let opened = request(origin, "session.create", json!({"sessionId":id,"cwd":work})).await;
    assert_eq!(opened["ok"], true, "{opened}");
}

async fn submit(origin: &str, id: &str, text: &str, image: Option<(&[u8], &str)>) {
    let mut payload = prompt(id, text);
    if let Some((bytes, name)) = image {
        payload["content"].as_array_mut().unwrap().push(json!({"type":"image","mediaType":"image/png","data":STANDARD.encode(bytes),"name":name}));
    }
    let accepted = request(origin, "session.prompt", payload).await;
    assert_eq!(accepted["ok"], true, "{accepted}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let response = request(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}

async fn ended(origin: &str, id: &str, count: usize, kind: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == count {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], kind);
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn image_message<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|part| part["type"] == "image" && part["attachment"]["name"] == name)
                })
        })
        .unwrap()
}

fn reference(message: &Value) -> Value {
    message["data"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["type"] == "image")
        .unwrap()["attachment"]
        .clone()
}

fn offloads(rows: &[Value]) -> Vec<&Value> {
    rows.iter()
        .filter(|row| row["type"] == "image/offload")
        .collect()
}

fn texts(call: &ModelCall) -> String {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| {
            if let Some(text) = message["content"].as_str() {
                return vec![text.to_owned()];
            }
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part["text"].as_str().map(str::to_owned))
                .collect()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn inline_images(call: &ModelCall) -> Vec<String> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "image_url")
        .map(|part| part["image_url"]["url"].as_str().unwrap().to_owned())
        .collect()
}

fn omitted(call: &ModelCall, attachment: &Value) {
    assert!(inline_images(call).is_empty());
    assert_eq!(
        texts(call)
            .matches(&expected_placeholder(attachment))
            .count(),
        1
    );
}

async fn readable(origin: &str, id: &str, attachment: &Value, bytes: &[u8]) {
    let fetched = request(
        origin,
        "session.attachment",
        json!({"sessionId":id,"attachmentId":attachment["attachmentId"]}),
    )
    .await;
    assert_eq!(fetched["ok"], true, "{fetched}");
    assert_eq!(
        fetched["value"],
        json!({"attachment":attachment,"data":STANDARD.encode(bytes)})
    );
}

#[tokio::test]
async fn agent_image_offload_is_durable_same_step_and_survives_disabled_executor_restart_and_fork()
{
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let bytes = png(true);
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, false);
    let (child, origin) = start(profile.path(), assets.path()).await;
    let id = "image-offload-agent";
    create(&origin, assets.path(), id).await;
    submit(
        &origin,
        id,
        "Describe this image after applying the route budget.",
        Some((&bytes, "pixel.png")),
    )
    .await;
    let first = next(&mut calls).await;
    let before = history(&origin, id).await;
    let raw = image_message(&before, "pixel.png").clone();
    let attachment = reference(&raw);
    let decisions = offloads(&before);
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        decisions[0]["data"],
        json!({"targets":[{"seq":raw["seq"],"imageIndexes":[0]}]})
    );
    let physical_start = before
        .iter()
        .rev()
        .find(|row| row["type"] == "llm/call-start")
        .unwrap();
    assert!(decisions[0]["seq"].as_u64().unwrap() < physical_start["seq"].as_u64().unwrap());
    assert_eq!(physical_start["data"]["turn"], 1);
    assert_eq!(physical_start["data"]["step"], 1);
    assert_eq!(
        before
            .iter()
            .filter(|row| row["type"] == "step/start")
            .count(),
        1
    );
    assert!(!before.iter().any(|row| row["type"] == "llm/retry"));
    omitted(&first, &attachment);
    readable(&origin, id, &attachment, &bytes).await;
    first
        .answer("The old image was represented by its durable placeholder.")
        .await;
    ended(&origin, id, 1, "completed").await;
    submit(&origin, id, "Keep the earlier image omission.", None).await;
    let later = next(&mut calls).await;
    omitted(&later, &attachment);
    later.answer("The prior omission remains in force.").await;
    let saved = ended(&origin, id, 2, "completed").await;
    assert_eq!(image_message(&saved, "pixel.png"), &raw);
    assert_eq!(offloads(&saved), decisions);
    let updated = request(
        &origin,
        "settings.update",
        json!({"ns":"llm-deepseek","patch":{"maxRequestImageBytes":1_048_576}}),
    )
    .await;
    assert_eq!(updated["ok"], true, "{updated}");
    let disabled=request(&origin,"pluginInventory/setEnabled",json!({"args":{"request":{"entryId":"hydra-native:compaction-image-offload","enabled":false}}})).await;
    assert_eq!(disabled["ok"], true, "{disabled}");
    stop(child).await;

    let (child, origin) = start(profile.path(), assets.path()).await;
    let reopened = request(&origin, "session.create", json!({"sessionId":id})).await;
    assert_eq!(reopened["ok"], true, "{reopened}");
    assert_eq!(history(&origin, id).await, saved);
    readable(&origin, id, &attachment, &bytes).await;
    submit(
        &origin,
        id,
        "Continue after restart with a larger image budget.",
        None,
    )
    .await;
    let reopened = next(&mut calls).await;
    omitted(&reopened, &attachment);
    reopened
        .answer("The larger budget does not restore an offloaded occurrence.")
        .await;
    let source = ended(&origin, id, 3, "completed").await;
    let source_bytes = fs::read(transcript_path(profile.path(), id)).unwrap();
    let fork = request(&origin, "session.fork", json!({"sessionId":id})).await;
    assert_eq!(fork["ok"], true, "{fork}");
    let fork_id = fork["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        fs::read(transcript_path(profile.path(), id)).unwrap(),
        source_bytes
    );
    assert_eq!(
        offloads(&history(&origin, fork_id).await),
        offloads(&source)
    );
    readable(&origin, fork_id, &attachment, &bytes).await;
    submit(
        &origin,
        fork_id,
        "Continue the inherited image omission.",
        None,
    )
    .await;
    let fork_call = next(&mut calls).await;
    omitted(&fork_call, &attachment);
    fork_call
        .answer("The fork retains the same omitted occurrence.")
        .await;
    let fork_rows = ended(&origin, fork_id, 4, "completed").await;
    assert_eq!(offloads(&fork_rows).len(), 1);
    assert!(!fork_rows.iter().any(|row| row["type"] == "llm/retry"));

    let lowered = request(
        &origin,
        "settings.update",
        json!({"ns":"llm-deepseek","patch":{"maxRequestImageBytes":1}}),
    )
    .await;
    assert_eq!(lowered["ok"], true, "{lowered}");
    let refused_id = "image-offload-disabled";
    create(&origin, assets.path(), refused_id).await;
    submit(
        &origin,
        refused_id,
        "This unmarked image cannot be sent with recovery disabled.",
        Some((&bytes, "disabled.png")),
    )
    .await;
    let refused = ended(&origin, refused_id, 1, "error").await;
    assert!(offloads(&refused).is_empty());
    assert!(json!(refused)
        .to_string()
        .contains("IMAGE_OFFLOAD_REQUIRED"));
    assert!(
        calls.try_recv().is_err(),
        "Disabled recovery must not dispatch an oversized HTTP request"
    );
    stop(child).await;
    let observed = json!({"event":"image/offload","targets":[{"imageIndexes":[0]}],"logicalStep":1,"physicalRequests":4,"llmRetries":0,
        "placeholderTemplate":"[image omitted to fit request image limits; \"pixel.png\" (ATTACHMENT_ID). No local normalized image path is available; ask the user to attach it again if needed.]",
        "rawImageUnchanged":true,"sameOmissionAfterLaterTurn":true,"largerBudgetDoesNotRestore":true,"restartWithExecutorDisabled":true,"forkPreservesDecision":true,"originalBytesReadable":true,
        "disabledNewImage":{"physicalRequests":0,"decisions":0,"code":"IMAGE_OFFLOAD_REQUIRED"}});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-image-offload.json")).unwrap();
    assert_eq!(
        observed, expected,
        "Observed image offload transcript: {observed:#}"
    );
}

#[tokio::test]
async fn compaction_summary_offloads_only_its_span_and_keeps_the_newest_image_inline() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let old_bytes = png(true);
    let recent_bytes = png(false);
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, true);
    let (child, origin) = start(profile.path(), assets.path()).await;
    let id = "image-offload-summary";
    create(&origin, assets.path(), id).await;
    submit(
        &origin,
        id,
        &"OLD_IMAGE_CONTEXT ".repeat(500),
        Some((&old_bytes, "old.png")),
    )
    .await;
    let first = next(&mut calls).await;
    assert_eq!(
        inline_images(&first),
        [format!(
            "data:image/png;base64,{}",
            STANDARD.encode(&old_bytes)
        )]
    );
    first.answer("Established the old image context.").await;
    ended(&origin, id, 1, "completed").await;
    submit(
        &origin,
        id,
        "RECENT_IMAGE_STAYS",
        Some((&recent_bytes, "recent.png")),
    )
    .await;
    let held = next(&mut calls).await;
    assert_eq!(inline_images(&held).len(), 2);
    assert_eq!(
        request(&origin, "session.cancel", json!({"sessionId":id})).await["ok"],
        true
    );
    drop(held);
    let before = ended(&origin, id, 2, "aborted").await;
    assert!(offloads(&before).is_empty());
    let old = image_message(&before, "old.png").clone();
    let recent = image_message(&before, "recent.png").clone();
    let old_attachment = reference(&old);
    let recent_attachment = reference(&recent);
    let compact = tokio::spawn({
        let origin = origin.clone();
        async move {
            request(
                &origin,
                "commands/execute",
                json!({"args":{"agentId":id,"line":"/compact"}}),
            )
            .await
        }
    });
    let summary = next(&mut calls).await;
    omitted(&summary, &old_attachment);
    assert!(texts(&summary).contains("OLD_IMAGE_CONTEXT"));
    assert!(!texts(&summary).contains("RECENT_IMAGE_STAYS"));
    assert!(!summary
        .payload
        .to_string()
        .contains(recent_attachment["attachmentId"].as_str().unwrap()));
    assert_eq!(summary.payload["max_tokens"], 64);
    let pending = history(&origin, id).await;
    let selected = offloads(&pending);
    assert_eq!(selected.len(), 1);
    assert_eq!(
        selected[0]["data"],
        json!({"targets":[{"seq":old["seq"],"imageIndexes":[0]}]})
    );
    assert_eq!(
        pending
            .iter()
            .filter(|row| row["type"] == "compaction/start")
            .count(),
        1
    );
    summary.answer("Older image context retained.").await;
    let receipt = compact.await.unwrap();
    assert_eq!(receipt["value"]["result"]["kind"], "success", "{receipt}");
    let rows = history(&origin, id).await;
    let summary = rows
        .iter()
        .find(|row| row["type"] == "compaction/summary")
        .unwrap();
    assert!(summary["data"]["shadowedSeqs"]
        .as_array()
        .unwrap()
        .contains(&old["seq"]));
    assert!(!summary["data"]["shadowedSeqs"]
        .as_array()
        .unwrap()
        .contains(&recent["seq"]));
    assert_eq!(
        rows.iter()
            .filter(|row| row["type"] == "compaction/start")
            .count(),
        1
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["type"] == "compaction/end")
            .count(),
        1
    );
    assert!(!rows.iter().any(|row| row["type"] == "llm/retry"));
    assert_eq!(image_message(&rows, "old.png"), &old);
    assert_eq!(image_message(&rows, "recent.png"), &recent);
    readable(&origin, id, &old_attachment, &old_bytes).await;
    readable(&origin, id, &recent_attachment, &recent_bytes).await;
    submit(&origin, id, "Continue using the recent image.", None).await;
    let resumed = next(&mut calls).await;
    assert_eq!(
        inline_images(&resumed),
        [format!(
            "data:image/png;base64,{}",
            STANDARD.encode(&recent_bytes)
        )]
    );
    assert!(texts(&resumed).contains("Older image context retained."));
    assert!(!texts(&resumed).contains("OLD_IMAGE_CONTEXT"));
    resumed
        .answer("The recent image remains inline outside the compacted span.")
        .await;
    let saved = ended(&origin, id, 3, "completed").await;
    stop(child).await;
    let (child, origin) = start(profile.path(), assets.path()).await;
    assert_eq!(history(&origin, id).await, saved);
    readable(&origin, id, &old_attachment, &old_bytes).await;
    stop(child).await;
    let observed = json!({"physicalImageCounts":[1,2,0,1],"summaryPhysicalRequests":1,"summaryOffloadIndexes":[0],"targetsOnlySummarySpan":true,"newestImageNotSelected":true,
        "compactionBrackets":1,"llmRetries":0,"rawImagesUnchanged":true,"originalBytesReadable":true,"restartReplaysExactEvents":true});
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-image-offload-summary.json"
    ))
    .unwrap();
    assert_eq!(
        observed, expected,
        "Observed summary image offload transcript: {observed:#}"
    );
}
