//! Exercise CEF tool offers and approved dispatch through the native Host's private pipe.

use super::*;
use tokio::{
    io::{AsyncWriteExt, Lines},
    process::{ChildStdin, ChildStdout},
};

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DEBUG: [&str; 5] = [
    "browser_execute_javascript",
    "browser_evaluate",
    "browser_execute_page_javascript",
    "browser_cdp_command",
    "browser_cdp_read_events",
];
const CORE: [&str; 15] = [
    "browser_click",
    "browser_close",
    "browser_close_tab",
    "browser_fill",
    "browser_fill_form",
    "browser_navigate",
    "browser_open_tab",
    "browser_screenshot",
    "browser_scroll",
    "browser_snapshot",
    "browser_state",
    "browser_switch_tab",
    "browser_tabs",
    "browser_take_screenshot",
    "browser_type",
];
const CEF: [&str; 26] = [
    "browser_back",
    "browser_click_at",
    "browser_console_messages",
    "browser_drag",
    "browser_drop",
    "browser_file_upload",
    "browser_find",
    "browser_forward",
    "browser_handle_dialog",
    "browser_history_search",
    "browser_hover",
    "browser_navigate_back",
    "browser_network_request",
    "browser_network_requests",
    "browser_page_agent_run",
    "browser_page_agent_status",
    "browser_page_agent_stop",
    "browser_press",
    "browser_press_key",
    "browser_resize",
    "browser_scroll_horizontally",
    "browser_select_option",
    "browser_select_text",
    "browser_upload_file",
    "browser_wait",
    "browser_wait_for",
];

fn offered(call: &ModelCall) -> Vec<String> {
    let mut tools = call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .filter(|name| name.starts_with("browser_"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    tools.sort();
    tools
}

fn tool_schema<'a>(call: &'a ModelCall, name: &str) -> &'a Value {
    &call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == name)
        .unwrap()["function"]["parameters"]
}

fn result(call: &ModelCall) -> &str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

async fn browser_reply(input: &mut ChildStdin, connection: &Value, reply: Value) {
    let bytes = format!(
        "{}\n",
        json!({"token":TOKEN,"message":{
            "type":"hydra-browser-line","connectionId":connection,"line":reply.to_string(),
        }})
    );
    input.write_all(bytes.as_bytes()).await.unwrap();
    input.flush().await.unwrap();
}

async fn next_model(
    calls: &mut mpsc::Receiver<ModelCall>,
    lines: &mut Lines<BufReader<ChildStdout>>,
    input: &mut ChildStdin,
    session: &str,
    observed: &mut Vec<Value>,
) -> ModelCall {
    timeout(WAIT, async {
        loop {
            tokio::select! {
                call = calls.recv() => return call.unwrap(),
                line = lines.next_line() => {
                    let line = line.unwrap().expect("Host closed before the next model call");
                    let frame: Value = serde_json::from_str(
                        line.strip_prefix("HYDRA_DESKTOP_BRIDGE:").expect("Browser bridge frame")
                    ).unwrap();
                    assert_eq!(frame["token"], TOKEN);
                    let message = &frame["message"];
                    let connection = &message["connectionId"];
                    match message["type"].as_str().unwrap() {
                        "hydra-browser-connect" => {
                            assert_eq!(message["settings"]["ownerSession"], session);
                            browser_reply(input, connection, json!({"event":"ready"})).await;
                        }
                        "hydra-browser-line" => {
                            let request: Value = serde_json::from_str(message["line"].as_str().unwrap()).unwrap();
                            let value = match request["method"].as_str().unwrap() {
                                "find_element" => {
                                    assert_eq!(request["args"], json!({"text":"Submit","tabId":7}));
                                    observed.push(json!(["find_element",request["args"]]));
                                    json!({"success":true,"message":"Found Submit at e1.","tabId":7})
                                }
                                "hover_element" => {
                                    assert_eq!(request["args"], json!({"target":"#submit","tabId":7}));
                                    observed.push(json!(["hover_element",request["args"]]));
                                    json!({"success":true,"message":"Hovered Submit.","tabId":7})
                                }
                                "console_messages" => {
                                    assert_eq!(request["args"], json!({"level":"error","tabId":7}));
                                    observed.push(json!(["console_messages",request["args"]]));
                                    json!({"success":true,"message":"Fixture console error.","tabId":7})
                                }
                                "press" => {
                                    assert_eq!(request["args"], json!({"key":"Enter","tabId":7}));
                                    observed.push(json!(["press",request["args"]]));
                                    json!({"success":true,"message":"Pressed Enter.","tabId":7})
                                }
                                "get_browser_state" => {
                                    assert_eq!(request["args"]["tabId"], 7);
                                    assert_eq!(request["args"]["waitForReady"], true);
                                    assert_ne!(request["args"]["metadataOnly"], true);
                                    json!({"tabId":7,"activeTabId":7,"document":17,
                                        "url":"https://fixture.invalid/form","title":"Form",
                                        "settled":true,"header":"Form","content":"[1]<button> Submit",
                                        "footer":"","capturedAt":"2026-12-12T00:00:00Z",
                                        "tabs":[{"id":7,"url":"https://fixture.invalid/form","title":"Form","active":true}]})
                                }
                                unexpected => panic!("Unexpected Browser method {unexpected}"),
                            };
                            browser_reply(input, connection, json!({"id":request["id"],"ok":true,"result":value})).await;
                        }
                        unexpected => panic!("Unexpected Browser frame {unexpected}"),
                    }
                }
            }
        }
    }).await.unwrap()
}

