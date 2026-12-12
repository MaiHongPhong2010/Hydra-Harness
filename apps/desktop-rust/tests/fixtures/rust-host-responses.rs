//! Drive Responses tool turns, replay and failed streams through native headless surfaces.

use super::super::jsonrpc::Peer;
use super::*;

const TIME_CONTEXT_PREFIX: &str = "<system-reminder>\nTime sampled while preparing turn ";

/// Expected required runtime context for a local directory in provider requests.
pub(in crate::chat) fn working_directory_message(cwd: &Path) -> Value {
    json!({"role":"user","content":working_directory_context(cwd)})
}

fn is_time_context_block(block: &Value) -> bool {
    matches!(block["type"].as_str(), Some("text" | "input_text"))
        && block["text"]
            .as_str()
            .is_some_and(|text| text.starts_with(TIME_CONTEXT_PREFIX))
}

pub(in crate::chat) fn is_time_context_message(message: &Value) -> bool {
    message["role"] == "user"
        && (message["content"]
            .as_str()
            .is_some_and(|text| text.starts_with(TIME_CONTEXT_PREFIX))
            || message["content"]
                .as_array()
                .is_some_and(|parts| !parts.is_empty() && parts.iter().all(is_time_context_block)))
}

/// Compare non-clock provider inputs while retaining every other message and content block.
pub(in crate::chat) fn without_time_context(messages: &Value) -> Vec<Value> {
    messages
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| {
            if is_time_context_message(message) {
                return None;
            }
            let mut message = message.clone();
            if message["role"] == "user" {
                if let Some(parts) = message["content"].as_array_mut() {
                    parts.retain(|part| !is_time_context_block(part));
                }
            }
            Some(message)
        })
        .collect()
}

pub(super) fn png_preview_descriptor(profile: &Path) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use sha2::{Digest, Sha256};
    let stored = STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap();
    let digest: String = Sha256::digest(&stored)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let normalized = normalized_fixture_image(profile, &digest);
    assert_eq!(fs::read(&normalized).unwrap(), stored);
    assert!(normalized.metadata().unwrap().permissions().readonly());
    format!("Image sha256:{digest}; request preview 1x1px. Normalized copy (read-only; may be resized or re-encoded): {} (1x1px, image/webp). Source dimensions, format, and byte size may differ. Copy to a writable path ending in .webp before editing.", json!(normalized))
}

pub(super) fn assert_png_preview(mime: &str, data: &str) {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let bytes = STANDARD.decode(data).unwrap();
    assert_eq!(data.len(), bytes.len().div_ceil(3) * 4);
    let format = image::guess_format(&bytes).unwrap();
    assert_eq!(
        mime,
        match format {
            image::ImageFormat::Png => "image/png",
            image::ImageFormat::Jpeg => "image/jpeg",
            image::ImageFormat::WebP => "image/webp",
            image::ImageFormat::Gif => "image/gif",
            other => panic!("Unexpected preview image format: {other:?}"),
        }
    );
    assert_eq!(
        image::load_from_memory(&bytes).unwrap().to_rgba8(),
        image::load_from_memory(&STANDARD.decode(PNG).unwrap())
            .unwrap()
            .to_rgba8()
    );
}

pub(super) fn assert_normalized_png_saved(profile: &Path, user: &Value) {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use sha2::{Digest, Sha256};
    let stored = STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap();
    assert_eq!(stored.len(), 44);
    let digest: String = Sha256::digest(&stored)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        digest,
        "e68bb6828d842a6c845223b2966aef7c28134491c003f940020e17ee8b06391d"
    );
    assert_eq!(user["data"]["content"].as_array().unwrap().len(), 2);
    assert_eq!(
        user["data"]["content"][0],
        json!({"type":"text","text":"Look."})
    );
    assert!(!user.to_string().contains(PNG));
    assert!(!user.to_string().contains(NORMALIZED_PNG_WEBP));
    let reference = &user["data"]["content"][1]["attachment"];
    assert_eq!(
        reference,
        &json!({
            "attachmentId":format!("sha256:{digest}"),"mediaType":"image/webp",
            "bytes":44,"width":1,"height":1,
        })
    );
    assert_eq!(
        fs::read(
            profile
                .join("attachments/v1/objects")
                .join(&digest[..2])
                .join(&digest)
        )
        .unwrap(),
        stored
    );
}

