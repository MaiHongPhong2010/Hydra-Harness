//! Exercise lazy MCP discovery and the packaged Web approval protocol.

use super::*;
use http_body_util::Full;

pub(super) const TOOL: &str = "mcp__fixture__lookup";
const CONTROLS: [&str; 37] = [
    "todo_write",
    "capability_search",
    "capability_load",
    "capability_unload",
    "capability_status",
    "skill_search",
    "skill",
    "job_list",
    "job_output",
    "job_kill",
    "get_goal",
    "create_goal",
    "update_goal",
    "web_search",
    "web_fetch",
    "subagent",
    "subagent_fork",
    "send_message",
    "list_agents",
    "wait_agent",
    "cordis_inspect",
    "session_version_list",
    "session_version_read",
    "ask_user_question",
    "list_mcp_resources",
    "list_mcp_resource_templates",
    "read_mcp_resource",
    "schedule_create",
    "schedule_list",
    "schedule_view",
    "schedule_edit",
    "workflow",
    "ralph",
    "gemini_web_retrieve",
    "image_generate",
    "image_generate_google",
    "video_generate",
];

pub(super) async fn mcp_server() -> (String, mpsc::Receiver<Value>) {
    mcp_server_answer("Hue: sunny").await
}

pub(super) async fn mcp_server_answer(answer: &'static str) -> (String, mpsc::Receiver<Value>) {
    mcp_server_content(json!([{"type":"text","text":answer}])).await
}

pub(super) async fn mcp_server_content(content: Value) -> (String, mpsc::Receiver<Value>) {
    mcp_server_result(json!({"content":content,"isError":false})).await
}

pub(super) async fn mcp_server_result(result: Value) -> (String, mpsc::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/mcp?fixture=query",
        listener.local_addr().unwrap()
    );
    let (requests, observed) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let requests = requests.clone();
            let result = result.clone();
            tokio::spawn(async move {
                let service = service_fn(move |req: Request<Incoming>| {
                    let requests = requests.clone();
                    let result = result.clone();
                    async move {
                        let json = |status, value: Value| {
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .status(status)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(value.to_string())))
                                    .unwrap(),
                            )
                        };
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
                            "/mcp?fixture=query"
                        );
                        if req.method() != "POST" {
                            return empty(405);
                        }
                        let data: Value = serde_json::from_slice(
                            &req.into_body().collect().await.unwrap().to_bytes(),
                        )
                        .unwrap();
                        let method = data["method"].as_str().unwrap();
                        requests.send(data.clone()).await.unwrap();
                        let reply = match method {
                            "initialize" => json!({"protocolVersion":"2025-11-25",
                                "serverInfo":{"name":"fixture","version":"1"},"capabilities":{"tools":{}}}),
                            "tools/list" if data["params"]["cursor"] == "second" => json!({
                                "tools":[{"name":"lookup","description":"Find weather forecasts",
                                "inputSchema":{"type":"object","properties":{"city":{"type":"string"}}}}]
                            }),
                            "tools/list" => {
                                json!({"nextCursor":"second","tools":[{"name":"math","description":"Arithmetic",
                                "inputSchema":{"type":"object"}}]})
                            }
                            "tools/call" => {
                                assert_eq!(data["params"]["name"], "lookup");
                                assert_eq!(data["params"]["arguments"], json!({"city":"Hue"}));
                                result.clone()
                            }
                            "notifications/initialized" => return empty(202),
                            _ => {
                                return json(
                                    200,
                                    json!({"jsonrpc":"2.0","id":data["id"],
                                "error":{"code":-32601,"message":"Method not found"}}),
                                )
                            }
                        };
                        json(200, json!({"jsonrpc":"2.0","id":data["id"],"result":reply}))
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

pub(super) async fn tool_call(model: &ModelCall, id: &str, name: &str, args: Value) {
    tool_batch(model, &[(id, name, args)]).await;
}

async fn tool_batch(model: &ModelCall, calls: &[(&str, &str, Value)]) {
    let calls: Vec<_> = calls.iter().enumerate().map(|(index, (id, name, args))|
        json!({"index":index,"id":id,"function":{"name":name,"arguments":args.to_string()}})
    ).collect();
    model
        .event(json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]}))
        .await;
    model.send("data: [DONE]\n\n").await;
}

