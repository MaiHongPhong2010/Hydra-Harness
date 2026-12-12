//! Verify provider-independent stored image normalization through real HTTP admission.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{
    codecs::jpeg::JpegEncoder, AnimationDecoder, DynamicImage, ExtendedColorType, Frame,
    ImageFormat, RgbImage, RgbaImage,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};

const PROMPT: &str = "Inspect the normalized attachment copies in their submitted order.";

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn png(image: RgbImage) -> Vec<u8> {
    let mut output = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut output, ImageFormat::Png)
        .unwrap();
    output.into_inner()
}

fn clean_png() -> Vec<u8> {
    png(RgbImage::from_pixel(4, 2, image::Rgb([17, 83, 192])))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut value = !0_u32;
    for &byte in bytes {
        value ^= u32::from(byte);
        for _ in 0..8 {
            value = (value >> 1) ^ (0xedb88320_u32 & 0_u32.wrapping_sub(value & 1));
        }
    }
    !value
}

fn metadata_png(clean: &[u8]) -> Vec<u8> {
    let text = b"Comment\0NORMALIZATION_METADATA_SENTINEL";
    let mut chunk = b"tEXt".to_vec();
    chunk.extend_from_slice(text);
    let mut output = clean[..33].to_vec();
    output.extend_from_slice(&(text.len() as u32).to_be_bytes());
    output.extend_from_slice(&chunk);
    output.extend_from_slice(&crc32(&chunk).to_be_bytes());
    output.extend_from_slice(&clean[33..]);
    assert_eq!(
        image::load_from_memory(&output).unwrap().to_rgb8(),
        image::load_from_memory(clean).unwrap().to_rgb8()
    );
    output
}

fn quadrants() -> RgbImage {
    RgbImage::from_fn(80, 40, |x, y| {
        image::Rgb(match (x < 40, y < 20) {
            (true, true) => [220, 30, 30],
            (false, true) => [30, 220, 30],
            (true, false) => [30, 30, 220],
            (false, false) => [220, 220, 30],
        })
    })
}

fn oriented_jpeg() -> (Vec<u8>, RgbImage) {
    let image = quadrants();
    let mut original = Vec::new();
    JpegEncoder::new_with_quality(&mut original, 95)
        .encode(image.as_raw(), 80, 40, ExtendedColorType::Rgb8)
        .unwrap();
    let decoded = image::load_from_memory(&original).unwrap().to_rgb8();
    let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let mut output = original[..2].to_vec();
    output.extend_from_slice(b"\xff\xe1");
    output.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    output.extend_from_slice(exif);
    output.extend_from_slice(&original[2..]);
    assert_eq!(
        image::load_from_memory(&output)
            .unwrap()
            .to_rgb8()
            .dimensions(),
        (80, 40)
    );
    (output, decoded)
}

fn transparent_animated_gif() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        encoder
            .encode_frame(Frame::new(
                RgbaImage::from_raw(2, 1, vec![0, 0, 0, 0, 220, 30, 30, 255]).unwrap(),
            ))
            .unwrap();
        encoder
            .encode_frame(Frame::new(
                RgbaImage::from_raw(2, 1, vec![30, 220, 30, 255, 30, 220, 30, 255]).unwrap(),
            ))
            .unwrap();
    }
    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(&bytes)).unwrap();
    let frames = decoder.into_frames().collect_frames().unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].buffer().get_pixel(0, 0).0[3], 0);
    bytes
}

fn large_png() -> Vec<u8> {
    png(RgbImage::from_fn(3000, 2000, |x, _| {
        image::Rgb(if x < 1500 {
            [220, 30, 30]
        } else {
            [30, 220, 30]
        })
    }))
}

fn fitted(width: u32, height: u32, pixels: u64, edge: u32) -> (u32, u32) {
    let scale = (pixels as f64 / (f64::from(width) * f64::from(height)))
        .sqrt()
        .min(1.0);
    let (width, height) = (
        (f64::from(width) * scale).floor().max(1.0) as u32,
        (f64::from(height) * scale).floor().max(1.0) as u32,
    );
    let scale = (f64::from(edge) / f64::from(width.max(height))).min(1.0);
    (
        (f64::from(width) * scale).floor().max(1.0) as u32,
        (f64::from(height) * scale).floor().max(1.0) as u32,
    )
}