fn settings(profile: &Path, endpoint: &str, credentials: bool) {
    private_document(&profile.join("settings.yaml"), &format!(
        "llm-pi-ai:\n  providers:\n    fixture:\n      retryPolicy: {{mode: normal, maxRetries: 0}}\n      api: openai-responses\n      baseURL: {endpoint}\n{}      models: [{{id: {MODEL_ID}, input: [text, image], maxTokens: 256}}]\nagent-default-model:\n  provider: fixture\n  model: {MODEL_ID}\n",
        if credentials { "      apiKeyEnv: HYDRA_FIXTURE_RESPONSES_KEY\n" } else { "" }
    ));
}

fn command(profile: &Path, cwd: &Path) -> Command {
    let mut command = headless(profile, cwd, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}

pub(super) async fn added(call: &ModelCall, index: usize, item: &Value) {
    let mut initial = item.clone();
    initial["status"] = json!("in_progress");
    match item["type"].as_str().unwrap() {
        "function_call" => initial["arguments"] = json!(""),
        "message" => initial["content"] = json!([]),
        "reasoning" => {
            initial["summary"] = json!([]);
            initial["encrypted_content"] = json!("unfinished-ciphertext");
        }
        _ => {}
    }
    call.event(json!({"type":"response.output_item.added","output_index":index,"item":initial}))
        .await;
}

pub(super) async fn done(call: &ModelCall, index: usize, item: &Value) {
    call.event(json!({"type":"response.output_item.done","output_index":index,"item":item}))
        .await;
}

pub(super) async fn terminal(call: &ModelCall, output: &[Value], incomplete: bool) {
    let mut response =
        json!({"status":if incomplete {"incomplete"} else {"completed"},"output":output});
    if incomplete {
        response["incomplete_details"] = json!({"reason":"max_output_tokens"});
    }
    call.event(json!({"type":if incomplete {"response.incomplete"} else {"response.completed"},"response":response})).await;
}

pub(super) fn message(id: &str, text: &str) -> Value {
    json!({"id":id,"type":"message","role":"assistant","status":"completed","phase":"final_answer",
        "content":[{"type":"output_text","text":text,"annotations":[]}]})
}

pub(super) async fn answer(call: &ModelCall, id: &str, text: &str) {
    let item = message(id, text);
    added(call, 0, &item).await;
    let middle = text
        .char_indices()
        .nth(text.chars().count() / 2)
        .map_or(0, |(index, _)| index);
    for delta in [&text[..middle], &text[middle..]] {
        call.event(json!({"type":"response.output_text.delta","output_index":0,"item_id":id,"content_index":0,"delta":delta})).await;
    }
    done(call, 0, &item).await;
    terminal(call, &[item], false).await;
}

pub(super) async fn initialized(profile: &Path, cwd: &Path) -> Peer {
    let mut peer = Peer::configured("jsonrpc", profile);
    peer.send(1, "initialize", json!({"cwd":cwd})).await;
    assert!(peer.frame().await.get("error").is_none());
    peer
}

pub(super) async fn prompt(peer: &mut Peer, session: &str) {
    peer.send(
        2,
        "session/prompt",
        json!({"sessionId":session,"contentBlocks":[{"type":"text","text":"remember the note"}]}),
    )
    .await;
}

pub(super) async fn idle(peer: &mut Peer) -> Vec<Value> {
    let mut events = Vec::new();
    loop {
        let frame = peer.frame().await;
        assert!(frame.get("error").is_none(), "{frame}");
        if frame["method"] == "session.event" {
            events.push(frame["params"]["event"].clone());
        }
        if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
            return events;
        }
    }
}

