//! Admit raw streamed images through the same receipt carrier as ordinary files.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TEXT_MODEL: &str = "upload-text-only";
const MIXED: &str = "Compare the staged image with the following inline image.";

fn rgb_png(pixels: [u8; 6]) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(RgbImage::from_raw(2, 1, pixels.to_vec()).unwrap())
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn image_ref(bytes: &[u8], name: &str, width: u32) -> Value {
    json!({"attachmentId":format!("sha256:{}",digest(bytes)),"name":name,"mediaType":"image/png",
        "bytes":bytes.len(),"width":width,"height":1})
}

async fn start(profile: &Path, work: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        work.join("index.html"),
        "<title>Raw image upload receipts</title>",
    )
    .unwrap();
    private_document(&profile.join("settings.yaml"), &json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":1000000},
                {"id":TEXT_MODEL,"input":["text"],"contextWindow":1000000}],
            "retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},"compaction-basic":{"auto":false}
    }).to_string());
    let mut command = host_command(profile, work, "unused");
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

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
}

fn url(origin: &str, session: &str, name: &str, mime: &str) -> reqwest::Url {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/session/uploadFileBinary")).unwrap();
    url.query_pairs_mut()
        .append_pair("sessionId", session)
        .append_pair("name", name)
        .append_pair("mediaType", mime);
    url
}

async fn uploaded(origin: &str, session: &str, name: &str, mime: &str, bytes: &[u8]) -> Value {
    let response = client()
        .post(url(origin, session, name, mime))
        .header("Origin", origin)
        .header("Content-Type", "application/octet-stream")
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.json::<Value>().await.unwrap()
}

async fn chunked_png(origin: &str, session: &str, bytes: &[u8]) -> Value {
    let url = url(origin, session, "staged.png", "image/png");
    let address = origin.strip_prefix("http://").unwrap();
    let mut socket = TcpStream::connect(address).await.unwrap();
    let path = format!("{}?{}", url.path(), url.query().unwrap());
    socket.write_all(format!("POST {path} HTTP/1.1\r\nHost: {address}\r\nOrigin: {origin}\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    for piece in bytes.chunks(7) {
        socket
            .write_all(format!("{:x}\r\n", piece.len()).as_bytes())
            .await
            .unwrap();
        socket.write_all(piece).await.unwrap();
        socket.write_all(b"\r\n").await.unwrap();
    }
    socket.write_all(b"0\r\n\r\n").await.unwrap();
    let mut response = Vec::new();
    timeout(WAIT, socket.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let end = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap()
        + 4;
    let header = std::str::from_utf8(&response[..end]).unwrap();
    assert!(header.starts_with("HTTP/1.1 200"), "{header}");
    let body = &response[end..];
    let decoded;
    let body = if header
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut remaining = body;
        let mut output = Vec::new();
        loop {
            let line = remaining
                .windows(2)
                .position(|bytes| bytes == b"\r\n")
                .unwrap();
            let size = usize::from_str_radix(
                std::str::from_utf8(&remaining[..line])
                    .unwrap()
                    .split(';')
                    .next()
                    .unwrap(),
                16,
            )
            .unwrap();
            remaining = &remaining[line + 2..];
            if size == 0 {
                break;
            }
            output.extend_from_slice(&remaining[..size]);
            assert_eq!(&remaining[size..size + 2], b"\r\n");
            remaining = &remaining[size + 2..];
        }
        decoded = output;
        decoded.as_slice()
    } else {
        body
    };
    let result: Value = serde_json::from_slice(body).unwrap();
    assert_eq!(result["ok"], true, "{result}");
    result["value"].clone()
}

fn reason(result: &Value, expected: &str) {
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["code"], "attachment-error", "{result}");
    assert_eq!(result["error"]["details"]["reason"], expected, "{result}");
    assert!(
        result.get("value").is_none(),
        "refused uploads issue no receipt"
    );
}

