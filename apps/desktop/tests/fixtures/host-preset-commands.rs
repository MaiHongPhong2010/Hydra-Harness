//! Compare slash-command scope with each Agent's compiled preset and replayed selection.

use super::*;
use std::collections::BTreeSet;

const EMPTY: &str = "[{\"id\":\"persona\",\"name\":\"@deepseek-ai/dsh-persona\",\"config\":{\"prefix\":\"Command scope fixture.\",\"complete\":true,\"includeRuntimeContext\":false}}]";

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let response = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(response["ok"], true, "{method}: {response}");
    response["value"].clone()
}

fn document(profile: &Path, id: &str, contents: &str) {
    let directory = profile.join(".agent-presets").join(id);
    fs::create_dir_all(&directory).unwrap();
    private_document(&directory.join("agent.cordis.yml"), contents);
}

async fn commands(origin: &str, session: &str) -> Vec<String> {
    let value = call(origin, "commands/list", json!({"args":{"agentId":session}})).await;
    let names: Vec<_> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        names.len(),
        names.iter().collect::<BTreeSet<_>>().len(),
        "{names:?}"
    );
    let mut scoped: Vec<_> = names
        .into_iter()
        .filter(|name| matches!(name.as_str(), "goal" | "plan"))
        .collect();
    scoped.sort();
    scoped
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "preset-command-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}

async fn goal(origin: &str, session: &str) -> Value {
    let result = call(
        origin,
        "commands/execute",
        json!({"args":{"agentId":session,"line":"/goal","images":[]}}),
    )
    .await;
    assert_eq!(result["result"]["kind"], "success", "{result}");
    result["result"].clone()
}

fn scrub_commands(events: &[Value]) -> Vec<Value> {
    let rows: Vec<_> = events
        .iter()
        .filter(|event| matches!(event["type"].as_str(), Some("command/run" | "command/done")))
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["type"], "command/run");
    assert_eq!(rows[1]["type"], "command/done");
    assert_eq!(rows[0]["data"]["commandId"], rows[1]["data"]["commandId"]);
    rows.into_iter()
        .map(|row| {
            let mut data = row["data"].clone();
            assert!(data["commandId"].as_str().is_some_and(|id| !id.is_empty()));
            data["commandId"] = json!("<command-id>");
            json!({"type":row["type"],"data":data})
        })
        .collect()
}

#[tokio::test]
async fn preset_commands_follow_compiled_scope_pin_live_commands_and_resolve_again_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Preset command scope</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    call(
        &origin,
        "agentPreset.copy",
        json!({"from":"standard","agentPreset":"command-authored","name":"Authored Standard"}),
    )
    .await;
    document(profile.path(), "command-empty", EMPTY);
    document(
        profile.path(),
        "command-goal-only",
        r#"[{"id":"goal-command","name":"@deepseek-ai/dsh-command-goal"}]"#,
    );
    let mut roster = Vec::new();
    for (preset, expected) in [
        ("standard", vec!["goal", "plan"]),
        ("code", vec!["goal", "plan"]),
        ("cordis", vec!["goal", "plan"]),
        ("command-authored", vec!["goal", "plan"]),
        ("minimal", vec![]),
        ("chat", vec![]),
        ("command-empty", vec![]),
        ("command-goal-only", vec!["goal"]),
    ] {
        let session = format!("preset-scope-{preset}");
        call(
            &origin,
            "session.create",
            json!({"sessionId":session,"cwd":web.path(),"agentPreset":preset}),
        )
        .await;
        let actual = commands(&origin, &session).await;
        assert_eq!(actual, expected, "{preset}");
        roster.push(json!({"preset":preset,"commands":actual}));
    }
    let authored = "preset-scope-command-authored";
    let result = goal(&origin, authored).await;
    let recorded = history(&origin, authored).await;
    let scrubbed = scrub_commands(&recorded);
    document(profile.path(), "command-authored", EMPTY);
    let pinned = commands(&origin, authored).await;
    assert_eq!(pinned, ["goal", "plan"]);
    call(&origin,"session.create",json!({"sessionId":"preset-new-generation","cwd":web.path(),"agentPreset":"command-authored"})).await;
    let fresh = commands(&origin, "preset-new-generation").await;
    assert!(fresh.is_empty());
    assert_eq!(history(&origin, authored).await, recorded);
    let transcript = transcript_path(profile.path(), authored);
    let bytes = fs::read(&transcript).unwrap();
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, authored).await, recorded);
    assert_eq!(fs::read(&transcript).unwrap(), bytes);
    let restored = commands(&origin, authored).await;
    assert!(restored.is_empty());
    assert_eq!(scrub_commands(&history(&origin, authored).await), scrubbed);
    assert!(calls.try_recv().is_err());
    let actual = json!({"roster":roster,"goalResult":result,"transcript":scrubbed,
        "pinnedAfterSourceEdit":pinned,"freshAfterSourceEdit":fresh,"restoredAfterSourceEdit":restored,"modelRequests":0});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-preset-commands.json")).unwrap();
    assert_eq!(actual, expected["scope"], "{actual:#}");
    stop(child).await;
}

#[tokio::test]
async fn preset_commands_reject_native_and_alias_command_duplicates_on_create_and_select() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Duplicate preset commands</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    document(
        profile.path(),
        "command-duplicate",
        r#"[{"id":"goal-native","name":"hydra-native:goal","config":{"tools":[]}},{"id":"goal-alias","name":"@deepseek-ai/dsh-command-goal"}]"#,
    );
    call(
        &origin,
        "session.create",
        json!({"sessionId":"command-selection","cwd":web.path(),"agentPreset":"standard"}),
    )
    .await;
    let baseline = commands(&origin, "command-selection").await;
    let mut failures = Vec::new();
    for (method, payload) in [
        (
            "session.create",
            json!({"sessionId":"command-rejected","cwd":web.path(),"agentPreset":"command-duplicate"}),
        ),
        (
            "agentPreset.select",
            json!({"sessionId":"command-selection","agentPreset":"command-duplicate"}),
        ),
    ] {
        let result = rpc(&origin, method, "reject-duplicate-command", payload).await;
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["error"]["code"], "agent-preset-invalid", "{result}");
        assert_eq!(commands(&origin, "command-selection").await, baseline);
        failures.push(json!({"method":method,"code":result["error"]["code"]}));
    }
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-preset-commands.json")).unwrap();
    assert_eq!(json!(failures), expected["duplicates"]);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