#[tokio::test]
async fn responses_headless_tools_replay_completed_items_after_restart_and_drop_foreign_credentials(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    settings(profile.path(), &endpoint, true);
    let secret = profile.path().join(".credentials.yaml");
    private_document(
        &secret,
        "version: 1\nrefs:\n  HYDRA_FIXTURE_RESPONSES_KEY: responses-first-key\n",
    );
    let child = command(profile.path(), work.path())
        .arg("save a note")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(
        first.authorization.as_deref(),
        Some("Bearer responses-first-key")
    );
    assert_eq!(first.payload["store"], false);
    assert_eq!(
        first.payload["include"],
        json!(["reasoning.encrypted_content"])
    );
    assert_eq!(first.payload["max_output_tokens"], 256);
    assert!(first.payload.get("messages").is_none());
    assert!(first.payload.get("previous_response_id").is_none());
    assert!(first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|tool| tool["type"] == "function"
            && tool["strict"] == false
            && tool.get("function").is_none()));
    let reasoning = json!({"id":"rs_note","type":"reasoning","summary":[{"type":"summary_text","text":"Plan the note."}],"encrypted_content":"completed-ciphertext"});
    let mut commentary = message("msg_progress", "Writing the note.");
    commentary["phase"] = json!("commentary");
    let function = json!({"id":"fc_note","type":"function_call","status":"completed","call_id":"call_note","name":"write", "arguments":r#"{"file_path":"note.txt","content":"saved by Rust"}"#});
    for (index, item) in [&reasoning, &commentary, &function].into_iter().enumerate() {
        added(&first, index, item).await;
        if index == 2 {
            let args = function["arguments"].as_str().unwrap();
            for delta in [&args[..5], &args[5..]] {
                first.event(json!({"type":"response.function_call_arguments.delta","output_index":index,"item_id":"fc_note","delta":delta})).await;
            }
        }
        done(&first, index, item).await;
    }
    terminal(
        &first,
        &[reasoning.clone(), commentary.clone(), function.clone()],
        false,
    )
    .await;
    drop(first);
    let second = next_call(&mut calls).await;
    assert_eq!(
        fs::read_to_string(work.path().join("note.txt")).unwrap(),
        "saved by Rust"
    );
    let input = without_time_context(&second.payload["input"]);
    assert_eq!(input[1], working_directory_message(work.path()));
    assert_eq!(
        &input[2..5],
        &[reasoning.clone(), commentary, function.clone()]
    );
    assert_eq!(input[5]["type"], "function_call_output");
    assert_eq!(input[5]["call_id"], "call_note");
    assert!(!second.payload.to_string().contains("unfinished-ciphertext"));
    answer(&second, "msg_saved", "Note saved.").await;
    drop(second);
    let result = finish(child).await;
    assert_eq!(result.status.code(), Some(0), "{:?}", result.stderr);
    assert_eq!(result.stdout, b"Note saved.\n");
    assert!(result.stderr.is_empty());

    let (session, events) = saved_session(profile.path(), &endpoint).await;
    let transcript: Vec<_> = events
        .iter()
        .filter_map(|event| match event["type"].as_str()? {
            "assistant/message" => {
                let message = &event["data"]["message"];
                Some(json!([
                    "assistant",
                    message["content"],
                    message["source"]["replayState"]["response"]["kind"]
                ]))
            }
            "tool/call" => Some(json!([
                "tool",
                event["data"]["callId"],
                event["data"]["name"]
            ])),
            "turn/end" => Some(json!(["end", event["data"]["reason"]["kind"]])),
            _ => None,
        })
        .collect();
    assert_eq!(
        json!(transcript),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-responses-turn.json"))
            .unwrap()
    );
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, &session).await;
    let resumed = next_call(&mut calls).await;
    let input = without_time_context(&resumed.payload["input"]);
    assert_eq!(input[1], working_directory_message(work.path()));
    assert_eq!(input[2], reasoning);
    assert_eq!(input[6], message("msg_saved", "Note saved."));
    answer(&resumed, "msg_remembered", "Remembered.").await;
    drop(resumed);
    let resumed_events = idle(&mut peer).await;
    assert!(resumed_events
        .iter()
        .any(|event| event["type"] == "assistant/chunk"
            && event["data"]["chunk"]["type"] == "text-delta"));
    peer.eof().await;

    private_document(
        &secret,
        "version: 1\nrefs:\n  HYDRA_FIXTURE_RESPONSES_KEY: responses-second-key\n",
    );
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, &session).await;
    let rotated = next_call(&mut calls).await;
    assert_eq!(
        rotated.authorization.as_deref(),
        Some("Bearer responses-second-key")
    );
    assert!(!rotated.payload.to_string().contains("ciphertext"));
    assert!(!rotated.payload.to_string().contains("msg_saved"));
    assert!(rotated.payload["input"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["type"] == "function_call_output" && item["call_id"] == "call_note"));
    answer(&rotated, "msg_rotated", "Kept the visible history.").await;
    drop(rotated);
    idle(&mut peer).await;
    peer.eof().await;

    let path = transcript_path(profile.path(), &session);
    let raw = zstd::stream::decode_all(fs::File::open(&path).unwrap()).unwrap();
    let mut records: Vec<Value> = String::from_utf8(raw)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut changed = 0;
    for event in records
        .iter_mut()
        .filter(|event| event["type"] == "assistant/message")
    {
        let state = &mut event["data"]["message"]["source"]["replayState"]["response"];
        state["version"] = json!(99);
        changed += 1;
    }
    assert!(changed >= 3);
    fs::write(
        &path,
        records
            .into_iter()
            .flat_map(checksummed_frame)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, &session).await;
    let degraded = next_call(&mut calls).await;
    assert!(!degraded.payload.to_string().contains("ciphertext"));
    assert!(!degraded.payload.to_string().contains("msg_rotated"));
    assert!(degraded
        .payload
        .to_string()
        .contains("Kept the visible history."));
    answer(&degraded, "msg_degraded", "Canonical history still works.").await;
    drop(degraded);
    idle(&mut peer).await;
    peer.eof().await;
}