fn staged(session: &str, text: &str, receipt: &Value) -> Value {
    let mut input = prompt(session, text);
    input["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"file","receiptId":receipt["receiptId"]}));
    input
}

async fn refused_prompt(origin: &str, session: &str, receipt: &Value, expected: &str) {
    let response = rpc(
        origin,
        "session.prompt",
        &uuid::Uuid::new_v4().to_string(),
        staged(session, "Unavailable image receipt.", receipt),
    )
    .await;
    reason(&response, expected);
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let page = request(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(page["hasMore"], false);
    assert_eq!(page["projections"]["values"]["imageUploads"], true);
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn ended(origin: &str, session: &str, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, session).await;
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == turns {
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

fn model_images(call: &ModelCall) -> Vec<Vec<u8>> {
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

fn assert_pixels(actual: &[u8], expected: &[u8]) {
    assert_eq!(
        image::load_from_memory(actual).unwrap().to_rgba8(),
        image::load_from_memory(expected).unwrap().to_rgba8()
    );
}

async fn exported(origin: &str, session: &str) -> BTreeMap<String, Vec<u8>> {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/session.export")).unwrap();
    url.query_pairs_mut()
        .append_pair("sessionId", session)
        .append_pair("includeDescendants", "false");
    let response = client()
        .get(url)
        .header("Origin", origin)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let mut zip = zip::ZipArchive::new(Cursor::new(response.bytes().await.unwrap())).unwrap();
    let mut entries = BTreeMap::new();
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert!(entries.insert(name, bytes).is_none());
    }
    entries
}

#[tokio::test]
async fn raw_streamed_images_share_receipt_authority_inline_admission_and_durable_source_replay() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[MODEL_ID, TEXT_MODEL]).await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let inventory = request(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let names: std::collections::BTreeSet<_> = inventory["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["moduleName"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 63);
    assert_eq!(inventory["entries"].as_array().unwrap().len(), names.len());
    assert!(names.contains("hydra-native:ralph"));
    assert!(names.contains("hydra-native:lsp"));
    assert!(names.contains("hydra-native:browser-decisions"));
    assert!(names.contains("hydra-native:research-policy"));
    let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
    let session = "raw-images";
    let foreign = "raw-images-foreign";
    for id in [session, foreign] {
        request(
            &origin,
            "session.create",
            json!({"sessionId":id,"workspaceId":workspace["workspace"]["workspaceId"]}),
        )
        .await;
    }
    let page = request(&origin, "session.history", json!({"sessionId":session})).await;
    assert_eq!(page["projections"]["values"]["fileUploads"], true);
    assert_eq!(page["projections"]["values"]["imageUploads"], true);
    let limits = &page["projections"]["values"]["imageLimits"];
    assert_eq!(
        limits,
        &json!({"maxImageBytes":50*1024*1024,"maxImagesPerMessage":20,
        "maxMessageImageBytes":200*1024*1024,"maxImagePixels":64000000,"maxImageDimension":65535,
        "mediaTypes":["image/png","image/jpeg","image/webp","image/gif"]})
    );
    let png = STANDARD.decode(PNG).unwrap();
    let normalized = STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap();
    assert_pixels(&normalized, &png);
    let inline = rgb_png([255, 0, 0, 0, 255, 0]);
    for (mime, bytes, expected) in [
        ("image/bmp", png.as_slice(), "UNSUPPORTED_IMAGE_TYPE"),
        ("image/jpeg", png.as_slice(), "IMAGE_TYPE_MISMATCH"),
        ("image/png", b"".as_slice(), "INVALID_IMAGE"),
        ("image/png", &png[..20], "INVALID_IMAGE"),
    ] {
        reason(
            &uploaded(&origin, session, "refused.png", mime, bytes).await,
            expected,
        );
    }
    let oversized = vec![0_u8; limits["maxImageBytes"].as_u64().unwrap() as usize + 1];
    reason(
        &uploaded(&origin, session, "too-large.png", "image/png", &oversized).await,
        "IMAGE_TOO_LARGE",
    );
    assert!(history(&origin, session).await.is_empty());
    request(
        &origin,
        "session.prompt",
        prompt(
            session,
            "Hold the first turn while image receipts are queued.",
        ),
    )
    .await;
    let held = next(&mut calls).await;
    let mut mux = socket(&origin, "events.mux").await;
    let retired_png = rgb_png([0, 0, 255, 255, 255, 0]);
    let retired = uploaded(&origin, session, "retired.png", "image/png", &retired_png).await;
    assert_eq!(retired["ok"], true, "{retired}");
    let retired = &retired["value"];
    request(
        &origin,
        "session.prompt",
        staged(session, "Remove this queued image.", retired),
    )
    .await;
    let queue = next_queue(&mut mux, 1).await;
    assert_eq!(
        queue_action(&origin, session, &queue[0], json!({"kind":"remove"})).await["ok"],
        true
    );
    refused_prompt(&origin, session, retired, "FILE_NOT_STAGED").await;
    let receipt = chunked_png(&origin, session, &png).await;
    let expected_staged = json!({"attachmentId":format!("sha256:{}",digest(&normalized)),
        "name":"staged.png","mediaType":"image/webp","bytes":normalized.len(),"width":1,"height":1});
    assert_ne!(digest(&normalized), digest(&png));
    assert_eq!(receipt["image"], expected_staged);
    assert_eq!(receipt.as_object().unwrap().len(), 2);
    refused_prompt(&origin, foreign, &receipt, "FILE_NOT_STAGED").await;
    let mut too_many = staged(
        session,
        "Mixed image batches obey the shared count limit.",
        &receipt,
    );
    too_many["content"].as_array_mut().unwrap().extend(
        (0..limits["maxImagesPerMessage"].as_u64().unwrap())
            .map(|_| json!({"type":"image","mediaType":"image/png","data":PNG})),
    );
    reason(
        &rpc(&origin, "session.prompt", "raw-images-too-many", too_many).await,
        "TOO_MANY_IMAGES",
    );
    let mut input = staged(session, MIXED, &receipt);
    input["content"].as_array_mut().unwrap().push(json!({"type":"image","mediaType":"image/png","data":STANDARD.encode(&inline),"name":"inline.png"}));
    request(&origin, "session.prompt", input).await;
    refused_prompt(&origin, session, &receipt, "FILE_RECEIPT_IN_USE").await;
    held.answer("Ready to receive the mixed image input.").await;
    let mixed = next(&mut calls).await;
    let images = model_images(&mixed);
    assert_eq!(images.len(), 2);
    assert_pixels(&images[0], &png);
    assert_pixels(&images[1], &inline);
    let expected_inline = image_ref(&inline, "inline.png", 2);
    let preview_text = mixed.payload["messages"]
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
        .join("\n");
    for bytes in [&normalized, &inline] {
        let path = normalized_fixture_image(profile.path(), &digest(bytes));
        assert!(
            preview_text.contains(&json!(path).to_string()),
            "model preview must name its verified normalized object: {}",
            path.display()
        );
    }
    let during = history(&origin, session).await;
    let row = during
        .iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["text"] == MIXED))
        })
        .unwrap();
    assert_eq!(
        row["data"]["content"],
        json!([{"type":"text","text":MIXED},{"type":"image","attachment":expected_staged},{"type":"image","attachment":expected_inline}])
    );
    assert!(!during.iter().any(|row| row["type"] == "user/message"
        && row["data"]["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|part| part["type"] == "file"))));
    assert!(!serde_json::to_string(&during)
        .unwrap()
        .contains(receipt["receiptId"].as_str().unwrap()));
    assert!(!serde_json::to_string(&during).unwrap().contains(PNG));
    refused_prompt(&origin, session, &receipt, "FILE_NOT_STAGED").await;
    mixed.answer("Both ordered images were received.").await;
    let final_history = ended(&origin, session, 2).await;
    request(
        &origin,
        "session.selectModel",
        json!({"sessionId":foreign,"provider":"fixture","model":TEXT_MODEL}),
    )
    .await;
    let gated = uploaded(&origin, foreign, "model-gate.png", "image/png", &png).await;
    assert_eq!(gated["ok"], true, "{gated}");
    refused_prompt(
        &origin,
        foreign,
        &gated["value"],
        "MODEL_DOES_NOT_SUPPORT_IMAGES",
    )
    .await;
    assert!(history(&origin, foreign).await.is_empty());
    request(
        &origin,
        "session.selectModel",
        json!({"sessionId":foreign,"provider":"fixture","model":MODEL_ID}),
    )
    .await;
    request(
        &origin,
        "session.prompt",
        staged(
            foreign,
            "Retry the preserved image receipt on a vision model.",
            &gated["value"],
        ),
    )
    .await;
    let vision = next(&mut calls).await;
    assert_eq!(model_images(&vision).len(), 1);
    assert_pixels(&model_images(&vision)[0], &png);
    vision
        .answer("The refused receipt remained available for a vision model.")
        .await;
    let foreign_history = ended(&origin, foreign, 1).await;
    let expired = uploaded(&origin, session, "unbound.png", "image/png", &png).await;
    assert_eq!(expired["ok"], true, "{expired}");
    stop(child).await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, final_history);
    assert_eq!(history(&origin, foreign).await, foreign_history);
    refused_prompt(&origin, session, &expired["value"], "FILE_NOT_STAGED").await;
    let archive = exported(&origin, session).await;
    for (reference, bytes) in [(&expected_staged, &normalized), (&expected_inline, &inline)] {
        assert_eq!(
            request(
                &origin,
                "session.attachment",
                json!({"sessionId":session,"attachmentId":reference["attachmentId"]})
            )
            .await,
            json!({"attachment":reference,"data":STANDARD.encode(bytes)})
        );
        let extension = match reference["mediaType"].as_str().unwrap() {
            "image/webp" => "webp",
            "image/png" => "png",
            other => panic!("unexpected stored image type {other}"),
        };
        assert_eq!(
            archive[&format!(
                "media/{}.{extension}",
                reference["attachmentId"].as_str().unwrap()
            )],
            *bytes
        );
        let hash = digest(bytes);
        let path = normalized_fixture_image(profile.path(), &hash);
        assert_eq!(fs::read(&path).unwrap(), *bytes);
        assert!(fs::metadata(path).unwrap().permissions().readonly());
    }
    assert_eq!(
        request(
            &origin,
            "pluginInventory/list",
            json!({"args":{"request":{}}})
        )
        .await,
        inventory
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let actual = json!({"stagedImage":expected_staged,"inlineDimensions":[2,1],"realChunkedUpload":true,
        "combinedInlineAndStagedOrder":true,"canonicalImageReferencesOnly":true,"modelPixelsPreserved":true,
        "uploadRefusals":["UNSUPPORTED_IMAGE_TYPE","IMAGE_TYPE_MISMATCH","INVALID_IMAGE","INVALID_IMAGE","IMAGE_TOO_LARGE"],
        "combinedCountLimit":"TOO_MANY_IMAGES","foreignReceipt":"FILE_NOT_STAGED","pendingReceipt":"FILE_RECEIPT_IN_USE",
        "removedAndConsumedReceipt":"FILE_NOT_STAGED","unboundReceiptExpires":true,"modalityGatePreservesReceipt":true,
        "normalizedBytesInAttachmentAndExport":true,"restartUnchanged":true,"nativeModules":names.len(),"sameRegistry":true,"imageUploads":true});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-image-uploads.json"))
            .unwrap()
    );
}
