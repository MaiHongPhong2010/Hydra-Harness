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
