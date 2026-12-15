//! Compact real visual input using DeepSeek prices without changing structural replay claims.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use std::io::Cursor;

const SUMMARY_MODEL: &str = "route-summary";
const VISUAL_TOKENS: u64 = 994;
const RETAIN: u64 = 200;
const TRIGGER: &str = "Continue after route-priced compaction.";

fn visual(alternate: bool) -> Vec<u8> {
    let image = RgbImage::from_fn(2000, 2000, |x, _| {
        if x < 1000 {
            Rgb(if alternate { [0, 255, 0] } else { [255, 0, 0] })
        } else {
            Rgb([0, 0, 255])
        }
    });
    let mut output = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut output, ImageFormat::Png)
        .unwrap();
    output.into_inner()
}

fn settings(endpoint: &str) -> Value {
    json!({"llm-deepseek":{"baseURL":endpoint,"apiKeyEnv":"HYDRA_ROUTE_IMAGE_KEY",
        "models":[{"id":MODEL_ID,"inputModalities":["text","image"],"contextWindow":1000000}],
        "retryPolicy":{"mode":"normal","maxRetries":0}},
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":SUMMARY_MODEL,"input":["text"],"contextWindow":1000000}],
            "retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"deepseek-official","model":MODEL_ID},
        "compaction-basic":{"auto":false,"maxTokens":1024,"retainTokens":RETAIN,"compactionRetries":0,
            "summarizationProvider":"fixture","summarizationModel":SUMMARY_MODEL}})
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove("HYDRA_ROUTE_IMAGE_KEY")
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
    let response = rpc(
        origin,
        "session.history",
        "route-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    history_events(&response)
}

async fn upload(origin: &str, session: &str, name: &str, bytes: &[u8]) {
    let mut input = prompt(session, "Remember this visual image.");
    input["content"].as_array_mut().unwrap().push(
        json!({"type":"image","mediaType":"image/png","data":STANDARD.encode(bytes),"name":name}),
    );
    let response = rpc(origin, "session.prompt", name, input).await;
    assert_eq!(response["ok"], true, "{response}");
}

fn image_row<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["content"].as_array().is_some_and(|content| {
                    content
                        .iter()
                        .any(|block| block["attachment"]["name"] == name)
                })
        })
        .unwrap()
}

fn attachment(row: &Value) -> &Value {
    &row["data"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "image")
        .unwrap()["attachment"]
}

fn images(call: &ModelCall) -> Vec<Vec<u8>> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|block| block["type"] == "image_url")
        .map(|block| {
            STANDARD
                .decode(
                    block["image_url"]["url"]
                        .as_str()
                        .unwrap()
                        .split_once(";base64,")
                        .unwrap()
                        .1,
                )
                .unwrap()
        })
        .collect()
}

fn chars(text: &str) -> u64 {
    (text.encode_utf16().count() as u64).div_ceil(4)
}

fn structural_message(message: &Value) -> u64 {
    4 + message["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| {
            4 + match block["type"].as_str().unwrap() {
                "text" | "reasoning" => chars(block["text"].as_str().unwrap()),
                "image" => chars(&block.to_string()),
                other => panic!("unexpected route-pricing fixture block {other}"),
            }
        })
        .sum::<u64>()
}

fn structural_row(row: &Value) -> u64 {
    match row["type"].as_str().unwrap() {
        "user/message" => structural_message(&row["data"]),
        "assistant/message" => structural_message(&row["data"]["message"]),
        other => panic!("unexpected compacted fixture node {other}"),
    }
}

fn structural_header(rows: &[Value]) -> u64 {
    let header = &rows
        .iter()
        .rev()
        .find(|row| row["type"] == "request/header")
        .unwrap()["data"]["header"];
    let system = header["system"]
        .as_str()
        .map_or(0, |value| chars(value) + 4);
    system
        + header["tools"]
            .as_array()
            .filter(|tools| !tools.is_empty())
            .map_or(0, |_| chars(&header["tools"].to_string()) + 4)
}

