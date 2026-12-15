//! Exercise Cordis preset inspection and the exact-session Client bridge through real model turns.

use super::*;
use std::collections::BTreeSet;

const INSPECT: &str = "cordis_inspect";
const FINAL: &str = "Cordis runtime, configuration and Client inspection verified.";

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn schemas(call: &ModelCall) -> Vec<Value> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"].clone())
        .collect()
}

fn result_text<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

fn result(call: &ModelCall, id: &str) -> Value {
    serde_json::from_str(result_text(call, id)).unwrap()
}

async fn inspect(
    call: &ModelCall,
    calls: &mut mpsc::Receiver<ModelCall>,
    id: &str,
    query: Value,
) -> ModelCall {
    assert!(schemas(call).iter().any(|schema| schema["name"] == INSPECT));
    mcp::tool_call(call, id, INSPECT, query).await;
    next(calls).await
}

async fn create(origin: &str, work: &Path, id: &str, preset: &str) {
    let created = rpc(
        origin,
        "session.create",
        id,
        json!({"sessionId":id,"cwd":work,"agentPreset":preset}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["value"]["agentPreset"], preset);
}

async fn submit(origin: &str, id: &str, text: &str) {
    let submitted = rpc(origin, "session.prompt", id, prompt(id, text)).await;
    assert_eq!(submitted["ok"], true, "{submitted}");
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        id,
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}

async fn completed(origin: &str, id: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            if let Some(end) = rows.iter().find(|row| row["type"] == "turn/end") {
                assert_eq!(end["data"]["reason"]["kind"], "completed");
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn query(provider: &str, method: &str, input: Value) -> Value {
    json!({"query":{"platform":"host","provider":provider,"method":method,"input":input}})
}

fn manifest() -> Value {
    json!({"id":"Fixture","description":"Read the fixture's live Client state","methods":[{
        "name":"read","description":"Read current fixture state",
        "inputSchema":{"type":"object","properties":{"root":{"type":"string"}},"required":["root"],"additionalProperties":false},
        "outputSchema":{"type":"object","properties":{"root":{"type":"string"},"count":{"type":"integer"}},"required":["root","count"],"additionalProperties":false}
    }]})
}

async fn remote_event(host: &mut WebSocketStream<TcpStream>, name: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(host).await;
            if frame["type"] == "host/remote-event" && frame["event"] == name {
                return frame["args"][0].clone();
            }
        }
    })
    .await
    .unwrap()
}

async fn resolve(origin: &str, agent: &str, request: &str, data: Value) -> Value {
    rpc(
        origin,
        "dynamicCordisRunner/resolveInspectQuery",
        "resolve-inspect",
        json!({"args":{"agentId":agent,"requestId":request,"resolution":{"ok":true,"data":data}}}),
    )
    .await
}

