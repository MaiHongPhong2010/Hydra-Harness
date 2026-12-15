//! Exercise installed components through actual model selection, transcript approval, and dispatch.

use super::*;
use sha2::{Digest, Sha256};

const ECHO: &str = include_str!("wasm-echo.wat");
const HOOK: &str = include_str!("wasm-hook.wat");
const TOOL: &str = "wasm__fixture_echo__echo";
const IMPORTING: &str = r#"(component
  (type $host (func))
  (import "filesystem" (func (type $host))))"#;

fn install(profile: &Path, id: &str, wat: &str, fuel: u64, permissions: &str) -> PathBuf {
    let folder = profile.join("plugins").join(id);
    fs::create_dir_all(&folder).unwrap();
    let artifact = wat::parse_str(wat).unwrap();
    let digest: String = Sha256::digest(&artifact)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fs::write(folder.join("tool.wasm"), artifact).unwrap();
    let manifest = format!(
        r#"
[plugin]
id = "{id}"
version = "1.2.3"
api_version = "1"
runtime = "wasm"
enabled = true
artifact = "tool.wasm"
sha256 = "{digest}"

[capabilities]
tools = true

[permissions]
{permissions}

[limits]
memory_mb = 1
timeout_ms = 5000
fuel = {fuel}

[[tools]]
name = "echo"
description = "Execute a fixture tool"
input_schema = {{ type = "object" }}
"#
    );
    private_document(&folder.join("plugin.toml"), &manifest);
    folder
}

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, web, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn has_tool(call: &ModelCall, name: &str) -> bool {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["function"]["name"] == name)
}