#[tokio::test]
async fn cef_tools_require_the_selected_backend_and_approved_session_owner() {
    let mut audit = Vec::new();
    for cef in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        fs::write(
            web.path().join("index.html"),
            "<title>CEF tools fixture</title>",
        )
        .unwrap();
        let (endpoint, mut calls) = start_model().await;
        let mut command = host_command(profile.path(), web.path(), &endpoint);
        command
            .env("HYDRA_DESKTOP_BROWSER_BRIDGE", "stdio")
            .env("HYDRA_DESKTOP_BRIDGE_TOKEN", TOKEN)
            .env_remove("HYDRA_RUST_BROWSER_BACKEND");
        if cef {
            command.env("HYDRA_RUST_BROWSER_BACKEND", "cef");
        }
        let mut child = command.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = timeout(WAIT, lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let origin = ready.strip_prefix("hydra web: ").unwrap();
        let created = rpc(origin, "session.create", "open", json!({"cwd":web.path()})).await;
        assert_eq!(created["ok"], true, "{created}");
        let session = created["value"]["sessionId"].as_str().unwrap();
        let mut mux = socket(origin, "events.mux").await;
        assert_eq!(rpc(origin, "settings.update", "allow-browser", json!({"ns":"browser-electron",
            "patch":{"browserPermissions":{"browsing":"allow","uploads":"allow","downloads":"allow"},
                "historyAccessPolicy":"allow"}})).await["ok"], true);
        assert_eq!(
            rpc(
                origin,
                "session.prompt",
                "prompt",
                prompt(session, "Find Submit then hover it.")
            )
            .await["ok"],
            true
        );
        let mut current = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
        let offered_names = offered(&current);
        let mut expected = CORE.iter().copied().collect::<Vec<_>>();
        if cef {
            expected.extend(CEF);
        }
        expected.sort();
        assert_eq!(offered_names, expected);
        let snapshot = tool_schema(&current, "browser_snapshot");
        for option in ["target", "depth", "boxes"] {
            assert_eq!(
                snapshot["properties"].get(option).is_some(),
                cef,
                "{option}"
            );
        }
        audit.push(json!([if cef { "cef" } else { "core" }, offered_names]));
        if !cef {
            current.finish().await;
            timeout(WAIT, async {
                while next_event(&mut mux).await["type"] != "turn/end" {}
            })
            .await
            .unwrap();
            stop(child).await;
            continue;
        }
        assert_eq!(
            tool_schema(&current, "browser_find")["properties"]["query"]["type"],
            "string"
        );
        assert_eq!(
            tool_schema(&current, "browser_hover")["properties"]["target"]["type"],
            "string"
        );
        assert_eq!(
            tool_schema(&current, "browser_press_key")["properties"]["key"]["type"],
            "string"
        );
        assert_eq!(
            tool_schema(&current, "browser_console_messages")["properties"]["level"]["type"],
            "string"
        );
        assert_eq!(
            rpc(
                origin,
                "settings.update",
                "ask-browser",
                json!({"ns":"browser-electron",
            "patch":{"browserPermissions":{"browsing":"ask"}}})
            )
            .await["ok"],
            true
        );
        let mut observed = Vec::new();
        for (name, args, output) in [
            (
                "browser_find",
                json!({"query":"Submit","tab_id":7}),
                "Found Submit at e1.",
            ),
            (
                "browser_hover",
                json!({"target":"#submit","tab_id":7}),
                "Hovered Submit.",
            ),
            (
                "browser_console_messages",
                json!({"tab_id":7}),
                "Fixture console error.",
            ),
            (
                "browser_press_key",
                json!({"key":"Enter","tab_id":7}),
                "Pressed Enter.",
            ),
        ] {
            mcp::tool_call(&current, name, name, args).await;
            let approval = mcp::pending(&mut mux).await;
            assert_eq!(approval["payload"]["toolName"], name);
            assert!(
                timeout(Duration::from_millis(50), lines.next_line())
                    .await
                    .is_err(),
                "Browser dispatched before approval"
            );
            assert_eq!(
                mcp::approval(origin, &approval, "allowed-once", &json!(session)).await["accepted"],
                true
            );
            current = next_model(
                &mut calls,
                &mut lines,
                child.stdin.as_mut().unwrap(),
                session,
                &mut observed,
            )
            .await;
            assert!(result(&current).contains(output), "{}", result(&current));
            audit.push(json!([name, "allowed-once", output]));
        }
        assert_eq!(observed.len(), 4);
        audit.push(json!(["dispatch", observed]));
        assert_eq!(rpc(origin, "settings.update", "block-transfers-history", json!({"ns":"browser-electron",
            "patch":{"browserPermissions":{"browsing":"allow","uploads":"block","downloads":"block"},
                "historyAccessPolicy":"block"}})).await["ok"], true);
        let upload = web.path().join("fixture-upload.txt");
        fs::write(&upload, "fixture upload").unwrap();
        for (name, args) in [
            (
                "browser_upload_file",
                json!({"index":1,"path":upload,"tab_id":7}),
            ),
            (
                "browser_file_upload",
                json!({"index":1,"path":upload,"tab_id":7}),
            ),
            (
                "browser_drop",
                json!({"index":1,"paths":[upload],"tab_id":7}),
            ),
            ("browser_history_search", json!({"query":"fixture"})),
        ] {
            mcp::tool_call(&current, name, name, args).await;
            current = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
            let refusal = result(&current).to_ascii_lowercase();
            assert!(
                refusal.contains("block")
                    || refusal.contains("reject")
                    || refusal.contains("denied"),
                "{name}: {refusal}"
            );
            assert!(
                timeout(Duration::from_millis(50), lines.next_line())
                    .await
                    .is_err(),
                "Blocked {name} reached Browser pipe"
            );
            audit.push(json!([name, "blocked"]));
        }
        assert_eq!(
            rpc(
                origin,
                "settings.update",
                "ask-again",
                json!({"ns":"browser-electron",
            "patch":{"browserPermissions":{"browsing":"ask"}}})
            )
            .await["ok"],
            true
        );
        mcp::tool_call(
            &current,
            "blocked-after-ask",
            "browser_back",
            json!({"tab_id":7}),
        )
        .await;
        let pending = mcp::pending(&mut mux).await;
        assert_eq!(pending["payload"]["toolName"], "browser_back");
        assert_eq!(
            rpc(
                origin,
                "settings.update",
                "block",
                json!({"ns":"browser-electron",
            "patch":{"browserPermissions":{"browsing":"block"}}})
            )
            .await["ok"],
            true
        );
        assert_eq!(
            mcp::approval(origin, &pending, "allowed-once", &json!(session)).await["accepted"],
            true
        );
        let after = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
        assert!(offered(&after).is_empty());
        let refusal = result(&after).to_ascii_lowercase();
        assert!(
            refusal.contains("block") || refusal.contains("reject"),
            "{refusal}"
        );
        assert!(
            timeout(Duration::from_millis(50), lines.next_line())
                .await
                .is_err(),
            "Blocked Browser call reached the pipe"
        );
        audit.push(json!(["blocked", true]));
        after.finish().await;
        timeout(WAIT, async {
            while next_event(&mut mux).await["type"] != "turn/end" {}
        })
        .await
        .unwrap();
        stop(child).await;
    }
    assert_eq!(
        json!(audit),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-browser-cef-tools.json"))
            .unwrap()
    );
}

