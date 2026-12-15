//! Exercise resource paging and binary projections through an HTTP MCP connection.

use super::*;
use http_body_util::Full;

const BLOB: &str = "UHJpdmF0ZSByZXNvdXJjZSBieXRlcw==";
const PAGE: &str = "second+/= page";
const MANUAL: &str = "manual+/= page";

async fn server() -> (String, mpsc::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/mcp?resources=query",
        listener.local_addr().unwrap()
    );
    let (requests, observed) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let requests = requests.clone();
            tokio::spawn(async move {
                let service = service_fn(move |req: Request<Incoming>| {
                    let requests = requests.clone();
                    async move {
                        let empty = |status| {
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .status(status)
                                    .body(Full::default())
                                    .unwrap(),
                            )
                        };
                        assert_eq!(req.headers()["authorization"], "Bearer fixture-private-mcp");
                        assert_eq!(
                            req.uri().path_and_query().unwrap().as_str(),
                            "/mcp?resources=query"
                        );
                        if req.method() != "POST" {
                            return empty(405);
                        }
                        let data: Value = serde_json::from_slice(
                            &req.into_body().collect().await.unwrap().to_bytes(),
                        )
                        .unwrap();
                        requests.send(data.clone()).await.unwrap();
                        let reply = match data["method"].as_str().unwrap() {
                            "initialize" => json!({"protocolVersion":"2025-11-25",
                                "serverInfo":{"name":"fixture","version":"1"},
                                "capabilities":{"resources":{},"tools":{}}}),
                            "notifications/initialized" => return empty(202),
                            "tools/list" => json!({"tools":[]}),
                            "resources/list" => match data["params"]["cursor"].as_str() {
                                None => {
                                    json!({"resources":[{"uri":"fixture://guide","name":"Guide","mimeType":"text/plain"}],"nextCursor":PAGE})
                                }
                                Some(PAGE) => {
                                    json!({"resources":[{"uri":"fixture://appendix","name":"Appendix","mimeType":"text/plain"}]})
                                }
                                Some(MANUAL) => {
                                    json!({"resources":[{"uri":"fixture://manual","name":"Manual page"}],"nextCursor":"manual-next"})
                                }
                                cursor => panic!("unexpected resources cursor {cursor:?}"),
                            },
                            "resources/templates/list" => match data["params"]["cursor"].as_str() {
                                None => {
                                    json!({"resourceTemplates":[{"uriTemplate":"fixture://guide/{id}","name":"Guide template"}],"nextCursor":PAGE})
                                }
                                Some(PAGE) => {
                                    json!({"resourceTemplates":[{"uriTemplate":"fixture://appendix/{id}","name":"Appendix template"}]})
                                }
                                Some(MANUAL) => {
                                    json!({"resourceTemplates":[{"uriTemplate":"fixture://manual/{id}","name":"Manual template page"}],"nextCursor":"manual-next"})
                                }
                                cursor => panic!("unexpected templates cursor {cursor:?}"),
                            },
                            "resources/read" => {
                                assert_eq!(data["params"]["uri"], "fixture://guide");
                                json!({"contents":[
                                    {"uri":"fixture://guide","mimeType":"text/plain","text":"Guide body"},
                                    {"uri":"fixture://guide","mimeType":"application/octet-stream","blob":BLOB}
                                ]})
                            }
                            method => panic!("unexpected MCP method {method}"),
                        };
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(
                                    json!({"jsonrpc":"2.0","id":data["id"],"result":reply})
                                        .to_string(),
                                )))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    (url, observed)
}

async fn start(
    profile: &Path,
    assets: &Path,
    code: bool,
) -> (
    Child,
    String,
    String,
    mpsc::Receiver<ModelCall>,
    mpsc::Receiver<Value>,
) {
    fs::write(assets.join("index.html"), "<title>MCP resources</title>").unwrap();
    let (url, requests) = server().await;
    let (endpoint, calls) = start_model().await;
    private_document(&profile.join("settings.yaml"), &json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":["text"]}],"retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},
        "tools":{"mode":if code {"code"} else {"native"}},
        "mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http", "url":url,
            "headers":{"authorization":"Bearer fixture-private-mcp"}}]}
    }).to_string());
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let created = rpc(&origin, "session.create", "create", json!({"cwd":assets})).await;
    let id = created["value"]["sessionId"].as_str().unwrap().to_owned();
    (child, origin, id, calls, requests)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn result(model: &ModelCall, id: &str) -> String {
    model.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["role"] == "tool" && row["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn resource_result(model: &ModelCall, id: &str) -> Value {
    let text = result(model, id);
    serde_json::from_str(text.strip_prefix("MCP server: fixture\n").unwrap()).unwrap()
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mcp_resources_preserve_explicit_pages_and_redact_binary_provider_text() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (child, origin, id, mut calls, mut requests) =
        start(profile.path(), assets.path(), false).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "prompt",
            prompt(&id, "Read MCP resources")
        )
        .await["ok"],
        true
    );
    let model = next(&mut calls).await;
    mcp::tool_call(
        &model,
        "missing",
        "list_mcp_resources",
        json!({"server":"absent"}),
    )
    .await;
    drop(model);
    let model = next(&mut calls).await;
    assert_eq!(
        result(&model, "missing"),
        "MCP resource server is not available in this session."
    );
    assert!(requests.try_recv().is_err());

    mcp::tool_call(
        &model,
        "all",
        "list_mcp_resources",
        json!({"server":"fixture"}),
    )
    .await;
    drop(model);
    let model = next(&mut calls).await;
    let all = resource_result(&model, "all");
    assert_eq!(all["resources"].as_array().unwrap().len(), 2);
    assert_eq!(all["resources"][0]["uri"], "fixture://guide");
    assert_eq!(all["resources"][1]["uri"], "fixture://appendix");
    assert!(all.get("nextCursor").is_none_or(Value::is_null));

    mcp::tool_call(
        &model,
        "page",
        "list_mcp_resources",
        json!({"server":"fixture","cursor":MANUAL}),
    )
    .await;
    drop(model);
    let model = next(&mut calls).await;
    let page = resource_result(&model, "page");
    assert_eq!(page["resources"].as_array().unwrap().len(), 1);
    assert_eq!(page["resources"][0]["uri"], "fixture://manual");
    assert_eq!(page["nextCursor"], "manual-next");

    mcp::tool_call(
        &model,
        "templates",
        "list_mcp_resource_templates",
        json!({"server":"fixture"}),
    )
    .await;
    drop(model);
    let model = next(&mut calls).await;
    let templates = resource_result(&model, "templates");
    assert_eq!(templates["resourceTemplates"].as_array().unwrap().len(), 2);
    assert_eq!(
        templates["resourceTemplates"][1]["uriTemplate"],
        "fixture://appendix/{id}"
    );
    assert!(templates.get("nextCursor").is_none_or(Value::is_null));

    mcp::tool_call(
        &model,
        "template-page",
        "list_mcp_resource_templates",
        json!({"server":"fixture","cursor":MANUAL}),
    )
    .await;
    drop(model);
    let model = next(&mut calls).await;
    let template_page = resource_result(&model, "template-page");
    assert_eq!(
        template_page["resourceTemplates"].as_array().unwrap().len(),
        1
    );
    assert_eq!(template_page["nextCursor"], "manual-next");

    mcp::tool_call(
        &model,
        "read",
        "read_mcp_resource",
        json!({"server":"fixture","uri":"fixture://guide"}),
    )
    .await;
    drop(model);
    let model = next(&mut calls).await;
    let read = resource_result(&model, "read");
    assert_eq!(read["contents"][0]["text"], "Guide body");
    assert_eq!(
        read["contents"][1]["blob"],
        format!(
            "[binary resource: {} base64 characters; available to programmatic callers]",
            BLOB.len()
        )
    );
    assert!(!result(&model, "read").contains(BLOB));
    let fields = |value: &Value, key: &str, field: &str| {
        value[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[field].clone())
            .collect::<Vec<_>>()
    };
    let observed = json!({
        "resources": fields(&all, "resources", "uri"),
        "resourcePage": {"uri":page["resources"][0]["uri"],"nextCursor":page["nextCursor"]},
        "templates": fields(&templates, "resourceTemplates", "uriTemplate"),
        "templatePage": {"uriTemplate":template_page["resourceTemplates"][0]["uriTemplate"],"nextCursor":template_page["nextCursor"]},
        "read": {"text":read["contents"][0]["text"],"blob":read["contents"][1]["blob"]}
    });
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-mcp-resources.json"))
            .unwrap()
    );
    model
        .answer("Read both resource pages and the guide.")
        .await;
    ended(&mut mux).await;

    let mut observed = Vec::new();
    while let Ok(request) = requests.try_recv() {
        if request["method"] == "resources/list" || request["method"] == "resources/templates/list"
        {
            observed.push(json!({"method":request["method"],"cursor":request["params"]["cursor"]}));
        }
    }
    assert_eq!(
        observed,
        json!([
            {"method":"resources/list","cursor":null},
            {"method":"resources/list","cursor":PAGE},
            {"method":"resources/list","cursor":MANUAL},
            {"method":"resources/templates/list","cursor":null},
            {"method":"resources/templates/list","cursor":PAGE},
            {"method":"resources/templates/list","cursor":MANUAL}
        ])
        .as_array()
        .unwrap()
        .clone()
    );
    let history = history_events(
        &rpc(
            &origin,
            "session.history",
            "history",
            json!({"sessionId":id}),
        )
        .await,
    );
    assert!(!serde_json::to_string(&history).unwrap().contains(BLOB));
    assert!(!history.iter().any(|row| matches!(
        row["type"].as_str(),
        Some("approval/asked" | "approval/decided")
    )));
    stop(child).await;
}