async fn start(profile: &Path, work: &Path, endpoint: &str, attachment: Value) -> (Child, String) {
    fs::write(
        work.join("index.html"),
        "<title>Stored image normalization</title>",
    )
    .unwrap();
    private_document(&profile.join("settings.yaml"), &json!({
        "attachment-local":attachment,"llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":1000000}],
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

async fn upload(origin: &str, session: &str, name: &str, mime: &str, bytes: &[u8]) -> Value {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/session/uploadFileBinary")).unwrap();
    url.query_pairs_mut()
        .append_pair("sessionId", session)
        .append_pair("name", name)
        .append_pair("mediaType", mime);
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .post(url)
        .header("Origin", origin)
        .header("Content-Type", "application/octet-stream")
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.json::<Value>().await.unwrap()
}

fn stored(profile: &Path, reference: &Value) -> (PathBuf, Vec<u8>) {
    let id = reference["attachmentId"].as_str().unwrap();
    let hash = id.strip_prefix("sha256:").unwrap();
    let path = normalized_fixture_image(profile, hash);
    let bytes = fs::read(&path).unwrap();
    assert_eq!(id, format!("sha256:{}", digest(&bytes)));
    assert_eq!(reference["bytes"], bytes.len());
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert_eq!(reference["width"], decoded.width());
    assert_eq!(reference["height"], decoded.height());
    (path, bytes)
}

fn close(actual: image::Rgb<u8>, expected: image::Rgb<u8>) {
    assert!(
        actual
            .0
            .iter()
            .zip(expected.0)
            .all(|(a, b)| a.abs_diff(b) <= 35),
        "pixel {actual:?} must preserve {expected:?}"
    );
}

fn no_metadata(bytes: &[u8]) {
    assert!(!bytes.windows(4).any(|part| part == b"Exif"));
    assert!(!bytes
        .windows(31)
        .any(|part| part == b"NORMALIZATION_METADATA_SENTINEL"));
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

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let page = request(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(page["hasMore"], false);
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn ended(origin: &str, session: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, session).await;
            if rows.iter().any(|row| row["type"] == "turn/end") {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn exported(origin: &str, session: &str) -> BTreeMap<String, Vec<u8>> {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/session.export")).unwrap();
    url.query_pairs_mut()
        .append_pair("sessionId", session)
        .append_pair("includeDescendants", "false");
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .get(url)
        .header("Origin", origin)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let mut zip = zip::ZipArchive::new(Cursor::new(response.bytes().await.unwrap())).unwrap();
    let mut output = BTreeMap::new();
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert!(output.insert(name, bytes).is_none());
    }
    output
}

#[tokio::test]
async fn stored_images_normalize_before_hashing_and_share_scope_bound_inline_and_streamed_replay() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint, json!({})).await;
    let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
    let session = "normalized-storage";
    request(
        &origin,
        "session.create",
        json!({"sessionId":session,"workspaceId":workspace["workspace"]["workspaceId"]}),
    )
    .await;
    let page = request(&origin, "session.history", json!({"sessionId":session})).await;
    assert_eq!(
        page["projections"]["values"]["imageLimits"],
        json!({"maxImageBytes":50*1024*1024,"maxImagesPerMessage":20,"maxMessageImageBytes":200*1024*1024,"maxImagePixels":64000000,"maxImageDimension":65535,"mediaTypes":["image/png","image/jpeg","image/webp","image/gif"]})
    );
    let clean = clean_png();
    let annotated = metadata_png(&clean);
    let (oriented, orientation_pixels) = oriented_jpeg();
    let large = large_png();
    let gif = transparent_animated_gif();
    let sources = [
        ("clean.png", "image/png", clean.as_slice()),
        ("metadata.png", "image/png", annotated.as_slice()),
        ("oriented.jpg", "image/jpeg", oriented.as_slice()),
        ("large.png", "image/png", large.as_slice()),
        ("first-frame.gif", "image/gif", gif.as_slice()),
    ];
    let mut receipts = Vec::new();
    let mut refs = Vec::new();
    let mut objects = Vec::new();
    for (name, mime, source) in sources {
        let result = upload(&origin, session, name, mime, source).await;
        assert_eq!(result["ok"], true, "{result}");
        let value = &result["value"];
        let reference = value["image"].clone();
        let (path, bytes) = stored(profile.path(), &reference);
        assert_eq!(reference["name"], name);
        receipts.push(value["receiptId"].clone());
        refs.push(reference);
        objects.push((path, bytes));
    }
    assert_eq!(objects[0].1, clean);
    assert_eq!(
        refs[0],
        json!({"attachmentId":format!("sha256:{}",digest(&clean)),"mediaType":"image/png","bytes":clean.len(),"width":4,"height":2,"name":"clean.png"})
    );
    assert_ne!(objects[1].1, annotated);
    assert_eq!(refs[1]["mediaType"], "image/jpeg");
    assert_ne!(
        refs[1]["attachmentId"],
        format!("sha256:{}", digest(&annotated))
    );
    assert!(refs[1].get("originalDimensions").is_none());
    let metadata_pixels = image::load_from_memory(&objects[1].1).unwrap().to_rgb8();
    assert_eq!(metadata_pixels.dimensions(), (4, 2));
    for pixel in metadata_pixels.pixels() {
        close(*pixel, image::Rgb([17, 83, 192]));
    }
    no_metadata(&objects[1].1);
    assert_eq!(
        (
            refs[2]["width"].as_u64().unwrap(),
            refs[2]["height"].as_u64().unwrap()
        ),
        (40, 80)
    );
    assert!(refs[2].get("originalDimensions").is_none());
    assert_ne!(objects[2].1, oriented);
    no_metadata(&objects[2].1);
    let rotated = image::load_from_memory(&objects[2].1).unwrap().to_rgb8();
    for (x, y) in [(10, 20), (30, 20), (10, 60), (30, 60)] {
        close(
            *rotated.get_pixel(x, y),
            *orientation_pixels.get_pixel(y, 39 - x),
        );
    }
    let size = fitted(3000, 2000, 2048 * 2048, 8192);
    assert_eq!(size, (2508, 1672));
    assert_eq!(refs[3]["width"], size.0);
    assert_eq!(refs[3]["height"], size.1);
    assert_eq!(
        refs[3]["originalDimensions"],
        json!({"width":3000,"height":2000})
    );
    assert_ne!(
        refs[3]["attachmentId"],
        format!("sha256:{}", digest(&large))
    );
    let reduced = image::load_from_memory(&objects[3].1).unwrap().to_rgb8();
    close(
        *reduced.get_pixel(size.0 / 4, size.1 / 2),
        image::Rgb([220, 30, 30]),
    );
    close(
        *reduced.get_pixel(size.0 * 3 / 4, size.1 / 2),
        image::Rgb([30, 220, 30]),
    );
    assert_eq!(refs[4]["mediaType"], "image/webp");
    assert_eq!(refs[4]["width"], 2);
    assert_eq!(refs[4]["height"], 1);
    assert!(refs[4].get("originalDimensions").is_none());
    let first_frame = image::load_from_memory(&objects[4].1).unwrap().to_rgba8();
    assert_eq!(
        first_frame.get_pixel(0, 0).0[3],
        0,
        "GIF transparent key must remain transparent"
    );
    assert_eq!(first_frame.get_pixel(1, 0).0[3], 255);
    close(
        image::Rgb(first_frame.get_pixel(1, 0).0[..3].try_into().unwrap()),
        image::Rgb([220, 30, 30]),
    );
    no_metadata(&objects[4].1);
    for source in [&annotated, &oriented, &large, &gif] {
        assert!(
            !normalized_fixture_image(profile.path(), &digest(source)).exists(),
            "submitted bytes must not masquerade as normalized storage"
        );
    }
    let mut input = prompt(session, PROMPT);
    let parts = input["content"].as_array_mut().unwrap();
    parts.push(json!({"type":"file","receiptId":receipts[0]}));
    parts.push(json!({"type":"file","receiptId":receipts[1]}));
    parts.push(json!({"type":"image","mediaType":"image/png","data":STANDARD.encode(&annotated),"name":"metadata.png"}));
    parts.push(json!({"type":"file","receiptId":receipts[2]}));
    parts.push(json!({"type":"file","receiptId":receipts[3]}));
    parts.push(json!({"type":"file","receiptId":receipts[4]}));
    request(&origin, "session.prompt", input).await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let model = model_images(&call);
    assert_eq!(model.len(), 6);
    assert_eq!(
        image::load_from_memory(&model[0]).unwrap().to_rgb8(),
        image::load_from_memory(&clean).unwrap().to_rgb8()
    );
    assert_eq!(model[1], model[2]);
    let gif_wire = image::load_from_memory(&model[5]).unwrap().to_rgba8();
    assert_eq!(gif_wire.get_pixel(0, 0).0[3], 0);
    assert_eq!(gif_wire.get_pixel(1, 0).0[3], 255);
    close(
        image::Rgb(gif_wire.get_pixel(1, 0).0[..3].try_into().unwrap()),
        image::Rgb([220, 30, 30]),
    );
    let ordered = [&refs[0], &refs[1], &refs[1], &refs[2], &refs[3], &refs[4]];
    for (wire, reference) in model.iter().zip(ordered) {
        let decoded = image::load_from_memory(wire).unwrap();
        assert!(decoded.width() <= reference["width"].as_u64().unwrap() as u32);
        assert!(decoded.height() <= reference["height"].as_u64().unwrap() as u32);
    }
    let wire = call.payload["messages"]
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
    for (path, _) in &objects {
        assert!(
            wire.contains(&json!(path).to_string()),
            "normalized paths must accompany model image previews: {}",
            path.display()
        );
    }
    let rows = history(&origin, session).await;
    let row = rows
        .iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["text"] == PROMPT))
        })
        .unwrap();
    let canonical: Vec<_> = row["data"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part["type"] == "image")
        .map(|part| part["attachment"].clone())
        .collect();
    assert_eq!(
        canonical,
        vec![
            refs[0].clone(),
            refs[1].clone(),
            refs[1].clone(),
            refs[2].clone(),
            refs[3].clone(),
            refs[4].clone()
        ]
    );
    for receipt in &receipts {
        assert!(!serde_json::to_string(&rows)
            .unwrap()
            .contains(receipt.as_str().unwrap()));
    }
    assert!(!serde_json::to_string(&rows)
        .unwrap()
        .contains(&STANDARD.encode(&annotated)));
    call.answer("Stored normalized copies received in order.")
        .await;
    let saved = ended(&origin, session).await;
    assert_eq!(
        saved
            .iter()
            .rev()
            .find(|row| row["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    stop(child).await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint, json!({})).await;
    assert_eq!(history(&origin, session).await, saved);
    let archive = exported(&origin, session).await;
    for (reference, (_, bytes)) in refs.iter().zip(&objects) {
        let stored = request(
            &origin,
            "session.attachment",
            json!({"sessionId":session,"attachmentId":reference["attachmentId"]}),
        )
        .await;
        assert_eq!(
            stored,
            json!({"attachment":reference,"data":STANDARD.encode(bytes)})
        );
        let extension = match reference["mediaType"].as_str().unwrap() {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            other => panic!("unexpected normalized type {other}"),
        };
        assert_eq!(
            archive[&format!(
                "media/{}.{extension}",
                reference["attachmentId"].as_str().unwrap()
            )],
            *bytes
        );
    }
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let strict = tempfile::tempdir().unwrap();
    let (child, origin) = start(
        strict.path(),
        work.path(),
        &endpoint,
        json!({"maxImageDimension":2000}),
    )
    .await;
    request(
        &origin,
        "session.create",
        json!({"sessionId":"authored-source-cap","cwd":work.path()}),
    )
    .await;
    let refused = upload(
        &origin,
        "authored-source-cap",
        "large.png",
        "image/png",
        &large,
    )
    .await;
    assert_eq!(refused["ok"], false);
    assert_eq!(
        refused["error"]["details"]["reason"], "IMAGE_DIMENSION_TOO_LARGE",
        "{refused}"
    );
    assert!(history(&origin, "authored-source-cap").await.is_empty());
    assert!(!normalized_fixture_image(strict.path(), &digest(&large)).exists());
    stop(child).await;
    let actual = json!({"cleanRgbPng":{"dimensions":[4,2],"byteIdentical":true,"digestOfStoredBytes":true},"metadataPng":{"dimensions":[4,2],"storedMediaType":"image/jpeg","metadataRemoved":true,"digestChanges":true},"orientation":{"sourceDimensions":[80,40],"storedDimensions":[40,80],"quadrantsRotateClockwise":true,"originalDimensionsAbsentWithoutResize":true},"largeSource":{"sourceDimensions":[3000,2000],"storedDimensions":[2508,1672],"originalDimensions":{"width":3000,"height":2000}},"gif":{"sourceFrames":2,"storedMediaType":"image/webp","firstFrameOnly":true,"transparentKeyPreserved":true},"streamedInlineSameNormalizedReference":true,"modelImageOccurrences":6,"normalizedPreviewPaths":true,"normalizedAttachmentExportBytes":true,"restartUnchanged":true,"authoredSourceCap":"IMAGE_DIMENSION_TOO_LARGE"});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-image-normalization.json"))
            .unwrap()
    );
}