#[tokio::test]
async fn responses_headless_refuses_unfinished_inconsistent_and_failed_tool_streams() {
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    let mut outcomes = Vec::new();
    for case in [
        "eof",
        "failed",
        "mismatch",
        "missing-done",
        "bad-item-id",
        "unsupported-output",
        "unfinished-status",
        "changed-output",
        "duplicate-call",
        "oversized",
        "max-tokens",
    ] {
        let profile = tempfile::tempdir().unwrap();
        settings(profile.path(), &endpoint, false);
        let child = command(profile.path(), work.path())
            .arg(case)
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        let text = message("msg_partial", "Partial.");
        added(&call, 0, &text).await;
        done(&call, 0, &text).await;
        let function = json!({"id":"fc_blocked","type":"function_call","status":"completed","call_id":"call_blocked","name":"write", "arguments":json!({"file_path":format!("{case}.txt"),"content":"must not run"}).to_string()});
        added(&call, 1, &function).await;
        match case {
            "eof" => {},
            "failed" => call.event(json!({"type":"response.failed","response":{"status":"failed","error":{"message":"provider-private-error"}}})).await,
            "mismatch" => {
                call.event(json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc_blocked","delta":"wrong"})).await;
                done(&call,1,&function).await;
            }
            "missing-done" => terminal(&call,&[text,function],false).await,
            "bad-item-id" => call.event(json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"other","delta":"{}"})).await,
            "unsupported-output" => added(&call,2,&json!({"id":"hosted_search","type":"web_search_call"})).await,
            "unfinished-status" => {
                let mut unfinished = function;
                unfinished["status"] = json!("in_progress");
                done(&call,1,&unfinished).await;
                terminal(&call,&[text,unfinished],false).await;
            },
            "changed-output" => {
                done(&call,1,&function).await;
                let mut changed = function;
                changed["arguments"] = json!("{}");
                terminal(&call,&[text,changed],false).await;
            },
            "duplicate-call" => {
                let mut duplicate = function;
                duplicate["id"] = json!("fc_other");
                added(&call,2,&duplicate).await;
            },
            "oversized" => call.event(json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc_blocked","delta":"x".repeat(1024*1024)})).await,
            "max-tokens" => { done(&call,1,&function).await; terminal(&call,&[text,function],true).await; },
            _ => unreachable!(),
        }
        drop(call);
        let result = finish(child).await;
        assert_eq!(result.status.code(), Some(1), "{case}: {:?}", result.stderr);
        assert!(!String::from_utf8_lossy(&result.stderr).contains("provider-private-error"));
        assert!(!work.path().join(format!("{case}.txt")).exists());
        let events = saved_events(profile.path(), &endpoint).await;
        assert!(!events.iter().any(|event| event["type"] == "tool/call"));
        let assistant: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "assistant/message")
            .collect();
        assert!(assistant
            .iter()
            .all(|event| event["data"]["message"]["source"]
                .get("replayState")
                .is_none()));
        assert!(assistant
            .iter()
            .all(|event| event["data"]["message"]["content"]
                .as_array()
                .unwrap()
                .iter()
                .all(|block| block["type"] != "tool-call")));
        outcomes.push(json!([
            case,
            events.last().unwrap()["data"]["reason"]["kind"],
            String::from_utf8(result.stdout).unwrap()
        ]));
    }
    assert_eq!(
        json!(outcomes),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-responses-failures.json"))
            .unwrap()
    );
}