#[tokio::test]
async fn deepseek_visual_prices_drive_manual_shrink_and_automatic_threshold_retention_without_rewriting_claims(
) {
    let old_bytes = visual(false);
    let recent_bytes = visual(true);
    let checkpoint = "ROUTE_PRICED_CHECKPOINT ".repeat(100);
    let mut observed = Vec::new();
    for automatic in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        fs::write(
            assets.path().join("index.html"),
            "<title>Visual route compaction</title>",
        )
        .unwrap();
        let (endpoint, mut calls) = start_model_with_ids(&[MODEL_ID, SUMMARY_MODEL]).await;
        let mut config = settings(&endpoint);
        private_document(&profile.path().join("settings.yaml"), &config.to_string());
        private_document(
            &profile.path().join(".env"),
            "HYDRA_ROUTE_IMAGE_KEY=fixture-route-key\n",
        );
        let (child, origin) = start(profile.path(), assets.path()).await;
        let session = if automatic {
            "route-auto-image"
        } else {
            "route-manual-image"
        };
        let created = rpc(
            &origin,
            "session.create",
            "route-create",
            json!({"sessionId":session,"cwd":assets.path()}),
        )
        .await;
        assert_eq!(created["ok"], true, "{created}");
        let mut mux = socket(&origin, "events.mux").await;
        upload(&origin, session, "old-visual.png", &old_bytes).await;
        let first = next(&mut calls).await;
        assert_eq!(first.payload["model"], MODEL_ID);
        assert_eq!(images(&first), vec![old_bytes.clone()]);
        let raster = image::load_from_memory(&old_bytes).unwrap().to_rgb8();
        assert_eq!(raster.dimensions(), (2000, 2000));
        assert_ne!(raster.get_pixel(10, 10), raster.get_pixel(1990, 10));
        // No usage sample is supplied: the native route must price the image itself.
        first.answer("Recorded the visual image.").await;
        ended(&mut mux).await;
        if automatic {
            upload(&origin, session, "recent-visual.png", &recent_bytes).await;
            let second = next(&mut calls).await;
            assert_eq!(
                images(&second),
                vec![old_bytes.clone(), recent_bytes.clone()]
            );
            second.answer("Recorded the recent visual image.").await;
        } else {
            assert_eq!(
                rpc(
                    &origin,
                    "session.prompt",
                    "route-latest-user",
                    prompt(session, "Keep this newest text node.")
                )
                .await["ok"],
                true
            );
            next(&mut calls).await.finish().await;
        }
        ended(&mut mux).await;
        let before = history(&origin, session).await;
        let old = image_row(&before, "old-visual.png").clone();
        let old_reference = attachment(&old).clone();
        assert_eq!(old_reference["width"], 2000);
        assert_eq!(old_reference["height"], 2000);
        let mut active_child = child;
        let mut active_origin = origin;
        let mut summary_request = None;
        let mut threshold = None;
        if automatic {
            let recent = image_row(&before, "recent-visual.png");
            let surface: u64 = before
                .iter()
                .filter(|row| {
                    matches!(
                        row["type"].as_str(),
                        Some("user/message" | "assistant/message")
                    )
                })
                .map(structural_row)
                .sum();
            let incoming = structural_message(&json!({"content":[{"type":"text","text":TRIGGER}]}));
            let suffix: u64 = before
                .iter()
                .filter(|row| {
                    row["seq"].as_u64().unwrap() >= recent["seq"].as_u64().unwrap()
                        && matches!(
                            row["type"].as_str(),
                            Some("user/message" | "assistant/message")
                        )
                })
                .map(structural_row)
                .sum::<u64>()
                + incoming;
            assert!(
                suffix < RETAIN,
                "fixture suffix structurally costs {suffix}"
            );
            let header = structural_header(&before);
            let cutoff = header + 1800;
            assert!(header + surface + incoming < cutoff);
            assert!(
                header
                    + surface
                    + incoming
                    + 2 * (VISUAL_TOKENS - structural_message(&old["data"]))
                    > cutoff
            );
            threshold = Some(cutoff);
            config["compaction-basic"]["auto"] = json!(true);
            config["compaction-basic"]["thresholdRatio"] = json!(cutoff as f64 / 1_000_000.0);
            stop(active_child).await;
            private_document(&profile.path().join("settings.yaml"), &config.to_string());
            let (child, origin) = start(profile.path(), assets.path()).await;
            active_child = child;
            active_origin = origin;
            assert_eq!(history(&active_origin, session).await, before);
            mux = socket(&active_origin, "events.mux").await;
            assert_eq!(
                rpc(
                    &active_origin,
                    "session.prompt",
                    "route-auto-trigger",
                    prompt(session, TRIGGER)
                )
                .await["ok"],
                true
            );
        } else {
            summary_request = Some(tokio::spawn({
                let origin = active_origin.clone();
                async move {
                    rpc(
                        &origin,
                        "commands/execute",
                        "route-manual-compact",
                        json!({"args":{"agentId":session,"line":"/compact"}}),
                    )
                    .await
                }
            }));
        }
        let summary = next(&mut calls).await;
        assert_eq!(
            summary.payload["model"], SUMMARY_MODEL,
            "compaction must precede the next vision call"
        );
        assert_eq!(summary.payload["max_tokens"], 1024);
        assert!(images(&summary).is_empty());
        let digest = old_reference["attachmentId"]
            .as_str()
            .unwrap()
            .strip_prefix("sha256:")
            .unwrap();
        let short = format!(
            "[image omitted because this model accepts text only; attachment sha256:{}]",
            &digest[..8]
        );
        assert_eq!(summary.payload.to_string().matches(&short).count(), 1);
        summary.answer(&checkpoint).await;
        if let Some(request) = summary_request {
            let receipt = request.await.unwrap();
            assert_eq!(receipt["value"]["result"]["kind"], "success", "{receipt}");
            assert_eq!(
                rpc(
                    &active_origin,
                    "session.prompt",
                    "route-after-manual",
                    prompt(session, TRIGGER)
                )
                .await["ok"],
                true
            );
        }
        let resumed = next(&mut calls).await;
        assert_eq!(resumed.payload["model"], MODEL_ID);
        assert!(resumed
            .payload
            .to_string()
            .contains("ROUTE_PRICED_CHECKPOINT"));
        assert_eq!(
            images(&resumed),
            if automatic {
                vec![recent_bytes.clone()]
            } else {
                vec![]
            }
        );
        resumed.answer("Resumed after visual compaction.").await;
        ended(&mut mux).await;
        let after = history(&active_origin, session).await;
        let summaries = after
            .iter()
            .filter(|row| row["type"] == "compaction/summary")
            .collect::<Vec<_>>();
        assert_eq!(summaries.len(), 1);
        let saved = summaries[0];
        let seqs = saved["data"]["shadowedSeqs"].as_array().unwrap();
        assert!(seqs.contains(&old["seq"]));
        let structural: u64 = seqs
            .iter()
            .map(|seq| structural_row(after.iter().find(|row| row["seq"] == *seq).unwrap()))
            .sum();
        assert_eq!(saved["data"]["shadowedTokenCount"], structural);
        let replacement = after
            .iter()
            .find(|row| {
                row["type"] == "user/message"
                    && row["sourceEventSeqs"]
                        .as_array()
                        .is_some_and(|sources| sources.contains(&saved["seq"]))
            })
            .unwrap();
        let checkpoint_tokens = structural_message(&replacement["data"]);
        assert!(
            structural < checkpoint_tokens,
            "checkpoint {checkpoint_tokens} must exceed structural claim {structural}"
        );
        assert!(checkpoint_tokens < VISUAL_TOKENS);
        if let Some(cutoff) = threshold {
            let recent = image_row(&before, "recent-visual.png");
            assert!(!seqs.contains(&recent["seq"]));
            assert!(structural_header(&before) + checkpoint_tokens + VISUAL_TOKENS + 100 < cutoff);
        }
        assert!(after.contains(&old));
        assert!(!after.iter().any(|row| row["type"] == "image/offload"));
        stop(active_child).await;
        let (child, origin) = start(profile.path(), assets.path()).await;
        assert_eq!(history(&origin, session).await, after);
        assert_eq!(
            rpc(
                &origin,
                "session.attachment",
                "route-source-image",
                json!({"sessionId":session,"attachmentId":old_reference["attachmentId"]})
            )
            .await["value"],
            json!({"attachment":old_reference,"data":STANDARD.encode(&old_bytes)})
        );
        observed.push(json!({"case":if automatic {"automatic"} else {"manual"},"visualDimensions":[2000,2000],"visualTokens":VISUAL_TOKENS,
            "summaryModel":SUMMARY_MODEL,"checkpointAboveStructuralClaim":true,"checkpointBelowVisualPrice":true,
            "structuralClaimPreserved":true,"sourceBytesUnchanged":true,"noImageOffload":true,"restartUnchanged":true,
            "pricedThreshold":automatic,"pricedRetention":automatic,"retainedVisionImages":usize::from(automatic)}));
        stop(child).await;
    }
    assert_eq!(
        json!(observed),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-route-compaction.json"))
            .unwrap()
    );
}
