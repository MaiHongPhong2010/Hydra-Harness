//! Separate rich model content from the canonical MCP value through real approved calls.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};

async fn start(
    profile: &Path,
    assets: &Path,
    response: Value,
    images: bool,
    code: bool,
) -> (
    Child,
    String,
    String,
    mpsc::Receiver<ModelCall>,
    mpsc::Receiver<Value>,
) {
    fs::write(assets.join("index.html"), "<title>MCP results</title>").unwrap();
    let (url, requests) = mcp::mcp_server_result(response).await;
    let (endpoint, calls) = start_model().await;
    private_document(&profile.join("settings.yaml"),&json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":if images {json!(["text","image"])} else {json!(["text"])}}],"retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},"tools":{"mode":if code {"code"} else {"native"}},
        "mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http","url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}
    }).to_string());
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let mut input = json!({"cwd":assets});
    if code {
        let workspace = rpc(
            &origin,
            "workspace.create",
            "mcp-workspace",
            json!({"path":assets}),
        )
        .await;
        assert_eq!(workspace["ok"], true, "{workspace}");
        input = json!({"workspaceId":workspace["value"]["workspace"]["workspaceId"]});
    }
    let created = rpc(&origin, "session.create", "create", input).await;
    assert_eq!(created["ok"], true, "{created}");
    let id = created["value"]["sessionId"].as_str().unwrap().to_owned();
    (child, origin, id, calls, requests)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn call(model: &ModelCall, id: &str, name: &str, args: Value, code: bool) {
    if code {
        mcp::tool_call(model,id,"run_code",json!({"code":format!("return await tools.{name}({args});"),"description":"Call MCP control"})).await;
    } else {
        mcp::tool_call(model, id, name, args).await;
    }
}

async fn loaded(
    origin: &str,
    id: &str,
    calls: &mut mpsc::Receiver<ModelCall>,
    code: bool,
) -> ModelCall {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            "prompt",
            prompt(id, "use the MCP result")
        )
        .await["ok"],
        true
    );
    let search = next(calls).await;
    call(
        &search,
        "search",
        "capability_search",
        json!({"query":"weather"}),
        code,
    )
    .await;
    drop(search);
    let load = next(calls).await;
    call(
        &load,
        "load",
        "capability_load",
        json!({"names":[mcp::TOOL]}),
        code,
    )
    .await;
    drop(load);
    next(calls).await
}

