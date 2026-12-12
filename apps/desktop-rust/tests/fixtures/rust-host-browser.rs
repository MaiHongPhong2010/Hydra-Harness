//! Recheck Browser permissions between an approval and the desktop pipe write.

use super::*;

#[tokio::test]
async fn browser_approval_does_not_override_a_live_block() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Browser permissions</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command
        .env("HYDRA_DESKTOP_BROWSER_BRIDGE", "stdio")
        .env("HYDRA_DESKTOP_BRIDGE_TOKEN", "a".repeat(64));
    let mut child = command.spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = timeout(WAIT, stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let origin = ready.strip_prefix("hydra web: ").unwrap();
    let opened = rpc(origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session = opened["value"]["sessionId"].as_str().unwrap();
    let mut mux = socket(origin, "events.mux").await;
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            "prompt",
            prompt(session, "Read the Browser fixture")
        )
        .await["ok"],
        true,
    );
    let initial = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let tools = initial.payload["tools"].as_array().unwrap();
    assert!(tools
        .iter()
        .any(|schema| schema["function"]["name"] == "browser_navigate"));
    initial
        .event(json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":"read-browser","function":{
            "name":"browser_navigate","arguments":"{\"url\":\"https://example.invalid\"}"
        }
    }]},"finish_reason":"tool_calls"}]}))
        .await;
    initial.send("data: [DONE]\n\n").await;
    let approval = mcp::pending(&mut mux).await;
    assert_eq!(approval["payload"]["toolName"], "browser_navigate");
    assert_eq!(
        rpc(
            origin,
            "settings.update",
            "deny-browser",
            json!({
                "ns":"browser-electron","patch":{"browserPermissions":{"browsing":"block"}}
            })
        )
        .await["ok"],
        true,
    );
    let accepted = mcp::approval(origin, &approval, "allowed-once", &json!(session)).await;
    assert_eq!(accepted["accepted"], true, "{accepted}");
    let after = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(after.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|schema| !schema["function"]["name"]
            .as_str()
            .unwrap()
            .starts_with("browser_")));
    let result = after.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(result["role"], "tool");
    assert_eq!(result["content"], "Browser permissions rejected the action");
    assert!(timeout(Duration::from_millis(100), stdout.next_line())
        .await
        .is_err());
    after.finish().await;
    timeout(WAIT, async {
        while next_event(&mut mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
    let history = rpc(
        origin,
        "session.history",
        "history",
        json!({"sessionId":session}),
    )
    .await;
    let events = history["value"]["events"].as_array().unwrap();
    let charges: Vec<_> = events
        .iter()
        .map(|item| &item["event"])
        .filter(|event| event["type"] == "research/charge")
        .map(|event| &event["data"])
        .collect();
    assert_eq!(
        charges,
        vec![&json!({"owner":session,"kind":"browser","queries":0})]
    );
    let audit: Vec<_> = events
        .iter()
        .filter_map(|item| {
            let event = &item["event"];
            match event["type"].as_str() {
                Some("tool/call") => Some(event["data"]["name"].clone()),
                Some("approval/asked") => Some(event["data"]["toolName"].clone()),
                Some("approval/decided") => Some(event["data"]["outcome"].clone()),
                Some("tool/result") => {
                    Some(event["data"]["message"]["content"][0]["content"][0]["text"].clone())
                }
                _ => None,
            }
        })
        .collect();
    assert_eq!(
        json!(audit),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-browser-approval.json"))
            .unwrap(),
    );
    stop(child).await;
}

#[tokio::test]
async fn browser_observations_use_retained_full_baselines_and_resync_after_reconnect() {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;

    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Browser observations</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    let token = "b".repeat(64);
    command
        .env("HYDRA_DESKTOP_BROWSER_BRIDGE", "stdio")
        .env("HYDRA_DESKTOP_BRIDGE_TOKEN", &token);
    let mut child = command.spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = timeout(WAIT, stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let origin = ready.strip_prefix("hydra web: ").unwrap();
    assert_eq!(
        rpc(
            origin,
            "settings.update",
            "allow-browser",
            json!({"ns":"browser-electron",
        "patch":{"browserPermissions":{"browsing":"allow","downloads":"block","uploads":"block"}}})
        )
        .await["ok"],
        true
    );
    let opened = rpc(origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session = opened["value"]["sessionId"].as_str().unwrap();
    let mut mux = socket(origin, "events.mux").await;
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            "prompt",
            prompt(
                session,
                "Read the fixture, confirm control 7, then recheck its current document."
            )
        )
        .await["ok"],
        true
    );
    let mut current = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let mut input = child.stdin.take().unwrap();
    let url = "https://fixture.test/";
    let initial = (1..=50)
        .map(|id| format!("[{id}]<button> Control {id}"))
        .collect::<Vec<_>>()
        .join("\n");
    let changed = initial.replace("[7]<button> Control 7", "[7]<button> Confirmed");
    let phases = [
        ("browser_navigate", json!({"url":url}), 1, &initial),
        ("browser_click", json!({"index":7}), 1, &changed),
        ("browser_snapshot", json!({}), 1, &changed),
        ("browser_click", json!({"index":7}), 1, &changed),
        ("browser_close", json!({}), 1, &changed),
        ("browser_click", json!({"index":7}), 1, &changed),
        ("browser_click", json!({"index":7}), 2, &changed),
    ];
    let phase_count = phases.len();
    let mut connections = Vec::<String>::new();
    let mut retained_hash = String::new();
    let mut audit = Vec::new();
    for (step, (tool, args, document, content)) in phases.into_iter().enumerate() {
        assert!(current.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["function"]["name"] == tool));
        current.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":format!("browser-{step}"),
            "type":"function","function":{"name":tool,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})).await;
        current.send("data: [DONE]\n\n").await;
        let mut methods = Vec::<String>::new();
        current = timeout(WAIT,async {
            loop {
                tokio::select! {
                    received=calls.recv()=> break received.unwrap(),
                    line=stdout.next_line()=>{
                        let line=line.unwrap().expect("Host stdout stays open during Browser actions");
                        let frame:Value=serde_json::from_str(line.strip_prefix("HYDRA_DESKTOP_BRIDGE:").expect("private Browser frame")).unwrap();
                        assert_eq!(frame["token"],token);
                        let frame=&frame["message"];
                        let id=frame["connectionId"].as_str().unwrap();
                        let response=match frame["type"].as_str().unwrap() {
                            "hydra-browser-connect"=>{
                                assert_eq!(frame["settings"]["ownerSession"],session);
                                assert!(uuid::Uuid::parse_str(id).is_ok());
                                connections.push(id.to_owned());
                                json!({"event":"ready"})
                            }
                            "hydra-browser-disconnect"=>continue,
                            "hydra-browser-line"=>{
                                let request:Value=serde_json::from_str(frame["line"].as_str().unwrap()).unwrap();
                                let method=request["method"].as_str().unwrap();
                                methods.push(method.to_owned());
                                let result=match method {
                                    "navigate"=>json!({"success":true,"message":"Opened the page.","tabId":1}),
                                    "click_element"=>json!({"success":true,"message":"Clicked element","tabId":1}),
                                    "get_browser_state"=>json!({"tabId":1,"activeTabId":1,"url":url,"title":"Fixture",
                                        "document":document,"header":"Header","footer":"","settled":true,"capturedAt":"2026-12-12T00:00:00.000Z",
                                        "tabs":[{"id":1,"url":url,"title":"Fixture","status":"complete","active":true}],
                                        "content":if request["args"]["metadataOnly"]==true {""} else {content}}),
                                    other=>panic!("Unexpected Browser method {other}"),
                                };
                                json!({"id":request["id"],"ok":true,"result":result})
                            }
                            other=>panic!("Unexpected Browser frame {other}"),
                        };
                        let reply=json!({"token":token,"message":{"type":"hydra-browser-line","connectionId":id,"line":response.to_string()}});
                        input.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                        input.flush().await.unwrap();
                    }
                }
            }
        }).await.unwrap();
        let result = current.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|message| message["role"] == "tool")
            .unwrap();
        assert_eq!(result["tool_call_id"], format!("browser-{step}"));
        let text = result["content"].as_str().unwrap();
        if tool == "browser_close" {
            assert!(methods.is_empty());
            audit.push(json!({"tool":tool,"text":text}));
            continue;
        }
        assert!(methods.iter().any(|method| method == "get_browser_state"));
        let (_, state) = text
            .split_once("Untrusted Browser observation:\n")
            .expect("model receives Browser observation");
        let state: Value = serde_json::from_str(state).unwrap();
        let fingerprint = state["snapshotFingerprint"]
            .as_str()
            .expect("connection-owned document identity");
        assert_eq!(
            fingerprint,
            format!("{}:{document}", connections.last().unwrap())
        );
        assert_eq!(
            state["hash"],
            Sha256::digest(content.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let is_diff = state["mode"] == "diff";
        if is_diff {
            assert_eq!(state["baseHash"], retained_hash);
            assert!(current.payload["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "tool"
                    && message["content"]
                        .as_str()
                        .is_some_and(|text| text.contains(&retained_hash)
                            && text.contains("\"mode\":\"full\""))));
        } else {
            retained_hash = state["hash"].as_str().unwrap().to_owned();
        }
        audit.push(json!({"tool":tool,"mode":state["mode"],"compact":state["compact"],"truncated":state["truncated"],
            "document":document,"connection":connections.len(),"contentLines":state["content"].as_str().unwrap().lines().count(),
            "control7":state["content"].as_str().unwrap().lines().find(|line|line.starts_with("[7]")),
            "added":state["added"],"changed":state["changed"],"removed":state["removed"],"unchanged":state["unchanged"]}));
    }
    assert_eq!(connections.len(), 2);
    assert_ne!(connections[0], connections[1]);
    assert_eq!(
        json!(audit),
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-browser-observations.json"
        ))
        .unwrap()
    );
    current
        .answer("Confirmed the current control and document.")
        .await;
    timeout(WAIT, async {
        while next_event(&mut mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
    let history = rpc(
        origin,
        "session.history",
        "history",
        json!({"sessionId":session}),
    )
    .await;
    let completed = history["value"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["event"])
        .filter(|event| event["type"] == "tool/result")
        .count();
    assert_eq!(completed, phase_count);
    child.stdin = Some(input);
    stop(child).await;
}