#[tokio::test]
async fn cordis_preset_inspects_live_host_declarations_and_accepts_only_exact_client_resolutions() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Cordis inspection</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let id = "cordis-inspection";
    create(&origin, work.path(), id, "cordis").await;
    create(&origin, work.path(), "cordis-other", "standard").await;
    let mut host = socket(&origin, "events.host").await;
    let mirrored = rpc(
        &origin,
        "dynamicCordisRunner/syncInspectManifest",
        "manifest",
        json!({"args":{"providers":[manifest()]}}),
    )
    .await;
    assert_eq!(mirrored, json!({"ok":true,"value":null}));
    submit(
        &origin,
        id,
        "Inspect the real Host and the connected Client without changing their configuration.",
    )
    .await;
    let first = next(&mut calls).await;
    let direct = schemas(&first);
    let names: BTreeSet<_> = direct
        .iter()
        .map(|schema| schema["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), direct.len());
    assert!(names.contains(INSPECT));
    assert!(!names.contains("run_code"));
    let inspect_schema = direct
        .iter()
        .find(|schema| schema["name"] == INSPECT)
        .unwrap()
        .clone();

    let call = inspect(&first, &mut calls, "inspect-directory", json!({})).await;
    let directory = result(&call, "inspect-directory");
    let providers = directory["providers"].as_array().unwrap();
    for (platform, provider, method) in [
        ("host", "Config", "listConfigs"),
        ("host", "Runtime", "getVersion"),
        ("host", "Tool", "listTools"),
        ("client", "Fixture", "read"),
    ] {
        let entry = providers
            .iter()
            .find(|entry| entry["platform"] == platform && entry["id"] == provider)
            .unwrap();
        assert!(entry["methods"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == method && entry["inputSchema"].is_object()));
    }
    let directory_summary: Vec<_> = providers.iter().map(|provider| json!({"platform":provider["platform"],"id":provider["id"],"methods":provider["methods"].as_array().unwrap().iter().map(|method|method["name"].clone()).collect::<Vec<_>>()})).collect();

    let call = inspect(
        &call,
        &mut calls,
        "inspect-version",
        query("Runtime", "getVersion", json!({})),
    )
    .await;
    let version = result(&call, "inspect-version");
    assert_eq!(
        version,
        json!({"platform":"host","provider":"Runtime","method":"getVersion","data":{"version":env!("CARGO_PKG_VERSION")}})
    );

    let call = inspect(
        &call,
        &mut calls,
        "inspect-tools",
        query("Tool", "listTools", json!({})),
    )
    .await;
    let tools = result(&call, "inspect-tools");
    assert_eq!(tools["data"]["tools"], json!(schemas(&call)));

    let call = inspect(
        &call,
        &mut calls,
        "inspect-config-page",
        query("Config", "listConfigs", json!({"limit":1})),
    )
    .await;
    let page = result(&call, "inspect-config-page");
    let data = &page["data"];
    let entries = data["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let total = data["total"].as_u64().unwrap();
    assert!(total >= 1);
    assert_eq!(
        data["nextOffset"],
        if total > 1 { json!(1) } else { Value::Null }
    );
    let listed = entries[0].clone();
    let entry_id = listed["id"].as_str().unwrap();
    let call = inspect(
        &call,
        &mut calls,
        "inspect-config-exact",
        query("Config", "listConfigs", json!({"entry":entry_id})),
    )
    .await;
    let exact = result(&call, "inspect-config-exact");
    for field in ["id", "patchId", "name", "status"] {
        assert_eq!(exact["data"][field], listed[field]);
    }
    assert!(matches!(
        listed["status"].as_str(),
        Some("schema" | "absent" | "inactive")
    ));
    assert!(exact["data"].get("value").is_none());
    assert!(exact["data"].get("config").is_none());
    if listed["status"] == "schema" {
        assert!(exact["data"]["schema"].is_object());
        assert!(exact["data"]["acceptsMissing"].is_boolean());
        assert!(exact["data"]["limitations"].is_array());
    }

    mcp::tool_call(&call, "inspect-client", INSPECT, json!({"query":{"platform":"client","provider":"Fixture","method":"read","input":{"root":"fixture"}}})).await;
    let pending = remote_event(&mut host, "cordis/inspect-query").await;
    assert_eq!(pending["agentId"], id);
    assert_eq!(pending["provider"], "Fixture");
    assert_eq!(pending["method"], "read");
    assert_eq!(pending["input"], json!({"root":"fixture"}));
    let request = pending["requestId"].as_str().unwrap();
    let client_data = json!({"root":"fixture","count":2});
    let mut refused = Vec::new();
    for (agent, request, data) in [
        ("cordis-other", request.to_owned(), client_data.clone()),
        (id, format!("{request}-wrong"), client_data.clone()),
        (
            id,
            request.to_owned(),
            json!({"root":"fixture","count":"invalid"}),
        ),
    ] {
        let resolution = resolve(&origin, agent, &request, data).await;
        assert_eq!(resolution, json!({"ok":true,"value":{"accepted":false}}));
        refused.push(resolution["value"]["accepted"].clone());
    }
    assert!(
        calls.try_recv().is_err(),
        "Rejected replies must leave the model tool pending"
    );
    let accepted = resolve(&origin, id, request, client_data.clone()).await;
    assert_eq!(accepted, json!({"ok":true,"value":{"accepted":true}}));
    let settled = remote_event(&mut host, "cordis/inspect-query-resolved").await;
    assert_eq!(settled, json!({"requestId":request}));
    let call = next(&mut calls).await;
    let client_value =
        json!({"platform":"client","provider":"Fixture","method":"read","data":client_data});
    assert_eq!(result(&call, "inspect-client"), client_value);
    let rendered = result_text(&call, "inspect-client").to_owned();
    assert_eq!(
        rendered,
        serde_json::to_string_pretty(&client_value).unwrap()
    );
    let replay = resolve(&origin, id, request, json!({"root":"fixture","count":2})).await;
    assert_eq!(replay, json!({"ok":true,"value":{"accepted":false}}));
    call.answer(FINAL).await;
    let rows = completed(&origin, id).await;
    let tool_calls: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "tool/call")
        .collect();
    let tool_results: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "tool/result")
        .collect();
    assert_eq!(tool_calls.len(), 6);
    assert_eq!(tool_results.len(), 6);
    for header in rows.iter().filter(|row| row["type"] == "request/header") {
        assert_eq!(header["data"]["header"]["tools"], json!(direct));
    }
    let saved = rows.clone();
    stop(child).await;
    let (child, reopened) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&reopened, id).await, saved);
    stop(child).await;
    let observed = json!({"inspectSchema":inspect_schema,"directory":directory_summary,"runningVersionMatches":true,
        "directToolsMatch":true,"configPageBounded":true,"configExactMatchesListing":true,
        "rejectedResolutions":refused,"acceptedResolution":accepted["value"]["accepted"],"replayAccepted":replay["value"]["accepted"],
        "clientRender":rendered,"toolCalls":tool_calls.len(),"toolResults":tool_results.len(),"assistant":FINAL});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-cordis-inspection.json")).unwrap();
    assert_eq!(
        observed, expected,
        "Observed Cordis transcript: {observed:#}"
    );
}