#[tokio::test]
async fn completions_headless_also_discards_truncated_tool_calls() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let child = headless(profile.path(), work.path(), &endpoint)
        .arg("truncate the call")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    call.event(json!({"choices":[{"delta":{"content":"Partial.","tool_calls":[{"index":0,"id":"truncated","function":{"name":"write","arguments":"{"}}]}}]})).await;
    call.send(
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n",
    )
    .await;
    drop(call);
    let result = finish(child).await;
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(result.stdout, b"Partial.\n");
    let events = saved_events(profile.path(), &endpoint).await;
    assert!(!events.iter().any(|event| event["type"] == "tool/call"));
    let assistant = events
        .iter()
        .find(|event| event["type"] == "assistant/message")
        .unwrap();
    assert_eq!(
        assistant["data"]["message"]["content"],
        json!([{"type":"text","text":"Partial."}])
    );
}

#[tokio::test]
async fn responses_acp_projects_images_and_refusals_without_a_frontend() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/responses").await;
    settings(profile.path(), &endpoint, false);
    let mut peer = Peer::configured("acp", profile.path());
    peer.send(
        1,
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    )
    .await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(2, "session/new", json!({"cwd":work.path(),"mcpServers":[]}))
        .await;
    let session = peer.frame().await["result"]["sessionId"].clone();
    peer.send(3,"session/prompt",json!({"sessionId":session,"prompt":[{"type":"text","text":"Look."},{"type":"image","data":PNG,"mimeType":"image/png"}]})).await;
    let call = next_call(&mut calls).await;
    assert!(call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "read_image"));
    let messages = without_time_context(&call.payload["input"]);
    let content = messages[0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    assert_eq!(content[0], json!({"type":"input_text","text":"Look."}));
    assert_eq!(
        content[1],
        json!({"type":"input_text","text":png_preview_descriptor(profile.path())})
    );
    let url = content[2]["image_url"].as_str().unwrap();
    let (mime, data) = url
        .strip_prefix("data:")
        .unwrap()
        .split_once(";base64,")
        .unwrap();
    assert_png_preview(mime, data);
    assert_eq!(
        content[2],
        json!({"type":"input_image","image_url":url,"detail":"auto"})
    );
    let refusal = json!({"id":"msg_refused","type":"message","role":"assistant","status":"completed","content":[{"type":"refusal","refusal":"I cannot inspect this image."}]});
    added(&call, 0, &refusal).await;
    call.event(json!({"type":"response.refusal.delta","output_index":0,"item_id":"msg_refused","content_index":0,"delta":"I cannot inspect this image."})).await;
    done(&call, 0, &refusal).await;
    terminal(&call, &[refusal], false).await;
    drop(call);
    let update = peer.frame().await;
    assert_eq!(
        update["params"]["update"]["content"]["text"],
        "I cannot inspect this image."
    );
    assert_eq!(peer.frame().await["result"]["stopReason"], "end_turn");
    peer.eof().await;
    let events = saved_events(profile.path(), &endpoint).await;
    let user = events
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] != "time-context"
        })
        .unwrap();
    assert!(!user.to_string().contains(PNG));
    assert_eq!(user["data"]["content"][1]["type"], "image");
    assert_normalized_png_saved(profile.path(), user);
}