#[tokio::test]
async fn discovered_tools_are_selected_at_step_boundaries_and_expire_at_turn_end() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Capability selection</title>",
    )
    .unwrap();
    let (url, mut requests) = mcp_server().await;
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http",
            "url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let mut mux = socket(&origin, "events.mux").await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    assert_eq!(created["ok"], true);
    let session = created["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "turn1",
            prompt(session, "use weather")
        )
        .await["ok"],
        true
    );

    let first = receive_call(&mut calls).await;
    assert_eq!(offered(&first), CONTROLS.map(|name| json!(name)));
    tool_batch(
        &first,
        &[
            ("search", "capability_search", json!({"query":"weather"})),
            ("early-load", "capability_load", json!({"names":[TOOL]})),
        ],
    )
    .await;
    let searched = receive_call(&mut calls).await;
    assert_eq!(offered(&searched), offered(&first));
    tool_batch(
        &searched,
        &[
            ("load", "capability_load", json!({"names":[TOOL]})),
            ("early-call", TOOL, json!({"city":"Hue"})),
        ],
    )
    .await;
    let loaded = receive_call(&mut calls).await;
    assert_eq!(offered(&loaded).last(), Some(&json!(TOOL)));
    tool_batch(
        &loaded,
        &[
            ("unload", "capability_unload", json!({"names":[TOOL]})),
            ("status-before", "capability_status", json!({})),
        ],
    )
    .await;
    let unloaded = receive_call(&mut calls).await;
    assert_eq!(offered(&unloaded), offered(&first));
    tool_batch(
        &unloaded,
        &[
            ("unloaded-call", TOOL, json!({"city":"Hue"})),
            ("status-after", "capability_status", json!({})),
            ("reload", "capability_load", json!({"names":[TOOL]})),
        ],
    )
    .await;
    let reloaded = receive_call(&mut calls).await;
    assert_eq!(offered(&reloaded), offered(&loaded));
    reloaded.finish().await;
    turn_ended(&mut mux).await;

    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "turn2",
            prompt(session, "use weather again")
        )
        .await["ok"],
        true
    );
    let next = receive_call(&mut calls).await;
    assert_eq!(offered(&next), offered(&first));
    tool_call(
        &next,
        "expired-load",
        "capability_load",
        json!({"names":[TOOL]}),
    )
    .await;
    let next = receive_call(&mut calls).await;
    assert_eq!(offered(&next), offered(&first));
    next.finish().await;
    turn_ended(&mut mux).await;
    assert!(!std::iter::from_fn(|| requests.try_recv().ok())
        .any(|request| request["method"] == "tools/call"));

    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    let events = history_events(&history);
    let facts: Vec<_> = events
        .iter()
        .filter_map(|event| {
            let data = &event["data"];
            match event["type"].as_str()? {
                "request/header" => {
                    let schemas = data["header"]["tools"].as_array().unwrap();
                    Some(json!([
                        "offered",
                        schemas.iter().any(|schema| schema["name"] == TOOL)
                    ]))
                }
                "tool/result" => {
                    let message = &data["message"];
                    let block = &message["content"][0];
                    let text = block["content"][0]["text"].as_str().unwrap();
                    let result: Value = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
                    Some(json!([
                        message["source"]["callId"],
                        block["isError"],
                        result
                    ]))
                }
                _ => None,
            }
        })
        .collect();
    let snapshot = json!(facts);
    assert_eq!(
        snapshot,
        serde_json::from_slice::<Value>(
            &fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/snapshots/native-mcp-capabilities.json"),
            )
            .unwrap(),
        )
        .unwrap(),
        "ACTUAL native-mcp-capabilities.json\n{}\nEND ACTUAL native-mcp-capabilities.json",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );
    stop(child).await;
}

pub(super) async fn load_weather(model: &ModelCall) {
    tool_call(model, "load", "capability_load", json!({"names":[TOOL]})).await;
}

fn offered(model: &ModelCall) -> Vec<Value> {
    model.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].clone())
        .collect()
}

async fn receive_call(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

pub(super) async fn approval(origin: &str, frame: &Value, outcome: &str, session: &Value) -> Value {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .post(format!("{origin}/api/respond"))
        .header("origin", origin)
        .json(
            &json!({"type":"client-response","rpcId":frame["rpcId"],"result":{"ok":true,"value":{
                "sessionId":session,"approvalId":frame["payload"]["approvalId"],"outcome":outcome
            }}}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

pub(super) async fn pending(mux: &mut WebSocketStream<TcpStream>) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = next_envelope(mux).await;
            if frame["method"] == "approval/requested" {
                return frame;
            }
        }
    })
    .await
    .unwrap()
}

