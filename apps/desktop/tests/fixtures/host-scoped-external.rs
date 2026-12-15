//! Keep discovered and loaded MCP capabilities inside each authored Agent composition.

use super::*;

const CONTROLS: [&str; 4] = [
    "capability_search",
    "capability_load",
    "capability_unload",
    "capability_status",
];

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await
}
async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
fn offered(call: &ModelCall) -> Vec<String> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}
fn result(call: &ModelCall, id: &str) -> Value {
    let text = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing tool result {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap();
    serde_json::from_str(text).unwrap_or_else(|_| json!(text))
}
async fn history(origin: &str, session: &Value) -> Vec<Value> {
    let response = call(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":500}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}
async fn ended(origin: &str, session: &Value) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, session).await;
            if let Some(end) = events.iter().find(|event| event["type"] == "turn/end") {
                assert_eq!(end["data"]["reason"]["kind"], "completed");
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
async fn create(origin: &str, work: &Path, preset: &str) -> Value {
    let response = call(
        origin,
        "session.create",
        json!({"cwd":work,"agentPreset":preset}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["sessionId"].clone()
}
async fn submit(origin: &str, session: &Value) -> Value {
    let response = call(
        origin,
        "session.prompt",
        prompt(session.as_str().unwrap(), "Look up weather in Hue."),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response
}

#[tokio::test]
async fn authored_agents_cannot_share_deferred_mcp_discovery_loading_or_dispatch() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Scoped external tools</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (initial, _) = start_host(profile.path(), work.path(), &endpoint).await;
    stop(initial).await;
    for (id, deferred) in [("mcp-enabled", true), ("mcp-disabled", false)] {
        let directory = profile.path().join(".agent-presets").join(id);
        fs::create_dir_all(&directory).unwrap();
        private_document(&directory.join("agent.cordis.yml"),&format!("- id: controls\n  name: 'hydra-native:runtime'\n  config:\n    tools: [capability_search, capability_load, capability_unload, capability_status]\n- id: mcp\n  name: 'hydra-native:mcp'\n  config:\n    tools: []\n    deferred: {deferred}\n"));
    }
    let (url, mut requests) = mcp::mcp_server().await;
    private_document(&profile.path().join("settings.yaml"),&json!({"mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http","url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}}).to_string());
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let enabled = create(&origin, work.path(), "mcp-enabled").await;
    let disabled = create(&origin, work.path(), "mcp-disabled").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, &enabled).await;
    let initial = next(&mut calls).await;
    assert_eq!(offered(&initial), CONTROLS);
    mcp::tool_call(
        &initial,
        "enabled-search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = next(&mut calls).await;
    assert_eq!(
        result(&searched, "enabled-search"),
        json!({"tools":[{"name":mcp::TOOL,"description":"Find weather forecasts"}],"unavailableServers":0})
    );
    let discovery = std::iter::from_fn(|| requests.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(
        discovery
            .iter()
            .filter(|request| request["method"] == "tools/list")
            .count(),
        2
    );
    assert!(!discovery
        .iter()
        .any(|request| request["method"] == "tools/call"));
    mcp::tool_call(
        &searched,
        "enabled-load",
        "capability_load",
        json!({"names":[mcp::TOOL]}),
    )
    .await;
    let loaded = next(&mut calls).await;
    assert_eq!(
        result(&loaded, "enabled-load"),
        json!({"loadedNextStep":[mcp::TOOL]})
    );
    let mut loaded_names = CONTROLS
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    loaded_names.push(mcp::TOOL.to_owned());
    assert_eq!(offered(&loaded), loaded_names);

    // Keep the first Agent's loaded step open while the second Agent probes the same Host.
    submit(&origin, &disabled).await;
    let other = next(&mut calls).await;
    assert!(offered(&other).is_empty());
    mcp::tool_call(
        &other,
        "disabled-search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let empty = next(&mut calls).await;
    assert_eq!(result(&empty, "disabled-search"), "Unknown tool");
    assert!(offered(&empty).is_empty());
    mcp::tool_call(
        &empty,
        "disabled-load",
        "capability_load",
        json!({"names":[mcp::TOOL]}),
    )
    .await;
    let not_loaded = next(&mut calls).await;
    assert_eq!(result(&not_loaded, "disabled-load"), "Unknown tool");
    assert!(offered(&not_loaded).is_empty());
    mcp::tool_call(
        &not_loaded,
        "disabled-direct",
        mcp::TOOL,
        json!({"city":"Hue"}),
    )
    .await;
    let not_dispatched = next(&mut calls).await;
    assert_eq!(result(&not_dispatched, "disabled-direct"), "Unknown tool");
    assert!(offered(&not_dispatched).is_empty());
    mcp::tool_call(
        &not_dispatched,
        "disabled-status",
        "capability_status",
        json!({}),
    )
    .await;
    let empty_status = next(&mut calls).await;
    assert_eq!(result(&empty_status, "disabled-status"), "Unknown tool");
    assert!(offered(&empty_status).is_empty());
    mcp::tool_call(
        &empty_status,
        "disabled-unload",
        "capability_unload",
        json!({"names":[mcp::TOOL]}),
    )
    .await;
    let still_empty = next(&mut calls).await;
    assert_eq!(result(&still_empty, "disabled-unload"), "Unknown tool");
    assert!(offered(&still_empty).is_empty());
    still_empty.answer("This Agent has no MCP consumer.").await;
    let disabled_events = ended(&origin, &disabled).await;
    assert!(
        requests.try_recv().is_err(),
        "the disabled Agent must not contact the MCP provider"
    );
    assert!(!disabled_events
        .iter()
        .any(|event| event["type"] == "approval/asked" || event["type"] == "approval/decided"));

    mcp::tool_call(&loaded, "enabled-call", mcp::TOOL, json!({"city":"Hue"})).await;
    let approval = mcp::pending(&mut mux).await;
    assert_eq!(approval["payload"]["toolName"], mcp::TOOL);
    assert!(
        requests.try_recv().is_err(),
        "a loaded tool still requires the owning Agent's approval"
    );
    assert_eq!(
        mcp::approval(&origin, &approval, "allowed-once", &enabled).await,
        json!({"accepted":true})
    );
    let executed = next(&mut calls).await;
    assert_eq!(result(&executed, "enabled-call"), "Hue: sunny");
    assert_eq!(offered(&executed), loaded_names);
    let actual = timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    assert_eq!(actual["method"], "tools/call");
    assert_eq!(actual["params"]["name"], "lookup");
    assert_eq!(actual["params"]["arguments"], json!({"city":"Hue"}));
    assert_eq!(actual["params"].as_object().unwrap().len(), 3);
    let metadata = actual["params"]["_meta"].as_object().unwrap();
    assert_eq!(metadata.len(), 1);
    assert!(metadata["progressToken"].as_u64().is_some());
    assert!(requests.try_recv().is_err());
    mcp::tool_call(
        &executed,
        "enabled-unload",
        "capability_unload",
        json!({"names":[mcp::TOOL]}),
    )
    .await;
    let unloaded = next(&mut calls).await;
    assert_eq!(
        result(&unloaded, "enabled-unload"),
        json!({"unloadedNextStep":[mcp::TOOL]})
    );
    assert_eq!(offered(&unloaded), CONTROLS);
    mcp::tool_call(&unloaded, "enabled-status", "capability_status", json!({})).await;
    let cleared = next(&mut calls).await;
    assert_eq!(
        result(&cleared, "enabled-status"),
        json!({"loaded":[],"limit":12})
    );
    cleared
        .answer("The owning Agent loaded, called and unloaded its MCP tool.")
        .await;
    let enabled_events = ended(&origin, &enabled).await;
    assert_eq!(
        enabled_events
            .iter()
            .filter(|event| event["type"] == "approval/decided"
                && event["data"]["outcome"] == "allowed-once")
            .count(),
        1
    );
    assert!(
        requests.try_recv().is_err(),
        "only the single approved MCP dispatch is allowed"
    );
    stop(child).await;
}
