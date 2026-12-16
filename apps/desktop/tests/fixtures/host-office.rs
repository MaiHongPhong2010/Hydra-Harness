//! Exercise Office skill activation and native/Code Mode catalogs through the running Host.

use super::*;

const DOCUMENT_TOOLS: [&str; 3] = [
    "document_render",
    "document_convert",
    "document_recalculate",
];

async fn launch(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, web, endpoint);
    command.env_remove("HYDRA_OFFICE_ENGINE_ROOT");
    start_command(command).await
}

fn web_entry(web: &Path) {
    fs::write(web.join("index.html"), "<title>Office fixture</title>").unwrap();
    fs::write(web.join("source.docx"), b"Source left untouched").unwrap();
}

async fn apply(origin: &str, method: &str, payload: Value) -> Value {
    let response = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(response["ok"], true, "{method}: {response}");
    response["value"].clone()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn finish(call: ModelCall, mux: &mut WebSocketStream<TcpStream>) {
    call.answer("Office fixture completed.").await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

fn names(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

fn documents(call: &ModelCall, code: bool) -> Vec<&'static str> {
    if code {
        assert_eq!(names(call), ["ask_user_question", "run_code"]);
        let system = call.payload["messages"][0]["content"].as_str().unwrap();
        DOCUMENT_TOOLS
            .into_iter()
            .filter(|name| {
                let count = system.matches(&format!("\"name\":\"{name}\"")).count();
                assert!(count <= 1, "duplicated {name} in Code Mode: {system}");
                count == 1
            })
            .collect()
    } else {
        let names = names(call);
        DOCUMENT_TOOLS
            .into_iter()
            .filter(|name| {
                let count = names.iter().filter(|actual| *actual == name).count();
                assert!(count <= 1, "duplicated {name} in {names:?}");
                count == 1
            })
            .collect()
    }
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

async fn load(call: &ModelCall, code: bool, id: &str, name: &str) {
    if code {
        mcp::tool_call(
            call,
            id,
            "run_code",
            json!({"code":format!("return await tools.skill({{name:{}}});", json!(name)),"description":"Load the Office workflow"}),
        )
        .await;
    } else {
        mcp::tool_call(call, id, "skill", json!({"name":name})).await;
    }
}

async fn inventory(origin: &str) -> Vec<String> {
    let inventory = apply(
        origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let names: Vec<_> = inventory["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["entryId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names.len(), 63);
    assert_eq!(
        names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        names.len()
    );
    for module in ["hydra-native:ralph", "hydra-native:lsp", "hydra-native:browser-decisions", "hydra-native:research-policy"] {
        assert_eq!(names.iter().filter(|name| name.as_str() == module).count(), 1);
    }
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_str() == "hydra-native:office-kit")
            .count(),
        1
    );
    names
}

fn snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-office.json")).unwrap();
    assert_eq!(actual, expected[section], "Office {section}: {actual:#}");
}

#[tokio::test]
async fn office_skill_adds_direct_tools_once_and_restores_the_native_header_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    web_entry(web.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = launch(profile.path(), web.path(), &endpoint).await;
    let registry = inventory(&origin).await;
    let mut mux = socket(&origin, "events.mux").await;
    let session = "office-direct";
    apply(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":web.path()}),
    )
    .await;
    let catalog = apply(&origin, "skill.list", json!({"sessionId":session})).await;
    let office: Vec<_> = catalog["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|skill| skill["name"] == "office")
        .collect();
    assert_eq!(office.len(), 1);
    assert_eq!(office[0]["modelInvocable"], true);
    apply(
        &origin,
        "session.prompt",
        prompt(session, "Inspect the Office workflow"),
    )
    .await;
    let initial = next(&mut calls).await;
    let initial_tools = documents(&initial, false);
    assert!(initial_tools.is_empty());
    mcp::tool_call(
        &initial,
        "office-before-load",
        "document_convert",
        json!({"input":"source.docx","format":"pdf"}),
    )
    .await;
    let unknown = next(&mut calls).await;
    assert_eq!(result(&unknown, "office-before-load"), "Unknown tool");
    load(&unknown, false, "office-failed-load", "missing-office").await;
    let failed = next(&mut calls).await;
    assert!(documents(&failed, false).is_empty());
    load(&failed, false, "office-load", "office").await;
    let loaded = next(&mut calls).await;
    assert!(result(&loaded, "office-load").contains("# Office tasks"));
    assert_eq!(documents(&loaded, false), DOCUMENT_TOOLS);
    load(&loaded, false, "office-repeated-load", "office").await;
    let repeated = next(&mut calls).await;
    assert_eq!(documents(&repeated, false), DOCUMENT_TOOLS);
    mcp::tool_call(
        &repeated,
        "office-missing-engine",
        "document_convert",
        json!({"input":"source.docx","format":"pdf"}),
    )
    .await;
    let unavailable = next(&mut calls).await;
    assert_eq!(
        result(&unavailable, "office-missing-engine"),
        "The document converter is unavailable."
    );
    let history = rpc(
        &origin,
        "session.history",
        "office-failure-history",
        json!({"sessionId":session}),
    )
    .await;
    let events = history_events(&history);
    let failure = events
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["source"]["callId"] == "office-missing-engine"
        })
        .unwrap()["data"]["error"]
        .clone();
    assert_eq!(
        failure,
        json!({"name":"OfficeToolError","code":"OFFICE_UNAVAILABLE"})
    );
    finish(unavailable, &mut mux).await;
    apply(
        &origin,
        "session.prompt",
        prompt(session, "Continue the Office workflow"),
    )
    .await;
    let next_turn = next(&mut calls).await;
    assert_eq!(documents(&next_turn, false), DOCUMENT_TOOLS);
    finish(next_turn, &mut mux).await;
    assert_eq!(inventory(&origin).await, registry);
    assert_eq!(
        fs::read(web.path().join("source.docx")).unwrap(),
        b"Source left untouched"
    );
    stop(child).await;

    let (child, origin) = launch(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    apply(
        &origin,
        "session.prompt",
        prompt(session, "Resume the Office workflow"),
    )
    .await;
    let restored = next(&mut calls).await;
    let restored_tools = documents(&restored, false);
    assert_eq!(restored_tools, DOCUMENT_TOOLS);
    snapshot(
        "direct",
        json!({"catalog":office[0]["name"],"initial":initial_tools,"afterLoad":DOCUMENT_TOOLS,"afterRepeatedLoad":DOCUMENT_TOOLS,"nextTurn":DOCUMENT_TOOLS,"coldResume":restored_tools,"missingEngine":{"text":result(&restored, "office-missing-engine"),"error":failure}}),
    );
    finish(restored, &mut mux).await;
    assert_eq!(inventory(&origin).await, registry);
    stop(child).await;
}

#[tokio::test]
async fn code_mode_retains_activation_while_live_and_requires_a_skill_reload_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    web_entry(web.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = launch(profile.path(), web.path(), &endpoint).await;
    let registry = inventory(&origin).await;
    let mut mux = socket(&origin, "events.mux").await;
    let session = "office-code";
    apply(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":web.path(),"agentPreset":"code"}),
    )
    .await;
    apply(
        &origin,
        "session.prompt",
        prompt(session, "Load the Office workflow in Code Mode"),
    )
    .await;
    let initial = next(&mut calls).await;
    assert!(documents(&initial, true).is_empty());
    load(&initial, true, "office-code-load", "office").await;
    let loaded = next(&mut calls).await;
    assert!(result(&loaded, "office-code-load").contains("# Office tasks"));
    assert_eq!(documents(&loaded, true), DOCUMENT_TOOLS);
    mcp::tool_call(&loaded, "office-code-missing-engine", "run_code", json!({"code":"try { await tools.document_convert({input:'source.docx',format:'pdf'}); } catch (error) { return String(error); }","description":"Check the configured document converter"})).await;
    let unavailable = next(&mut calls).await;
    assert!(result(&unavailable, "office-code-missing-engine")
        .contains("The document converter is unavailable."));
    finish(unavailable, &mut mux).await;
    apply(
        &origin,
        "session.prompt",
        prompt(session, "Continue the same Code Mode Agent"),
    )
    .await;
    let next_turn = next(&mut calls).await;
    assert_eq!(documents(&next_turn, true), DOCUMENT_TOOLS);
    finish(next_turn, &mut mux).await;
    assert_eq!(inventory(&origin).await, registry);
    stop(child).await;

    let (child, origin) = launch(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    apply(
        &origin,
        "session.prompt",
        prompt(session, "Resume Code Mode after restart"),
    )
    .await;
    let cold = next(&mut calls).await;
    let cold_tools = documents(&cold, true);
    assert!(cold_tools.is_empty());
    load(&cold, true, "office-code-reload", "office").await;
    let reloaded = next(&mut calls).await;
    let restored = documents(&reloaded, true);
    assert_eq!(restored, DOCUMENT_TOOLS);
    snapshot(
        "code",
        json!({"initial":[],"afterLoad":DOCUMENT_TOOLS,"nextTurn":DOCUMENT_TOOLS,"coldResume":cold_tools,"afterReload":restored}),
    );
    finish(reloaded, &mut mux).await;
    assert_eq!(inventory(&origin).await, registry);
    stop(child).await;
}

#[tokio::test]
async fn user_office_invocation_admits_document_tools_and_minimal_keeps_its_explicit_catalog() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    web_entry(web.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = launch(profile.path(), web.path(), &endpoint).await;
    let registry = inventory(&origin).await;
    let mut mux = socket(&origin, "events.mux").await;
    for (session, preset) in [("office-slash", "standard"), ("office-minimal", "minimal")] {
        apply(
            &origin,
            "session.create",
            json!({"sessionId":session,"cwd":web.path(),"agentPreset":preset}),
        )
        .await;
        apply(&origin, "session.prompt", prompt(session, "/office")).await;
        let call = next(&mut calls).await;
        let docs = documents(&call, false);
        if preset == "standard" {
            assert_eq!(docs, DOCUMENT_TOOLS);
            assert!(model_inputs(&call)
                .iter()
                .any(|input| input.contains("# Office tasks")));
        } else {
            assert!(docs.is_empty());
        }
        finish(call, &mut mux).await;
        let history = rpc(
            &origin,
            "session.history",
            "office-slash-history",
            json!({"sessionId":session}),
        )
        .await;
        let activations: Vec<_> = history_events(&history)
            .iter()
            .filter(|event| {
                event["type"] == "user/message"
                    && event["data"]["source"]["kind"] == "skill-invocation"
            })
            .map(|event| event["data"]["source"]["name"].clone())
            .collect();
        snapshot(preset, json!({"tools":docs,"skillInvocations":activations}));
        assert_eq!(inventory(&origin).await, registry);
    }
    stop(child).await;
}