async fn turn_ended(mux: &mut WebSocketStream<TcpStream>) -> Value {
    timeout(WAIT, async {
        loop {
            let event = next_event(mux).await;
            if event["type"] == "turn/end" {
                return event;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn external_tools_are_discovered_on_demand_and_require_a_durable_approval() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let settings = profile.path().join("settings.yaml");
    fs::write(web.path().join("index.html"), "<title>Native MCP</title>").unwrap();
    let (url, mut requests) = mcp_server().await;
    private_document(&settings, &format!("mcp-servers:\n  servers:\n    - name: fixture\n      enabled: true\n      transport: streamable-http\n      url: '{url}'\n      headers:\n        authorization: 'Bearer fixture-private-mcp'\n    - name: disabled\n      enabled: false\n"));
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let session = &opened["value"]["sessionId"];
    let id = session.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    let mut steps = Vec::new();
    let mut completed_tool_calls = 0;
    let mut weather_ids = std::collections::HashSet::new();
    for outcome in ["rejected", "allowed-once", "cancelled", "disabled"] {
        let admitted = rpc(
            &origin,
            "session.prompt",
            outcome,
            prompt(id, "weather in Hue"),
        )
        .await;
        assert_eq!(admitted["ok"], true, "{admitted}");
        let first = receive_call(&mut calls).await;
        assert_eq!(offered(&first), CONTROLS.map(|name| json!(name)));
        assert!(requests.try_recv().is_err());
        tool_call(
            &first,
            "search",
            "capability_search",
            json!({"query":"weather"}),
        )
        .await;
        let searched = receive_call(&mut calls).await;
        assert_eq!(offered(&searched), CONTROLS.map(|name| json!(name)));
        let mut listed = Vec::new();
        while let Ok(request) = requests.try_recv() {
            if request["method"] == "tools/list" {
                listed.push(request);
            }
        }
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[1]["params"]["cursor"], "second");
        load_weather(&searched).await;
        let second = receive_call(&mut calls).await;
        let mut loaded = offered(&first);
        loaded.push(json!(TOOL));
        assert_eq!(offered(&second), loaded);
        assert!(requests.try_recv().is_err());
        tool_call(&second, "weather", TOOL, json!({"city":"Hue"})).await;
        let frame = pending(&mut mux).await;
        assert_eq!(frame["payload"]["toolName"], TOOL);
        assert!(requests.try_recv().is_err());
        let mut reconnect = socket(&origin, "events.mux").await;
        assert_eq!(pending(&mut reconnect).await, frame);
        assert_eq!(
            approval(&origin, &frame, "allowed-once", &json!("wrong session")).await,
            json!({"accepted":false,"reason":"bad-response"})
        );
        if outcome == "cancelled" {
            assert_eq!(
                rpc(
                    &origin,
                    "session.cancel",
                    "cancel",
                    json!({"sessionId":session})
                )
                .await["ok"],
                true
            );
            assert_eq!(
                turn_ended(&mut mux).await["data"]["reason"]["kind"],
                "aborted"
            );
            assert!(requests.try_recv().is_err());
            continue;
        }
        if outcome == "disabled" {
            private_document(&settings, "mcp-servers:\n  servers: []\n");
        }
        let decision = if outcome == "disabled" {
            "allowed-once"
        } else {
            outcome
        };
        assert_eq!(
            approval(&origin, &frame, decision, session).await,
            json!({"accepted":true})
        );
        assert_eq!(
            approval(&origin, &frame, decision, session).await,
            json!({"accepted":false,"reason":"not-pending"})
        );
        let third = receive_call(&mut calls).await;
        let messages = third.payload["messages"].as_array().unwrap();
        let result = messages.last().unwrap();
        assert_eq!(result["role"], "tool");
        let assistant_id = &messages[messages.len() - 2]["tool_calls"][0]["id"];
        assert_eq!(result["tool_call_id"], *assistant_id);
        assert!(weather_ids.insert(assistant_id.as_str().unwrap().to_owned()));
        if outcome == "allowed-once" {
            assert_eq!(requests.try_recv().unwrap()["method"], "tools/call");
            completed_tool_calls += 1;
            assert!(result["content"].as_str().unwrap().contains("Hue: sunny"));
        } else if outcome == "rejected" {
            assert_eq!(result["content"], "User rejected the tool call");
        } else {
            assert_eq!(
                offered(&third),
                [
                    "todo_write",
                    "skill_search",
                    "skill",
                    "job_list",
                    "job_output",
                    "job_kill",
                    "get_goal",
                    "create_goal",
                    "update_goal",
                    "web_search",
                    "web_fetch",
                    "subagent",
                    "subagent_fork",
                    "send_message",
                    "list_agents",
                    "wait_agent",
                    "cordis_inspect",
                    "session_version_list",
                    "session_version_read",
                    "ask_user_question",
                    "schedule_create",
                    "schedule_list",
                    "schedule_view",
                    "schedule_edit",
                    "workflow",
                    "ralph",
                    "gemini_web_retrieve",
                    "image_generate",
                    "image_generate_google",
                    "video_generate",
                ]
                .map(|name| json!(name))
            );
            assert!(result["content"]
                .as_str()
                .unwrap()
                .contains("settings changed"));
        }
        assert!(requests.try_recv().is_err());
        let text = result["content"].as_str().unwrap();
        let output = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!(text));
        steps.push(
            json!({"initial":offered(&first),"afterSearch":offered(&searched),"afterLoad":offered(&second),"result":output}),
        );
        third.finish().await;
        turn_ended(&mut mux).await;
    }
    let history = rpc(
        &origin,
        "session.history",
        "log",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    let events = history_events(&history);
    let decisions: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "approval/decided")
        .map(|event| event["data"]["outcome"].clone())
        .collect();
    assert_eq!(completed_tool_calls, 1);
    assert!(!history.to_string().contains("fixture-private-mcp"));
    let snapshot = json!({"decisions":decisions,"turns":steps});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-mcp-turn.json")
            )
            .unwrap()
        )
        .unwrap(),
        "ACTUAL native-mcp-turn.json\n{}\nEND ACTUAL native-mcp-turn.json",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );

    let resumed_settings = json!({"mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http",
            "url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}});
    private_document(&settings, &resumed_settings.to_string());
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "interrupt",
            prompt(id, "weather again")
        )
        .await["ok"],
        true
    );
    let first = receive_call(&mut calls).await;
    tool_call(
        &first,
        "search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = receive_call(&mut calls).await;
    load_weather(&searched).await;
    let second = receive_call(&mut calls).await;
    tool_call(&second, "weather", TOOL, json!({"city":"Hue"})).await;
    let interrupted = pending(&mut mux).await;
    crash(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        approval(&origin, &interrupted, "allowed-once", session).await,
        json!({"accepted":false,"reason":"not-pending"})
    );
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "reopen",
            json!({"sessionId":session})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "new-turn",
            prompt(id, "what happened?")
        )
        .await["ok"],
        true
    );
    let next = receive_call(&mut calls).await;
    assert!(next.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool"
            && message["content"] == "Host stopped before the tool reported an outcome"));
    while let Ok(request) = requests.try_recv() {
        assert_ne!(request["method"], "tools/call");
    }
    next.finish().await;
    turn_ended(&mut mux).await;
    let history = rpc(
        &origin,
        "session.history",
        "recovery",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    assert!(history_events(&history)
        .iter()
        .any(|event| event["type"] == "approval/decided"
            && event["data"]["id"] == interrupted["payload"]["approvalId"]
            && event["data"]["outcome"] == "cancelled"));
    stop(child).await;
}

