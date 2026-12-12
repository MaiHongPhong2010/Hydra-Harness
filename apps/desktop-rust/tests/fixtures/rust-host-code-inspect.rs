//! Select authentic Code images explicitly while preserving nested results and image occurrence order.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

fn png(width: u32) -> Vec<u8> {
    let image = RgbImage::from_raw(width, 1, [255, 0, 0].repeat(width as usize)).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn program(call: ModelCall, id: &str, code: &str) {
    mcp::tool_call(
        &call,
        id,
        "run_code",
        json!({"description":"Inspect selected native images","code":code}),
    )
    .await;
}

async fn approve(origin: &str, session: &str, mux: &mut WebSocketStream<TcpStream>) {
    let pending = mcp::pending(mux).await;
    assert_eq!(
        mcp::approval(origin, &pending, "allowed-once", &json!(session)).await["accepted"],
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

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "inspect-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    history_events(&response)
}

fn result<'a>(rows: &'a [Value], call: &str) -> &'a Value {
    &rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result" && row["data"]["message"]["source"]["callId"] == call
        })
        .unwrap()["data"]["message"]["content"][0]
}

fn refs(content: &Value) -> Vec<Value> {
    content
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part["type"] == "image")
        .map(|part| part["attachment"].clone())
        .collect()
}