#[derive(Default)]
struct DebugPeer {
    executions: Vec<Value>,
    return_wrong_tab: bool,
}

impl DebugPeer {
    async fn receive(&mut self, line: String, input: &mut ChildStdin, session: &str) {
        let frame: Value =
            serde_json::from_str(line.strip_prefix("HYDRA_DESKTOP_BRIDGE:").unwrap()).unwrap();
        assert_eq!(frame["token"], TOKEN);
        let message = &frame["message"];
        let connection = &message["connectionId"];
        match message["type"].as_str().unwrap() {
            "hydra-browser-connect" => {
                assert_eq!(message["settings"]["ownerSession"], session);
                browser_reply(input, connection, json!({"event":"ready"})).await;
            }
            "hydra-browser-disconnect" => {}
            "hydra-browser-line" => {
                let request: Value =
                    serde_json::from_str(message["line"].as_str().unwrap()).unwrap();
                let method = request["method"].as_str().unwrap();
                let args = &request["args"];
                let tab = if self.return_wrong_tab { 8 } else { 7 };
                let value = match method {
                    "get_page_identity" => {
                        assert_eq!(args["tabId"], 7);
                        assert_eq!(args["hostDebugTarget"], true);
                        json!({"tabId":tab,"url":"https://fixture.invalid/form","origin":"https://fixture.invalid",
                            "title":"Fixture title","document":17,"settled":true})
                    }
                    "get_cdp_target" => {
                        assert_eq!(args["tabId"], 7);
                        assert_eq!(args["hostDebugTarget"], true);
                        json!({"tabId":tab,"origin":"https://fixture.invalid","cdpScope":17})
                    }
                    "get_browser_state" => json!({"tabId":7,"activeTabId":7,"document":17,
                        "url":"https://fixture.invalid/form","title":"Fixture title","settled":true,
                        "header":"Fixture title","content":"[1]<button> Submit","footer":"",
                        "tabs":[{"id":7,"url":"https://fixture.invalid/form","title":"Fixture title","active":true}]}),
                    "execute_javascript"
                    | "execute_javascript_page"
                    | "cdp_command"
                    | "cdp_read_events" => {
                        assert_eq!(args["tabId"], 7);
                        assert_eq!(args["expectedOrigin"], "https://fixture.invalid");
                        assert_eq!(args["hostDebugApproved"], true);
                        if method.starts_with("execute_") {
                            assert_eq!(args["document"], 17);
                            assert_eq!(args["script"], "return document.title;");
                        } else {
                            assert_eq!(args["cdpScope"], 17);
                            if method == "cdp_command" {
                                assert_eq!(args["method"], "Runtime.evaluate");
                                assert_eq!(
                                    args["params"],
                                    json!({"expression":"document.title","returnByValue":true})
                                );
                            } else {
                                assert_eq!(args["afterSequence"], 4);
                                assert_eq!(args["limit"], 2);
                                assert_eq!(args["method"], "Network.responseReceived");
                            }
                        }
                        self.executions.push(json!([method, args]));
                        match method {
                            "cdp_command" => {
                                json!({"result":{"type":"string","value":"Fixture title"}})
                            }
                            "cdp_read_events" => {
                                json!({"events":[{"sequence":5,"method":"Network.responseReceived",
                                "receivedAt":"2026-12-12T00:00:00Z","params":{"fixture":true}}],"nextSequence":5})
                            }
                            _ => json!({"success":true,"message":"Fixture title","tabId":7}),
                        }
                    }
                    unexpected => panic!("Unexpected privileged Browser method {unexpected}"),
                };
                browser_reply(
                    input,
                    connection,
                    json!({"id":request["id"],"ok":true,"result":value}),
                )
                .await;
            }
            unexpected => panic!("Unexpected privileged Browser frame {unexpected}"),
        }
    }
}