#[tokio::test]
async fn permission_presets_pin_defaults_and_revoke_pending_tool_approval() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native permissions</title>",
    )
    .unwrap();
    let (url, mut requests) = mcp_server().await;
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http",
            "url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let make = |rpc_id| rpc(&origin, "session.create", rpc_id, json!({"cwd":web.path()}));
    let previous = make("old").await["value"]["sessionId"].clone();
    let write = rpc(
        &origin,
        "settings.mutate",
        "default-preset",
        json!({"ns":"permission",
        "ops":[{"op":"set","path":["defaultPreset"],"value":"danger-full-access"}]}),
    )
    .await;
    assert_eq!(write["ok"], true, "{write}");
    let fresh = make("new").await["value"]["sessionId"].clone();
    let history = |session: &Value| {
        rpc(
            &origin,
            "session.history",
            "policy-history",
            json!({"sessionId":session}),
        )
    };
    let projection = |history: Value| {
        history["value"]["projections"]["values"]["permissions"]["currentValue"].clone()
    };
    let prior_preset = projection(history(&previous).await);
    let new_preset = projection(history(&fresh).await);
    let catalog = rpc(
        &origin,
        "commands/list",
        "command-catalog",
        json!({"args":{"agentId":previous}}),
    )
    .await;
    assert_eq!(catalog["value"][0]["name"], "permission");
    let mut mux = socket(&origin, "events.mux").await;
    let mut results = Vec::new();
    let mut wire_systems = Vec::new();
    for (session, interactive) in [(&previous, true), (&fresh, false)] {
        let id = session.as_str().unwrap();
        assert_eq!(
            rpc(
                &origin,
                "session.prompt",
                "weather",
                prompt(id, "weather in Hue")
            )
            .await["ok"],
            true
        );
        let first = receive_call(&mut calls).await;
        assert_eq!(first.payload["messages"][0]["role"], "system");
        let first_system = first.payload["messages"][0]["content"]
            .as_str()
            .unwrap()
            .to_owned();
        let allowed_policy =
            "The user can approve external MCP tool calls one at a time in this chat.";
        let rejected_policy = "This session rejects external MCP tool calls that require approval.";
        assert_eq!(
            first_system.rsplit("\n\n").next(),
            Some(if interactive {
                allowed_policy
            } else {
                rejected_policy
            })
        );
        if interactive {
            first.event(json!({"choices":[{"delta":{"tool_calls":[
                {"index":0,"id":"search","function":{"name":"capability_search","arguments":"{\"query\":\"weather\"}"}},
                {"index":1,"id":"guessed","function":{"name":TOOL,"arguments":"{\"city\":\"Hue\"}"}}
            ]},"finish_reason":"tool_calls"}]})).await;
            first.send("data: [DONE]\n\n").await;
        } else {
            tool_call(
                &first,
                "search",
                "capability_search",
                json!({"query":"weather"}),
            )
            .await;
        }
        let searched = receive_call(&mut calls).await;
        if interactive {
            assert_eq!(
                searched.payload["messages"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()["content"],
                "Unknown tool"
            );
        }
        load_weather(&searched).await;
        let second = receive_call(&mut calls).await;
        tool_call(&second, "weather", TOOL, json!({"city":"Hue"})).await;
        if interactive {
            let frame = pending(&mut mux).await;
            let switch = rpc(&origin, "commands/execute", "settings-switch",
                json!({"args":{"agentId":session,"line":"/permission danger-full-access","images":[]}})).await;
            assert!(switch["value"]["commandId"].is_string(), "{switch}");
            assert_eq!(
                approval(&origin, &frame, "allowed-once", session).await,
                json!({"accepted":false,"reason":"not-pending"})
            );
        }
        let third = receive_call(&mut calls).await;
        let result = third.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .clone();
        assert_eq!(third.payload["messages"][0]["role"], "system");
        let final_system = third.payload["messages"][0]["content"].as_str().unwrap();
        assert_eq!(final_system.rsplit("\n\n").next(), Some(rejected_policy));
        assert!(!final_system.contains(allowed_policy));
        let recorded = history(session).await;
        let recorded = history_events(&recorded);
        let header = recorded
            .iter()
            .rev()
            .find(|event| event["type"] == "request/header")
            .unwrap();
        assert_eq!(header["data"]["header"]["system"], final_system);
        wire_systems.push((first_system, final_system.to_owned()));
        results.push(result);
        while let Ok(request) = requests.try_recv() {
            assert_ne!(request["method"], "tools/call");
        }
        third.finish().await;
        turn_ended(&mut mux).await;
    }
    let history_before_restart = history(&previous).await;
    let events = history_events(&history_before_restart);
    let selection = events
        .iter()
        .filter(|event| event["type"] == "permission/preset")
        .map(|event| event["data"].clone())
        .collect::<Vec<_>>();
    let instructions: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "request/header")
        .map(|event| event["data"]["header"]["system"].clone())
        .collect();
    assert_eq!(instructions.first().unwrap(), &json!(wire_systems[0].0));
    assert_eq!(instructions.last().unwrap(), &json!(wire_systems[0].1));
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let restored = rpc(
        &origin,
        "session.history",
        "restored",
        json!({"sessionId":previous}),
    )
    .await;
    let current = projection(restored);
    let changed = rpc(
        &origin,
        "commands/execute",
        "cold-switch",
        json!({"args":{"agentId":previous,"line":"/permission read-only","images":[]}}),
    )
    .await;
    assert!(changed["value"]["commandId"].is_string(), "{changed}");
    let changed = rpc(
        &origin,
        "session.history",
        "switched",
        json!({"sessionId":previous}),
    )
    .await;
    let snapshot = json!({"existingBlank":prior_preset,"newBlank":new_preset,
        "recordedSelections":selection,"modelToolResults":results,"restored":current,
        "coldSwitch":projection(changed)});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-permission-presets.json"))
            .unwrap()
    );
    stop(child).await;
}