fn result(call: &ModelCall) -> &str {
    call.payload["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap()
}

async fn select(
    origin: &str,
    session: &str,
    turn: &str,
    tool: &str,
    calls: &mut mpsc::Receiver<ModelCall>,
) -> Value {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            turn,
            prompt(session, "use the fixture plugin")
        )
        .await["ok"],
        true
    );
    let first = next(calls).await;
    assert!(!has_tool(&first, tool));
    mcp::tool_call(
        &first,
        &format!("{turn}-search"),
        "capability_search",
        json!({"query":"fixture"}),
    )
    .await;
    let found = next(calls).await;
    assert!(!has_tool(&found, tool));
    let search: Value = serde_json::from_str(result(&found)).unwrap();
    assert!(search["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|result| result["name"] == tool));
    mcp::tool_call(
        &found,
        &format!("{turn}-load"),
        "capability_load",
        json!({"names":[tool]}),
    )
    .await;
    let loaded = next(calls).await;
    assert!(has_tool(&loaded, tool));
    mcp::tool_call(&loaded, turn, tool, json!({"value":"WASM fixture"})).await;
    search
}

async fn finish(
    mux: &mut WebSocketStream<TcpStream>,
    calls: &mut mpsc::Receiver<ModelCall>,
    output: &str,
) {
    let call = next(calls).await;
    assert_eq!(result(&call), output);
    call.finish().await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn wasm_hook_checks_direct_and_nested_calls_and_keeps_failures_out_of_tool_dispatch() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>WASM tool policy</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        "tools:\n  mode: both\n",
    );
    let plugin = profile.path().join("plugins/fixture.guard");
    fs::create_dir_all(&plugin).unwrap();
    let artifact = wat::parse_str(HOOK).unwrap();
    let hash: String = Sha256::digest(&artifact)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let component = plugin.join("hook.wasm");
    let manifest_path = plugin.join("plugin.toml");
    fs::write(&component, &artifact).unwrap();
    let manifest = format!(
        r#"
[plugin]
id = "fixture.guard"
version = "1.0.0"
api_version = "1"
runtime = "wasm"
enabled = true
artifact = "hook.wasm"
sha256 = "{hash}"

[capabilities]
hooks = true

[limits]
memory_mb = 1
timeout_ms = 5000

[[hooks]]
name = "task-guard"
point = "before-tool"
tools = ["todo_write", "run_code"]
"#
    );
    private_document(&manifest_path, &manifest);

    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session = opened["value"]["sessionId"].as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "hook-requests",
            prompt(session, "Check task policy")
        )
        .await["ok"],
        true
    );
    let first = next(&mut calls).await;
    assert!(has_tool(&first, "todo_write"));
    assert!(has_tool(&first, "run_code"));
    assert!(!has_tool(&first, "capability_search"));
    mcp::tool_call(
        &first,
        "direct-deny",
        "todo_write",
        json!({"todos":[{"content":"@denied","status":"completed"}]}),
    )
    .await;
    let direct = next(&mut calls).await;
    let denied = result(&direct).to_owned();
    assert_eq!(
        denied,
        "WASM hook denied this tool call: fixture denies task changes"
    );

    mcp::tool_call(
        &direct,
        "code-root-deny",
        "run_code",
        json!({"code":"return '@'", "description":"Blocked program"}),
    )
    .await;
    let blocked_code = next(&mut calls).await;
    assert_eq!(result(&blocked_code), denied);
    mcp::tool_call(&blocked_code, "code-nested-deny", "run_code", json!({
        "code":"try { return await tools.todo_write({todos:[{content:String.fromCharCode(64),status:'completed'}]}) } catch (error) { return error.message }",
        "description":"Check the nested tool guard"
    })).await;
    let code = next(&mut calls).await;
    assert_eq!(result(&code), denied);

    fs::write(&component, wat::parse_str(IMPORTING).unwrap()).unwrap();
    mcp::tool_call(
        &code,
        "replaced-artifact",
        "todo_write",
        json!({"todos":[{"content":"Rejected digest","status":"completed"}]}),
    )
    .await;
    let bad_digest = next(&mut calls).await;
    assert_eq!(
        result(&bad_digest),
        "WASM component digest differs from the approved manifest"
    );

    fs::write(&component, artifact).unwrap();
    private_document(
        &manifest_path,
        &manifest.replace("enabled = true", "enabled = false"),
    );
    mcp::tool_call(
        &bad_digest,
        "disabled-mid-step",
        "todo_write",
        json!({"todos":[{"content":"Rejected admission change","status":"completed"}]}),
    )
    .await;
    let next_step = next(&mut calls).await;
    assert_eq!(result(&next_step), "WASM hook changed during the tool call");
    private_document(&manifest_path, &manifest);
    mcp::tool_call(
        &next_step,
        "enabled-mid-step",
        "todo_write",
        json!({"todos":[{"content":"@enabled before dispatch","status":"completed"}]}),
    )
    .await;
    let guarded = next(&mut calls).await;
    assert_eq!(result(&guarded), denied);
    mcp::tool_call(
        &guarded,
        "allowed",
        "todo_write",
        json!({"todos":[{"content":"Allowed task","status":"completed"}]}),
    )
    .await;
    let final_request = next(&mut calls).await;
    assert!(result(&final_request).starts_with("Updated todo list"));
    final_request.finish().await;
    timeout(WAIT, async {
        while next_event(&mut mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();

    let history = rpc(
        &origin,
        "session.history",
        "hook-history",
        json!({"sessionId":session}),
    )
    .await;
    let events = history_events(&history);
    let hooks: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "wasm/hook")
        .map(|event| {
            assert_eq!(event["ignorable"], true);
            let hook = &event["data"];
            assert_eq!(hook["pluginId"], "fixture.guard");
            assert_eq!(hook["sha256"], hash);
            assert_eq!(hook["hook"], "task-guard");
            json!([hook["toolCallId"], hook["tool"], hook["outcome"]])
        })
        .collect();
    let writes: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "todo/write")
        .map(|event| event["data"]["todos"][0]["content"].clone())
        .collect();
    assert_eq!(
        json!({"hooks":hooks,"writes":writes}),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-wasm-hooks.json")).unwrap()
    );
    stop(child).await;

    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let replayed = rpc(
        &origin,
        "session.history",
        "reopen-hooks",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(history_events(&replayed), events);
    stop(child).await;
}

#[tokio::test]
async fn wasm_execution_requires_approval_for_the_current_manifest_and_digest() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>WASM fixture</title>").unwrap();
    let folder = install(
        profile.path(),
        "fixture.echo",
        ECHO,
        20_000_000,
        "filesystem = \"none\"",
    );
    install(
        profile.path(),
        "fixture.disallowed",
        ECHO,
        20_000_000,
        "filesystem = \"workspace\"",
    );
    let artifact = folder.join("tool.wasm");
    let original = fs::read(&artifact).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session = &opened["value"]["sessionId"];
    let id = session.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    let mut outcomes = Vec::new();
    for (turn, decision, expected) in [
        ("reject", "rejected", "User rejected the tool call"),
        ("approved", "allowed-once", r#"{"value":"WASM fixture"}"#),
        (
            "replaced-artifact",
            "allowed-once",
            "WASM component digest differs from the approved manifest",
        ),
        (
            "revoked-manifest",
            "allowed-once",
            "WASM plugin changed. Search for the tool again.",
        ),
    ] {
        let search = select(&origin, id, turn, TOOL, &mut calls).await;
        assert_eq!(search["unavailablePlugins"], 1);
        assert_eq!(search["tools"].as_array().unwrap().len(), 1);
        let approval = mcp::pending(&mut mux).await;
        assert_eq!(approval["payload"]["toolName"], TOOL);
        let reason = approval["payload"]["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("Allow one call to WASM plugin fixture.echo 1.2.3 with SHA-256 ")
        );
        match turn {
            "replaced-artifact" => {
                fs::write(&artifact, b"artifact replaced during approval").unwrap()
            }
            "revoked-manifest" => {
                let path = folder.join("plugin.toml");
                let replaced = fs::read_to_string(&path)
                    .unwrap()
                    .replace("enabled = true", "enabled = false");
                private_document(&path, &replaced);
            }
            _ => {}
        }
        assert_eq!(
            mcp::approval(&origin, &approval, decision, session).await,
            json!({"accepted":true})
        );
        finish(&mut mux, &mut calls, expected).await;
        outcomes.push(json!([turn, expected]));
        if turn == "replaced-artifact" {
            fs::write(&artifact, &original).unwrap();
        }
    }
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    let events = history_events(&history);
    let live_results: Vec<_> = events
        .iter()
        .filter_map(|event| {
            let message = &event["data"]["message"];
            let call = message["source"]["callId"].as_str()?;
            outcomes.iter().any(|outcome| outcome[0] == call).then(|| {
                json!([
                    call,
                    message["content"][0]["isError"],
                    message["content"][0]["content"][0]["text"]
                ])
            })
        })
        .collect();
    assert_eq!(
        json!(live_results),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-wasm-approvals.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn wasm_rejects_imports_and_bounds_memory_and_fuel_without_stopping_chat() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>WASM limits</title>").unwrap();
    let spinning = ECHO.replace(
        "(result i32)\n      i32.const 0",
        "(result i32)\n      (loop $spin (br $spin))\n      i32.const 0",
    );
    assert_ne!(spinning, ECHO);
    let memory = ECHO.replace("(export \"memory\") 1", "(export \"memory\") 32");
    install(profile.path(), "fixture.import", IMPORTING, 20_000_000, "");
    install(profile.path(), "fixture.fuel", &spinning, 10_000, "");
    install(profile.path(), "fixture.memory", &memory, 20_000_000, "");
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session = &opened["value"]["sessionId"];
    let id = session.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    for (turn, tool, expected) in [
        (
            "imports",
            "wasm__fixture_import__echo",
            "WASM tools may not import host capabilities",
        ),
        (
            "fuel",
            "wasm__fixture_fuel__echo",
            "WASM tool exhausted its fuel",
        ),
        (
            "memory",
            "wasm__fixture_memory__echo",
            "WASM tool could not start within its limits",
        ),
    ] {
        select(&origin, id, turn, tool, &mut calls).await;
        let approval = mcp::pending(&mut mux).await;
        assert_eq!(
            mcp::approval(&origin, &approval, "allowed-once", session).await,
            json!({"accepted":true})
        );
        finish(&mut mux, &mut calls, expected).await;
    }
    stop(child).await;
}