#[tokio::test]
async fn cordis_inspection_is_direct_in_standard_and_cordis_and_opt_in_for_authored_agents() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Cordis preset surfaces</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let copied = rpc(
        &origin,
        "agentPreset.copy",
        "copy-inspect",
        json!({"from":"cordis","agentPreset":"inspect-only"}),
    )
    .await;
    assert_eq!(copied["ok"], true, "{copied}");
    private_document(&profile.path().join(".agent-presets/inspect-only/agent.cordis.yml"),
        "- id: presentation\n  name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n- id: inspect\n  name: 'hydra-native:cordis-inspect'\n  config: {tools: [cordis_inspect]}\n");
    let mut surfaces = Vec::new();
    for (preset, offered) in [
        ("standard", true),
        ("cordis", true),
        ("code", false),
        ("inspect-only", true),
    ] {
        let id = format!("cordis-surface-{preset}");
        create(&origin, work.path(), &id, preset).await;
        if preset == "cordis" {
            let team = rpc(
                &origin,
                "agentTeams.setEnabled",
                "cordis-team",
                json!({"sessionId":id,"enabled":true}),
            )
            .await;
            assert_eq!(team["value"]["enabled"], true, "{team}");
        }
        submit(&origin, &id, "Report the selected inspection surface.").await;
        let call = next(&mut calls).await;
        let tools = schemas(&call);
        assert_eq!(
            tools
                .iter()
                .filter(|schema| schema["name"] == INSPECT)
                .count(),
            usize::from(offered)
        );
        if preset == "inspect-only" {
            assert_eq!(tools.len(), 1);
        }
        if preset == "cordis" {
            for expected in [
                "team_task_create",
                "team_task_list",
                "team_task_get",
                "team_task_update",
            ] {
                assert_eq!(
                    tools
                        .iter()
                        .filter(|schema| schema["name"] == expected)
                        .count(),
                    1
                );
            }
        }
        surfaces.push(json!({"preset":preset,"inspectOffered":offered,"programEntry":tools.iter().any(|tool|tool["name"] == "run_code")}));
        call.answer("Inspection surface verified.").await;
        completed(&origin, &id).await;
    }
    stop(child).await;
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-cordis-surfaces.json")).unwrap();
    assert_eq!(json!(surfaces), expected);
}