fn images(call: &ModelCall) -> Vec<Vec<u8>> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| row["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "image_url")
        .map(|part| {
            STANDARD
                .decode(
                    part["image_url"]["url"]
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

fn assert_wire(call: &ModelCall, expected: &[&[u8]]) {
    let actual = images(call);
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected) {
        assert_eq!(
            image::load_from_memory(actual).unwrap().to_rgba8(),
            image::load_from_memory(expected).unwrap().to_rgba8()
        );
        if image::load_from_memory(expected).unwrap().width() == 2 {
            assert_eq!(actual.as_slice(), *expected);
        }
        if *expected == STANDARD.decode(PNG).unwrap().as_slice() {
            assert_eq!(actual, &STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap());
        }
    }
}

fn text(block: &Value) -> String {
    block["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect()
}

fn kinds(block: &Value) -> Vec<&str> {
    block["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["type"].as_str().unwrap())
        .collect()
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    start_command(command).await
}

#[tokio::test]
async fn code_inspect_selects_only_current_authentic_images_with_order_duplicates_and_error_output()
{
    let mut observed = Vec::new();
    for mapped in [true, false] {
        let profile = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        fs::write(
            assets.path().join("index.html"),
            "<title>Explicit Code inspection</title>",
        )
        .unwrap();
        let local = png(2);
        let unused = png(3);
        fs::write(work.path().join("local.png"), &local).unwrap();
        let remote = STANDARD.decode(PNG).unwrap();
        let response = json!({"content":[{"type":"text","text":"canonical remote"},
            {"type":"image","mimeType":"image/png","data":PNG},
            {"type":"image","mimeType":"image/png","data":STANDARD.encode(&unused)}]});
        let (url, _requests) = mcp::mcp_server_result(response).await;
        let (endpoint, mut calls) = start_model().await;
        private_document(&profile.path().join("settings.yaml"),&json!({
            "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
                "models":[{"id":MODEL_ID,"input":["text","image"]}],"retryPolicy":{"mode":"normal","maxRetries":0}}}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID},
            "mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http","url":url,
                "headers":{"authorization":"Bearer fixture-private-mcp"}}]}
        }).to_string());
        let (child, origin) = start(profile.path(), assets.path()).await;
        let session = if mapped {
            "code-inspect-mapped"
        } else {
            "code-inspect-unmapped"
        };
        let mut create = json!({"sessionId":session,"agentPreset":"code","cwd":work.path()});
        if mapped {
            let workspace = rpc(
                &origin,
                "workspace.create",
                "inspect-workspace",
                json!({"path":work.path()}),
            )
            .await;
            assert_eq!(workspace["ok"], true, "{workspace}");
            create = json!({"sessionId":session,"agentPreset":"code","workspaceId":workspace["value"]["workspace"]["workspaceId"]});
        }
        assert_eq!(
            rpc(&origin, "session.create", "inspect-create", create).await["ok"],
            true
        );
        let mut mux = socket(&origin, "events.mux").await;
        assert_eq!(
            rpc(
                &origin,
                "session.prompt",
                "inspect-prompt",
                prompt(session, "Inspect only images selected by the program.")
            )
            .await["ok"],
            true
        );
        program(
            next(&mut calls).await,
            "inspect-search",
            "return await tools.capability_search({query:'weather'});",
        )
        .await;
        program(
            next(&mut calls).await,
            "inspect-load",
            &format!(
                "return await tools.capability_load({{names:[{}]}});",
                json!(mcp::TOOL)
            ),
        )
        .await;
        let ready = next(&mut calls).await;
        assert_wire(&ready, &[]);
        if !mapped {
            program(ready,"inspect-fallback","const remote = await tools.mcp__fixture__lookup({city:'Hue'}); inspect(remote); return {hasPath:typeof remote.content[1].path==='string',hasAttachment:!!remote.content[1].attachment};").await;
            approve(&origin, session, &mut mux).await;
            let after = next(&mut calls).await;
            assert_wire(&after, &[&remote, &unused]);
            let rows = history(&origin, session).await;
            let block = result(&rows, "inspect-fallback");
            assert!(refs(&block["content"]).is_empty());
            assert!(
                text(block).contains("\"hasPath\":false")
                    && text(block).contains("\"hasAttachment\":false")
            );
            let nested = rows
                .iter()
                .find(|row| {
                    row["type"] == "tool/code-dispatch"
                        && row["data"]["parentCallId"] == "inspect-fallback"
                })
                .unwrap();
            let fallback = rows
                .iter()
                .find(|row| {
                    row["type"] == "user/message" && row["data"]["source"]["kind"] == "ptc-mode"
                })
                .unwrap();
            assert_eq!(fallback["data"]["content"], nested["data"]["content"]);
            after.answer("Fallback remains visible.").await;
            ended(&mut mux).await;
            let saved = history(&origin, session).await;
            stop(child).await;
            let (child, origin) = start(profile.path(), assets.path()).await;
            assert_eq!(history(&origin, session).await, saved);
            observed.push(json!({"case":"unmapped","outerImages":0,"fallbackImages":refs(&fallback["data"]["content"]).len(),"fallbackContentUnchanged":true,"historyUnchangedAfterRestart":true}));
            stop(child).await;
            continue;
        }
        program(ready,"inspect-collect","const local = await tools.read_image({file_path:'local.png'}); await tools.mcp__fixture__lookup({city:'Hue'}); print(local); return local;").await;
        approve(&origin, session, &mut mux).await;
        let collected = next(&mut calls).await;
        assert_wire(&collected, &[]);
        let rows = history(&origin, session).await;
        let collected_block = result(&rows, "inspect-collect");
        assert_eq!(kinds(collected_block), vec!["text"]);
        let serialized = text(collected_block);
        let descriptors = serde_json::Deserializer::from_str(&serialized)
            .into_iter::<Value>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(descriptors.len(), 2);
        assert_eq!(descriptors[0], descriptors[1]);
        let stale = descriptors[0].clone();
        program(collected,"inspect-selected","const local = await tools.read_image({file_path:'local.png'}); const remote = await tools.mcp__fixture__lookup({city:'Hue'}); inspect({nested:[remote.content[1],local,remote.content[1]]}); return 'selected';").await;
        approve(&origin, session, &mut mux).await;
        let selected = next(&mut calls).await;
        assert_wire(&selected, &[&remote, &local, &remote]);
        let rows = history(&origin, session).await;
        let selected_block = result(&rows, "inspect-selected");
        assert_eq!(
            kinds(selected_block),
            vec!["text", "image", "image", "image", "text"]
        );
        assert_eq!(selected_block["isError"], false);
        assert!(text(selected_block).contains("nested"));
        let selected_refs = refs(&selected_block["content"]);
        assert_eq!(selected_refs[0], selected_refs[2]);
        assert_ne!(
            selected_refs[0]["attachmentId"],
            selected_refs[1]["attachmentId"]
        );
        let nested = rows
            .iter()
            .find(|row| {
                row["type"] == "tool/code-dispatch"
                    && row["data"]["parentCallId"] == "inspect-selected"
                    && row["data"]["name"] == mcp::TOOL
            })
            .unwrap();
        let nested_refs = refs(&nested["data"]["content"]);
        assert_eq!(nested_refs.len(), 2);
        assert_eq!(nested_refs[0], selected_refs[0]);
        assert!(!selected_refs.contains(&nested_refs[1]));
        program(selected,"inspect-untrusted",&format!("const local = await tools.read_image({{file_path:'local.png'}}); inspect({{path:local.path,attachment:local.attachment}},JSON.parse(JSON.stringify(local)),{}); return 'untrusted descriptors stayed text';",stale)).await;
        let rejected = next(&mut calls).await;
        assert_wire(&rejected, &[&remote, &local, &remote]);
        let rows = history(&origin, session).await;
        assert_eq!(kinds(result(&rows, "inspect-untrusted")), vec!["text"]);
        assert_eq!(result(&rows, "inspect-untrusted")["isError"], false);
        program(rejected,"inspect-error","const local = await tools.read_image({file_path:'local.png'}); inspect(local); throw new Error('inspection-failure');").await;
        let failed = next(&mut calls).await;
        assert_wire(&failed, &[&remote, &local, &remote, &local]);
        let rows = history(&origin, session).await;
        let error = result(&rows, "inspect-error");
        assert_eq!(error["isError"], true);
        assert_eq!(kinds(error), vec!["text", "image"]);
        assert!(error["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("inspection-failure"));
        assert_eq!(refs(&error["content"]), vec![selected_refs[1].clone()]);
        assert!(!rows.iter().any(
            |row| row["type"] == "user/message" && row["data"]["source"]["kind"] == "ptc-mode"
        ));
        failed.answer("Explicit inspection completed.").await;
        ended(&mut mux).await;
        let saved = history(&origin, session).await;
        stop(child).await;
        let (child, origin) = start(profile.path(), assets.path()).await;
        assert_eq!(history(&origin, session).await, saved);
        let normalized_remote = STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap();
        for (attachment, source, bytes, mime) in [
            (
                &selected_refs[0],
                remote.as_slice(),
                normalized_remote.as_slice(),
                "image/webp",
            ),
            (
                &selected_refs[1],
                local.as_slice(),
                local.as_slice(),
                "image/png",
            ),
            (
                &nested_refs[1],
                unused.as_slice(),
                unused.as_slice(),
                "image/png",
            ),
        ] {
            assert_eq!(attachment["mediaType"], mime);
            assert_eq!(attachment["bytes"], bytes.len());
            assert_eq!(
                image::load_from_memory(bytes).unwrap().to_rgba8(),
                image::load_from_memory(source).unwrap().to_rgba8()
            );
            let fetched = rpc(
                &origin,
                "session.attachment",
                attachment["attachmentId"].as_str().unwrap(),
                json!({"sessionId":session,"attachmentId":attachment["attachmentId"]}),
            )
            .await;
            assert_eq!(
                fetched["value"],
                json!({"attachment":attachment,"data":STANDARD.encode(bytes)})
            );
        }
        observed.push(json!({"case":"mapped","printReturnImages":0,"selectedBlocks":kinds(selected_block),"selectedImageWidths":selected_refs.iter().map(|reference|reference["width"].clone()).collect::<Vec<_>>(),"duplicatesPreserved":true,"unselectedNestedImages":1,"untrustedImages":0,"staleSerializedDescriptorImages":0,"errorBlocks":kinds(error),"imageAfterRunError":true,"historyUnchangedAfterRestart":true,"canonicalBytesVerified":true}));
        stop(child).await;
    }
    assert_eq!(
        json!(observed),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-code-inspect.json"))
            .unwrap()
    );
}