async fn approve(origin: &str, id: &str, mux: &mut WebSocketStream<TcpStream>) {
    let approval = mcp::pending(mux).await;
    assert_eq!(
        mcp::approval(origin, &approval, "allowed-once", &json!(id)).await["accepted"],
        true
    );
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mcp_image_batches_refuse_without_partial_storage_or_base64_model_text() {
    for (images, error, bad) in [
        (true, false, true),
        (false, false, false),
        (true, true, false),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        let response = json!({"content":[{"type":"text","text":"before"},{"type":"image","data":PNG,"mimeType":"image/png"},
            {"type":"image","data":if bad {"invalid base64"} else {PNG},"mimeType":"image/png"},{"type":"text","text":"after"}],"isError":error});
        let (child, origin, id, mut calls, _requests) =
            start(profile.path(), assets.path(), response, images, false).await;
        let mut mux = socket(&origin, "events.mux").await;
        let model = loaded(&origin, &id, &mut calls, false).await;
        call(&model, "result", mcp::TOOL, json!({"city":"Hue"}), false).await;
        drop(model);
        approve(&origin, &id, &mut mux).await;
        let after = next(&mut calls).await;
        let text = after.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap();
        assert!(text.starts_with("before"));
        assert!(text.ends_with("after"));
        assert!(text.contains("[image unavailable:"));
        assert!(!text.contains(PNG));
        assert!(!profile.path().join("attachments/v1/objects").exists());
        after.answer("Refusal remains visible.").await;
        ended(&mut mux).await;
        let history = history_events(
            &rpc(
                &origin,
                "session.history",
                "history",
                json!({"sessionId":id}),
            )
            .await,
        );
        let result = &history
            .iter()
            .find(|row| {
                row["type"] == "tool/result"
                    && row["data"]["message"]["source"]["callId"] == "result"
            })
            .unwrap()["data"]["message"]["content"][0];
        assert_eq!(result["isError"], error);
        stop(child).await;
    }
}

#[tokio::test]
async fn mcp_code_mode_keeps_structured_and_image_values_beside_durable_image_projection() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let response = json!({"content":[{"type":"text","text":"canonical text"},{"type":"image","data":PNG,"mimeType":"image/png"}],"structuredContent":{"count":42}});
    let (child, origin, id, mut calls, _requests) =
        start(profile.path(), assets.path(), response, true, true).await;
    let mut mux = socket(&origin, "events.mux").await;
    let model = loaded(&origin, &id, &mut calls, true).await;
    mcp::tool_call(&model,"structured","run_code",json!({"description":"Inspect the canonical MCP value",
        "code":"const result = await tools.mcp__fixture__lookup({city:'Hue'}); print(JSON.stringify({text:result.content[0].text, count:result.structuredContent.count, imageBytes:result.content[1].data.length,imageType:result.content[1].type,imageMimeType:result.content[1].mimeType,imagePath:result.content[1].path,imageAttachment:result.content[1].attachment})); inspect(result.content[1]);"})).await;
    drop(model);
    approve(&origin, &id, &mut mux).await;
    let after = next(&mut calls).await;
    let messages = after.payload["messages"].as_array().unwrap();
    let tool = messages
        .iter()
        .find(|row| row["role"] == "tool" && row["tool_call_id"] == "structured")
        .unwrap();
    let tool_text = tool["content"].as_str().unwrap();
    let mut values = serde_json::Deserializer::from_str(tool_text).into_iter::<Value>();
    let mut value = values.next().unwrap().unwrap();
    let preview = tool_text[values.byte_offset()..]
        .trim_start_matches(char::is_whitespace)
        .to_owned();
    assert_eq!(
        json!({"text":value["text"],"count":value["count"],"imageBytes":value["imageBytes"],"imageType":value["imageType"],"imageMimeType":value["imageMimeType"]}),
        json!({"text":"canonical text","count":42,"imageBytes":PNG.len(),"imageType":"image","imageMimeType":"image/png"})
    );
    let tool_index = messages.iter().position(|message| message == tool).unwrap();
    let relay = &messages[tool_index + 1];
    assert_eq!(messages.last(), Some(relay));
    assert_eq!(relay["role"], "user");
    let parts = relay["content"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(
        parts[0],
        json!({"type":"text","text":"Attached image(s) from tool result:"})
    );
    let request_url = parts[1]["image_url"]["url"].as_str().unwrap();
    let request_bytes = STANDARD
        .decode(request_url.strip_prefix("data:image/webp;base64,").unwrap())
        .unwrap();
    let request_image = image::load_from_memory(&request_bytes).unwrap();
    assert_eq!(
        request_image.to_rgba8(),
        image::load_from_memory(&STANDARD.decode(PNG).unwrap())
            .unwrap()
            .to_rgba8()
    );
    let request_image_meta = json!({"mediaType":"image/webp","width":request_image.width(),"height":request_image.height()});
    assert!(!tool["content"].as_str().unwrap().contains(PNG));
    after.answer("Canonical MCP values retained.").await;
    ended(&mut mux).await;
    let history = history_events(
        &rpc(
            &origin,
            "session.history",
            "history",
            json!({"sessionId":id}),
        )
        .await,
    );
    let dispatch = history
        .iter()
        .find(|row| row["type"] == "tool/code-dispatch" && row["data"]["name"] == mcp::TOOL)
        .unwrap();
    let reference = &dispatch["data"]["content"][1]["attachment"];
    assert_eq!(
        rpc(
            &origin,
            "session.attachment",
            "source-image",
            json!({"sessionId":id,"attachmentId":reference["attachmentId"]})
        )
        .await["value"],
        json!({"attachment":reference,"data":NORMALIZED_PNG_WEBP})
    );
    assert!(!json!(history).to_string().contains(PNG));
    let preview_suffix = preview
        .strip_prefix(&format!(
            "Image {}",
            reference["attachmentId"].as_str().unwrap()
        ))
        .unwrap();
    let digest = reference["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    let normalized = normalized_fixture_image(profile.path(), digest);
    assert_eq!(value["imagePath"], json!(normalized));
    assert_eq!(value["imageAttachment"], *reference);
    value["imagePath"] = json!("{{sourceCAS}}");
    assert_eq!(
        fs::read(&normalized).unwrap(),
        STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap()
    );
    assert_eq!(reference["mediaType"], "image/webp");
    assert_eq!(reference["bytes"], 44);
    assert_eq!(
        image::load_from_memory(&STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap())
            .unwrap()
            .to_rgba8(),
        image::load_from_memory(&STANDARD.decode(PNG).unwrap())
            .unwrap()
            .to_rgba8()
    );
    let normalized_json = json!(normalized.to_str().unwrap()).to_string();
    assert_eq!(preview_suffix, format!("; request preview 1x1px. Normalized copy (read-only; may be resized or re-encoded): {normalized_json} (1x1px, image/webp). Source dimensions, format, and byte size may differ. Copy to a writable path ending in .webp before editing."));
    let preview_suffix = preview_suffix.replace(&normalized_json, "\"{{sourceCAS}}\"");
    let observed = json!({"programValue":value,"dispatchedContent":dispatch["data"]["content"].as_array().unwrap().iter().map(|part|{
        if part["type"]=="image" {json!({"type":"image","mediaType":part["attachment"]["mediaType"],"bytes":part["attachment"]["bytes"]})} else {part.clone()}
    }).collect::<Vec<_>>(),"approvalCount":history.iter().filter(|row|row["type"]=="approval/decided" && row["data"]["outcome"]=="allowed-once").count(),"modelPreviewSuffix":preview_suffix,"requestImage":request_image_meta});
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-mcp-rich-result.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn mcp_text_runs_and_resource_diagnostics_keep_their_original_order() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let response = json!({"content":[{"type":"text","text":"alpha"},{"type":"text","text":"beta"},
        {"type":"resource_link","name":"guide","uri":"https://example.invalid/guide"},
        {"type":"audio","data":"AA==","mimeType":"audio/wav"}]});
    let (child, origin, id, mut calls, _requests) =
        start(profile.path(), assets.path(), response, false, false).await;
    let mut mux = socket(&origin, "events.mux").await;
    let model = loaded(&origin, &id, &mut calls, false).await;
    call(
        &model,
        "text-result",
        mcp::TOOL,
        json!({"city":"Hue"}),
        false,
    )
    .await;
    drop(model);
    approve(&origin, &id, &mut mux).await;
    let after = next(&mut calls).await;
    assert_eq!(after.payload["messages"].as_array().unwrap().last().unwrap()["content"],
        "alpha\nbeta\nResource link: guide (https://example.invalid/guide)\n[audio result unsupported: audio/wav; raw audio data remains available to programmatic callers]");
    after.answer("Ordered text.").await;
    ended(&mut mux).await;
    stop(child).await;
}