#[tokio::test]
async fn mcp_resource_code_dispatch_retains_canonical_binary_contents() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (child, origin, id, mut calls, _requests) =
        start(profile.path(), assets.path(), true).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "prompt",
            prompt(&id, "Inspect the MCP resource")
        )
        .await["ok"],
        true
    );
    let model = next(&mut calls).await;
    mcp::tool_call(&model, "canonical", "run_code", json!({
        "description":"Inspect binary resource metadata",
        "code":"const value = await tools.read_mcp_resource({server:'fixture',uri:'fixture://guide'}); return {text:value.contents[0].text,blobBytes:value.contents[1].blob.length,mimeType:value.contents[1].mimeType};"
    })).await;
    drop(model);
    let model = next(&mut calls).await;
    let value: Value = serde_json::from_str(&result(&model, "canonical")).unwrap();
    assert_eq!(
        value,
        json!({"text":"Guide body","blobBytes":BLOB.len(),"mimeType":"application/octet-stream"})
    );
    model
        .answer("Inspected canonical binary resource metadata.")
        .await;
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
        .find(|row| {
            row["type"] == "tool/code-dispatch" && row["data"]["name"] == "read_mcp_resource"
        })
        .unwrap();
    assert!(dispatch.to_string().contains("binary resource"));
    assert!(!serde_json::to_string(&history).unwrap().contains(BLOB));
    assert!(!history.iter().any(|row| matches!(
        row["type"].as_str(),
        Some("approval/asked" | "approval/decided")
    )));
    stop(child).await;
}