async fn debug_model(
    peer: &mut DebugPeer,
    calls: &mut mpsc::Receiver<ModelCall>,
    lines: &mut Lines<BufReader<ChildStdout>>,
    input: &mut ChildStdin,
    session: &str,
) -> ModelCall {
    timeout(WAIT, async {
        loop {
            tokio::select! {
                call=calls.recv()=>return call.unwrap(),
                line=lines.next_line()=>peer.receive(line.unwrap().unwrap(),input,session).await,
            }
        }
    })
    .await
    .unwrap()
}

async fn debug_approval(
    peer: &mut DebugPeer,
    mux: &mut WebSocketStream<TcpStream>,
    lines: &mut Lines<BufReader<ChildStdout>>,
    input: &mut ChildStdin,
    session: &str,
) -> Value {
    let pending = mcp::pending(mux);
    tokio::pin!(pending);
    timeout(WAIT, async {
        loop {
            tokio::select! {
                frame=&mut pending=>return frame,
                line=lines.next_line()=>peer.receive(line.unwrap().unwrap(),input,session).await,
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn cef_debug_tools_require_opt_in_and_fresh_approval_for_the_bound_target() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>CEF debug fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command
        .env("HYDRA_DESKTOP_BROWSER_BRIDGE", "stdio")
        .env("HYDRA_DESKTOP_BRIDGE_TOKEN", TOKEN)
        .env("HYDRA_RUST_BROWSER_BACKEND", "cef");
    let mut child = command.spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = timeout(WAIT, lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let origin = ready.strip_prefix("hydra web: ").unwrap();
    let created = rpc(
        origin,
        "session.create",
        "open-debug",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = created["value"]["sessionId"].as_str().unwrap();
    let mut mux = socket(origin, "events.mux").await;
    assert_eq!(
        rpc(
            origin,
            "settings.update",
            "allow-debug-fixture",
            json!({"ns":"browser-electron",
        "patch":{"browserPermissions":{"browsing":"allow"}}})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            "debug",
            prompt(
                session,
                "Read only this fixture document title after asking permission."
            )
        )
        .await["ok"],
        true
    );
    let mut current = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let defaults = offered(&current);
    assert_eq!(defaults.len(), 41);
    assert!(DEBUG
        .iter()
        .all(|name| !defaults.iter().any(|offered| offered.as_str() == *name)));
    assert_eq!(rpc(origin,"settings.update","enable-debug",json!({"ns":"browser-electron",
        "patch":{"experimentalScriptExecution":true,"fullCdpAccess":true,"fullCdpAccessAllowed":true}})).await["ok"],true);
    let mut peer = DebugPeer::default();
    mcp::tool_call(
        &current,
        "debug-state",
        "browser_state",
        json!({"tab_id":7}),
    )
    .await;
    current = debug_model(
        &mut peer,
        &mut calls,
        &mut lines,
        child.stdin.as_mut().unwrap(),
        session,
    )
    .await;
    let enabled = offered(&current);
    assert_eq!(enabled.len(), 46);
    assert!(DEBUG
        .iter()
        .all(|name| enabled.iter().any(|offered| offered.as_str() == *name)));
    let mut audit = vec![json!(["default", 41]), json!(["enabled", 46])];
    for (name, args, wanted) in [
        (
            "browser_execute_javascript",
            json!({"script":"return document.title;","tab_id":7}),
            "Fixture title",
        ),
        (
            "browser_evaluate",
            json!({"script":"return document.title;","tab_id":7}),
            "Fixture title",
        ),
        (
            "browser_execute_page_javascript",
            json!({"script":"return document.title;","tab_id":7}),
            "Fixture title",
        ),
        (
            "browser_cdp_command",
            json!({"method":"Runtime.evaluate","params":{"expression":"document.title","returnByValue":true},"tab_id":7}),
            "Fixture title",
        ),
        (
            "browser_cdp_read_events",
            json!({"after_sequence":4,"limit":2,"method":"Network.responseReceived","tab_id":7}),
            "Network.responseReceived",
        ),
    ] {
        for approve in [false, true] {
            let before = peer.executions.len();
            let id = format!("{name}-{}", if approve { "allowed" } else { "rejected" });
            mcp::tool_call(&current, &id, name, args.clone()).await;
            let pending = debug_approval(
                &mut peer,
                &mut mux,
                &mut lines,
                child.stdin.as_mut().unwrap(),
                session,
            )
            .await;
            assert_eq!(pending["payload"]["toolName"], name);
            assert_eq!(
                peer.executions.len(),
                before,
                "Privileged operation ran before approval"
            );
            let outcome = if approve { "allowed-once" } else { "rejected" };
            assert_eq!(
                mcp::approval(origin, &pending, outcome, &json!(session)).await["accepted"],
                true
            );
            current = debug_model(
                &mut peer,
                &mut calls,
                &mut lines,
                child.stdin.as_mut().unwrap(),
                session,
            )
            .await;
            assert_eq!(peer.executions.len(), before + usize::from(approve));
            if approve {
                assert!(result(&current).contains(wanted), "{}", result(&current));
            } else {
                assert!(
                    result(&current).to_ascii_lowercase().contains("reject"),
                    "{}",
                    result(&current)
                );
            }
            audit.push(json!([name, outcome]));
        }
    }
    let before = peer.executions.len();
    mcp::tool_call(
        &current,
        "cross-target-domain",
        "browser_cdp_command",
        json!({"method":"Target.getTargets","tab_id":7}),
    )
    .await;
    current = debug_model(
        &mut peer,
        &mut calls,
        &mut lines,
        child.stdin.as_mut().unwrap(),
        session,
    )
    .await;
    assert_eq!(peer.executions.len(), before);
    assert!(result(&current).contains("assigned page"));
    mcp::tool_call(
        &current,
        "cross-target-routing",
        "browser_cdp_command",
        json!({"method":"Runtime.evaluate","params":{"expression":"document.title","targetId":"foreign-fixture"},"tab_id":7}),
    )
    .await;
    current = debug_model(
        &mut peer,
        &mut calls,
        &mut lines,
        child.stdin.as_mut().unwrap(),
        session,
    )
    .await;
    assert_eq!(peer.executions.len(), before);
    assert!(result(&current).contains("Cross-target"));
    peer.return_wrong_tab = true;
    mcp::tool_call(
        &current,
        "changed-target",
        "browser_evaluate",
        json!({"script":"return document.title;","tab_id":7}),
    )
    .await;
    current = debug_model(
        &mut peer,
        &mut calls,
        &mut lines,
        child.stdin.as_mut().unwrap(),
        session,
    )
    .await;
    assert_eq!(peer.executions.len(), before);
    assert!(result(&current).contains("changed tabs"));
    peer.return_wrong_tab = false;
    audit.push(json!(["cross-target-rejected", true]));
    mcp::tool_call(
        &current,
        "block-pending-debug",
        "browser_evaluate",
        json!({"script":"return document.title;","tab_id":7}),
    )
    .await;
    let pending = debug_approval(
        &mut peer,
        &mut mux,
        &mut lines,
        child.stdin.as_mut().unwrap(),
        session,
    )
    .await;
    assert_eq!(
        rpc(
            origin,
            "settings.update",
            "block-debug",
            json!({"ns":"browser-electron",
        "patch":{"browserPermissions":{"browsing":"block"}}})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        mcp::approval(origin, &pending, "allowed-once", &json!(session)).await["accepted"],
        true
    );
    current = debug_model(
        &mut peer,
        &mut calls,
        &mut lines,
        child.stdin.as_mut().unwrap(),
        session,
    )
    .await;
    assert_eq!(peer.executions.len(), before);
    assert!(offered(&current).is_empty());
    assert!(result(&current).to_ascii_lowercase().contains("block"));
    audit.push(json!(["block-after-approval-request", true]));
    audit.push(json!(["executions", peer.executions]));
    current.finish().await;
    timeout(WAIT, async {
        while next_event(&mut mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
    stop(child).await;
    assert_eq!(
        json!(audit),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-browser-cef-debug.json"))
            .unwrap()
    );
}
