//! Consume fragmented SSE bytes through the generic native provider routes.

use super::*;

const TEXT: &str = "Chào 🌍\nDòng hai.";

fn seed(profile: &Path, endpoint: &str, api: &str) {
    private_document(
        &profile.join("settings.yaml"),
        &json!({
            "llm-pi-ai":{"providers":{"fixture":{"api":api,"baseURL":endpoint,
                "models":[{"id":MODEL_ID,"contextWindow":1000000,"maxTokens":128}],
                "retryPolicy":{"mode":"normal","maxRetries":0}}}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID},
            "compaction-basic":{"auto":false}
        })
        .to_string(),
    );
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>Generic SSE framing</title>",
    )
    .unwrap();
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    start_command(command).await
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let response = rpc(origin, method, "framing", payload).await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"].clone()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let history = request(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(history["hasMore"], false);
    history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn ended(origin: &str, id: &str, kind: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            if let Some(end) = rows.iter().find(|row| row["type"] == "turn/end") {
                assert_eq!(end["data"]["reason"]["kind"], kind, "{rows:?}");
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn bytes(call: &ModelCall, contents: &[u8]) {
    call.response
        .send(Ok(Frame::data(Bytes::copy_from_slice(contents))))
        .await
        .unwrap();
}

async fn record(call: &ModelCall, data: &str, separator: &str, first: bool) {
    if first {
        for byte in [0xef, 0xbb, 0xbf] {
            bytes(call, &[byte]).await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    let mut content = String::new();
    if !first {
        content.push_str(&format!(
            ": keep-alive{separator}retry: 25{separator}id: ignored{separator}"
        ));
    }
    for line in data.lines() {
        content.push_str("data: ");
        content.push_str(line);
        content.push_str(separator);
    }
    // The final delimiter stays in one frame, while UTF-8 and CRLF within data cross frames.
    let split = content.len() - separator.len();
    for byte in content[..split].as_bytes() {
        bytes(call, &[*byte]).await;
    }
    bytes(call, format!("{separator}{separator}").as_bytes()).await;
}

fn events(api: &str, mode: &str) -> Vec<Value> {
    let mut rows = match api {
        "openai-completions" => vec![json!({"choices":[{"delta":{"content":TEXT}}]})],
        "openai-responses" => vec![
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"framed-message","type":"message","role":"assistant","status":"in_progress","content":[]}}),
            json!({"type":"response.output_text.delta","output_index":0,"item_id":"framed-message","content_index":0,"delta":TEXT}),
        ],
        "anthropic-messages" => vec![
            json!({"type":"message_start","message":{"id":"framed-message","type":"message","role":"assistant","content":[],"stop_reason":null}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":TEXT}}),
        ],
        _ => unreachable!(),
    };
    if mode == "error" {
        rows.push(match api {
            "openai-completions" => json!({"error":{"type":"api_error","message":"Framing fixture upstream error"}}),
            "openai-responses" => json!({"type":"response.failed","response":{"error":{"code":"server_error","message":"Framing fixture upstream error"}}}),
            "anthropic-messages" => json!({"type":"error","error":{"type":"api_error","message":"Framing fixture upstream error"}}),
            _ => unreachable!(),
        });
    } else if mode == "complete" {
        match api {
            "openai-completions" => {
                rows.push(json!({"choices":[{"delta":{},"finish_reason":"stop"}]}))
            }
            "openai-responses" => {
                let item = json!({"id":"framed-message","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":TEXT,"annotations":[]}]});
                rows.push(json!({"type":"response.output_item.done","output_index":0,"item":item}));
                rows.push(json!({"type":"response.completed","response":{"status":"completed","output":[item]}}));
            }
            "anthropic-messages" => {
                rows.push(json!({"type":"content_block_stop","index":0}));
                rows.push(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}));
                rows.push(json!({"type":"message_stop"}));
            }
            _ => unreachable!(),
        }
    }
    rows
}

fn text_chunks(rows: &[Value]) -> String {
    rows.iter()
        .filter(|row| {
            row["type"] == "assistant/chunk" && row["data"]["chunk"]["type"] == "text-delta"
        })
        .map(|row| row["data"]["chunk"]["text"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn generic_sse_framing_preserves_split_bom_unicode_cr_lines_and_terminal_failures() {
    let mut observed = Vec::new();
    for (api, path) in [
        ("openai-completions", "/v1/chat/completions"),
        ("openai-responses", "/v1/responses"),
        ("anthropic-messages", "/v1/messages"),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], path).await;
        seed(profile.path(), &endpoint, api);
        let (child, origin) = start(profile.path(), work.path()).await;
        for mode in ["complete", "error", "incomplete"] {
            let id = format!("framing-{mode}");
            request(
                &origin,
                "session.create",
                json!({"sessionId":id,"cwd":work.path()}),
            )
            .await;
            request(
                &origin,
                "session.prompt",
                prompt(&id, "Preserve the exact streamed Unicode text."),
            )
            .await;
            let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
            for (index, event) in events(api, mode).iter().enumerate() {
                let separator = if index % 2 == 0 { "\r" } else { "\r\n" };
                record(
                    &call,
                    &serde_json::to_string_pretty(event).unwrap(),
                    separator,
                    index == 0,
                )
                .await;
            }
            if api == "openai-completions" && mode == "complete" {
                record(&call, "[DONE]", "\r\n", false).await;
            }
            drop(call);
            let reason = if mode == "complete" {
                "completed"
            } else {
                "error"
            };
            let saved = ended(&origin, &id, reason).await;
            assert_eq!(text_chunks(&saved), TEXT, "{api} {mode}: {saved:?}");
            assert!(!saved.iter().any(|row| matches!(
                row["type"].as_str(),
                Some("tool/call" | "tool/result" | "llm/retry")
            )));
            let final_text: String = saved
                .iter()
                .filter(|row| row["type"] == "assistant/message")
                .flat_map(|row| row["data"]["message"]["content"].as_array().unwrap())
                .filter_map(|part| part["text"].as_str())
                .collect();
            if mode == "complete" {
                assert_eq!(final_text, TEXT);
            }
            observed.push(json!({"api":api,"stream":mode,"reason":reason,"streamedText":text_chunks(&saved),"completeText":if mode == "complete" {Some(final_text)} else {None}}));
            assert!(calls.try_recv().is_err());
        }
        stop(child).await;
    }
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-stream-framing.json");
    let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        json!(observed),
        expected,
        "Actual generic SSE framing transcript: {observed:#?}"
    );
}
