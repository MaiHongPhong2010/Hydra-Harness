//! Real generic-provider requests measure prepared image bytes and persist occurrence budgets.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

fn provider(endpoint: &str, fields: Value) -> Value {
    let mut route = json!({"api":"openai-completions","baseURL":endpoint,
        "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":1_000_000}],
        "retryPolicy":{"mode":"normal","maxRetries":0}});
    route
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    route
}

fn configure(profile: &Path, route: &Value) {
    private_document(&profile.join("settings.yaml"),&json!({"llm-pi-ai":{"providers":{"fixture":route}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},"compaction-basic":{"auto":false}}).to_string());
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>pi-ai image budgets</title>",
    )
    .unwrap();
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    start_command(command).await
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"].clone()
}

async fn create(origin: &str, work: &Path, id: &str) {
    let workspace = request(origin, "workspace.create", json!({"path":work})).await;
    let created=request(origin, "session.create", json!({"sessionId":id,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"})).await;
    assert_eq!(created["agentPreset"], "standard");
}

async fn submit(origin: &str, id: &str, text: &str, data: &str, count: usize) {
    let mut input = prompt(id, text);
    input["content"].as_array_mut().unwrap().extend(
        (0..count).map(
            |_| json!({"type":"image","mediaType":"image/png","data":data,"name":"shared.png"}),
        ),
    );
    request(origin, "session.prompt", input).await;
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let page = request(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    page["events"]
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

fn images(call: &ModelCall) -> Vec<&str> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "image_url")
        .map(|part| part["image_url"]["url"].as_str().unwrap())
        .collect()
}

fn texts(call: &ModelCall) -> String {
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

fn image_messages(rows: &[Value]) -> Vec<&Value> {
    rows.iter()
        .filter(|row| {
            row["type"] == "user/message"
                && row["data"]["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["type"] == "image"))
        })
        .collect()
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

pub(super) fn expected_mapped_placeholder(profile: &Path, attachment: &Value) -> String {
    let id = attachment["attachmentId"].as_str().unwrap();
    let digest = id.strip_prefix("sha256:").unwrap();
    let path = normalized_fixture_image(profile, digest);
    assert!(path.extension().is_none());
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    let identity = attachment["name"]
        .as_str()
        .map_or_else(|| id.to_owned(), |name| format!("{} ({id})", json!(name)));
    let mime = attachment["mediaType"].as_str().unwrap();
    let extension = match mime {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/webp" => ".webp",
        "image/gif" => ".gif",
        other => panic!("Unexpected attachment MIME: {other}"),
    };
    format!("[image omitted to fit request image limits; {identity}. Normalized copy (read-only; may be resized or re-encoded): {} ({}x{}px, {mime}). Source dimensions, format, and byte size may differ. Copy to a writable path ending in {extension} before editing.]",json!(path.to_str().unwrap()),attachment["width"],attachment["height"])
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

fn snapshot(name: &str, actual: Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        actual, expected,
        "Actual pi-ai image budget transcript: {actual:#}"
    );
}

#[tokio::test]
async fn fifty_one_repeated_occurrences_offload_the_oldest_ten_once_and_replay_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &provider(&endpoint, json!({})));
    let (child, origin) = start(profile.path(), work.path()).await;
    let id = "pi-ai-count-budget";
    create(&origin, work.path(), id).await;
    let mut physical_counts = Vec::new();
    let mut first_url = None;
    let mut original_rows = Vec::new();
    for (turn, count) in [(1, 20), (2, 20), (3, 11)] {
        submit(&origin, id, &format!("Image group {turn}."), PNG, count).await;
        let call = next(&mut calls).await;
        let urls = images(&call);
        physical_counts.push(urls.len());
        if first_url.is_none() {
            first_url = Some(urls[0].to_owned());
        }
        assert!(urls.iter().all(|url| Some(*url) == first_url.as_deref()));
        let pending = history(&origin, id).await;
        if turn < 3 {
            assert!(offloads(&pending).is_empty());
        } else {
            let messages = image_messages(&pending);
            assert_eq!(messages.len(), 3);
            let decisions = offloads(&pending);
            assert_eq!(decisions.len(), 1);
            assert_eq!(
                decisions[0]["data"],
                json!({"targets":[{"seq":messages[0]["seq"],"imageIndexes":(0..10).collect::<Vec<_>>()}]})
            );
            let placeholder = expected_mapped_placeholder(profile.path(), &reference(messages[0]));
            assert_eq!(texts(&call).matches(&placeholder).count(), 10);
            assert_eq!(
                pending
                    .iter()
                    .filter(|row| row["type"] == "step/start")
                    .count(),
                3
            );
            assert!(!pending.iter().any(|row| row["type"] == "llm/retry"));
            original_rows = messages.into_iter().cloned().collect();
        }
        call.answer(&format!("Image group {turn} retained.")).await;
        ended(&origin, id, turn).await;
    }
    assert_eq!(physical_counts, [20, 40, 41]);
    let saved = history(&origin, id).await;
    let attachment = reference(&original_rows[0]);
    assert_eq!(
        attachment,
        json!({
            "attachmentId":"sha256:e68bb6828d842a6c845223b2966aef7c28134491c003f940020e17ee8b06391d",
            "bytes":44,"height":1,"mediaType":"image/webp","name":"shared.png","width":1,
        })
    );
    assert!(original_rows
        .iter()
        .flat_map(|row| row["data"]["content"].as_array().unwrap())
        .filter(|part| part["type"] == "image")
        .all(|part| part["attachment"] == attachment));
    readable(&origin, id, &attachment, NORMALIZED_PNG_WEBP).await;
    stop(child).await;
    let (child, origin) = start(profile.path(), work.path()).await;
    assert_eq!(history(&origin, id).await, saved);
    submit(&origin, id, "Continue the retained occurrence set.", PNG, 0).await;
    let replay = next(&mut calls).await;
    assert_eq!(images(&replay).len(), 41);
    assert!(images(&replay)
        .iter()
        .all(|url| Some(*url) == first_url.as_deref()));
    assert_eq!(
        texts(&replay)
            .matches(&expected_mapped_placeholder(profile.path(), &attachment))
            .count(),
        10
    );
    replay
        .answer("The oldest ten omissions survived restart.")
        .await;
    let rows = ended(&origin, id, 4).await;
    assert_eq!(offloads(&rows), offloads(&saved));
    assert_eq!(
        image_messages(&rows)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>(),
        original_rows
    );
    readable(&origin, id, &attachment, NORMALIZED_PNG_WEBP).await;
    stop(child).await;
    snapshot(
        "native-pi-ai-image-count.json",
        json!({"admittedGroups":[20,20,11],"physicalImageCounts":physical_counts,"distinctAttachments":1,
        "offloadEvents":1,"oldestIndexes":(0..10).collect::<Vec<_>>(),"countLimit":50,"countQuantum":10,"restartInlineImages":41,
        "restartPlaceholderCount":10,"mappedSourceDimensions":[1,1],"originalEventsUnchanged":true,"normalizedBytesReadable":true,"providerRetries":0}),
    );
}

fn large_png() -> Vec<u8> {
    let image = RgbImage::from_fn(16, 8, |x, y| {
        image::Rgb([(x * 15) as u8, (y * 30) as u8, 80])
    });
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[tokio::test]
async fn provider_budget_uses_exact_prepared_base64_bytes_and_shares_tool_result_occurrences() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut route = provider(
        &endpoint,
        json!({"requestImageBudgetCount":1,"requestImagePixelBudget":4,"requestImageMaxDimension":2,"requestImageMaxBytes":1024}),
    );
    configure(profile.path(), &route);
    let bytes = large_png();
    let data = STANDARD.encode(&bytes);
    fs::write(work.path().join("shared.png"), &bytes).unwrap();
    let (child, origin) = start(profile.path(), work.path()).await;
    let id = "pi-ai-byte-budget";
    create(&origin, work.path(), id).await;
    submit(&origin, id, "Measure one prepared image.", &data, 1).await;
    let first = next(&mut calls).await;
    let url = images(&first)[0].to_owned();
    let encoded = url.split_once(",").unwrap().1;
    let prepared = STANDARD.decode(encoded).unwrap();
    let decoded = image::load_from_memory(&prepared).unwrap();
    assert!(
        decoded.width() <= 2 && decoded.height() <= 2 && decoded.width() * decoded.height() <= 4
    );
    assert!(prepared.len() <= 1024);
    assert_ne!(prepared, bytes);
    assert_eq!(encoded.len(), prepared.len().div_ceil(3) * 4);
    first.answer("Measured the prepared image.").await;
    let before = ended(&origin, id, 1).await;
    assert!(offloads(&before).is_empty());
    let original = image_messages(&before)[0].clone();
    let attachment = reference(&original);
    route["maxRequestImageBytes"] = json!(encoded.len() * 2);
    request(
        &origin,
        "settings.update",
        json!({"ns":"llm-pi-ai","patch":{"providers":{"fixture":route}}}),
    )
    .await;
    submit(&origin, id, "Keep exactly two prepared images.", &data, 3).await;
    let bounded = next(&mut calls).await;
    assert_eq!(images(&bounded), [url.as_str(), url.as_str()]);
    assert_eq!(
        images(&bounded)
            .iter()
            .map(|value| value.split_once(',').unwrap().1.len())
            .sum::<usize>(),
        encoded.len() * 2
    );
    let pending = history(&origin, id).await;
    let source = image_messages(&pending)[1].clone();
    let decisions = offloads(&pending);
    assert_eq!(decisions.len(), 1);
    assert_eq!(
        decisions[0]["data"],
        json!({"targets":[{"seq":original["seq"],"imageIndexes":[0]},{"seq":source["seq"],"imageIndexes":[0]}]})
    );
    assert_eq!(
        texts(&bounded)
            .matches(&expected_mapped_placeholder(profile.path(), &attachment))
            .count(),
        2
    );
    bounded
        .answer("Two prepared image occurrences fit exactly.")
        .await;
    let saved = ended(&origin, id, 2).await;
    readable(&origin, id, &attachment, &data).await;
    stop(child).await;
    let (child, origin) = start(profile.path(), work.path()).await;
    assert_eq!(history(&origin, id).await, saved);
    submit(
        &origin,
        id,
        "Read shared.png with read_image under the same route budget.",
        &data,
        0,
    )
    .await;
    let resumed = next(&mut calls).await;
    assert_eq!(images(&resumed), [url.as_str(), url.as_str()]);
    assert!(
        resumed.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "read_image"),
        "read_image is absent: {}",
        resumed.payload["tools"]
    );
    mcp::tool_call(
        &resumed,
        "budget-image-read",
        "read_image",
        json!({"file_path":"shared.png"}),
    )
    .await;
    drop(resumed);
    let after_tool = next(&mut calls).await;
    assert_eq!(images(&after_tool), [url.as_str(), url.as_str()]);
    let pending = history(&origin, id).await;
    let tool = pending
        .iter()
        .find(|row| {
            row["type"] == "tool/result"
                && row["data"]["message"]["source"]["callId"] == "budget-image-read"
        })
        .unwrap();
    assert_eq!(
        tool["data"]["message"]["content"][0]["isError"], false,
        "read_image failed: {tool:#}"
    );
    assert_eq!(
        tool["data"]["message"]["content"][0]["content"][1]["attachment"],
        attachment
    );
    let decisions = offloads(&pending);
    assert_eq!(
        decisions.len(),
        2,
        "Unexpected offloads after read_image: {pending:#?}"
    );
    assert_eq!(
        decisions[1]["data"],
        json!({"targets":[{"seq":source["seq"],"imageIndexes":[1]}]})
    );
    assert!(after_tool.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["role"] == "tool"
            && row["tool_call_id"] == "budget-image-read"
            && row["content"]
                .as_str()
                .is_some_and(|text| text.contains("<type>image</type>"))));
    after_tool
        .answer("The tool image shares the occurrence budget.")
        .await;
    let rows = ended(&origin, id, 3).await;
    assert!(!rows.iter().any(|row| row["type"] == "llm/retry"));
    assert_eq!(image_messages(&rows), [&original, &source]);
    readable(&origin, id, &attachment, &data).await;
    stop(child).await;
    snapshot(
        "native-pi-ai-image-bytes.json",
        json!({"sourceDimensions":[16,8],"maximumRequestDimensions":[2,2],"maximumRequestPixels":4,"rawImageCap":1024,
        "budgetFrom":"twice the actual prepared base64 payload","retainedImages":2,"initialOffloadIndexes":[[0],[0]],"toolOffloadIndexes":[1],
        "offloadEvents":2,"mappedSourceDimensions":[16,8],"restartExact":true,"originalEventsUnchanged":true,"originalBytesReadable":true,"toolSharesBudget":true,"providerRetries":0}),
    );
}
