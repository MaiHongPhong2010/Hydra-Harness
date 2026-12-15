//! Verify required directory context and selected local directories through the native Host.

use super::*;
use std::collections::BTreeSet;

const SOURCE: &str = "@hydraharness/harness-system-prompt";
const SECTION: &str = "working-directory:current";
const PREFIX: &str =
    "Current runtime context. This snapshot supersedes earlier runtime-context snapshots.\n\n";

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "directory-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    history_events(&result)
}

async fn ended(origin: &str, session: &str, turns: usize, reason: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, session).await;
            let ends = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect::<Vec<_>>();
            if ends.len() == turns {
                assert_eq!(
                    ends.last().unwrap()["data"]["reason"]["kind"],
                    reason,
                    "{events:#?}"
                );
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn directory_events(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "plugin"
                && event["data"]["source"]["plugin"] == SOURCE
                && event["data"]["source"]["sections"]
                    .as_array()
                    .is_some_and(|sections| {
                        sections.iter().any(|section| section["name"] == SECTION)
                    })
        })
        .cloned()
        .collect()
}

fn directory_line(cwd: &str) -> String {
    format!("Current working directory: {}.", json!(cwd))
}

fn assert_snapshot(event: &Value, cwd: &str) {
    let line = directory_line(cwd);
    assert_eq!(event["surfaceOp"], "append");
    assert_eq!(event["data"]["role"], "user");
    assert_eq!(
        event["data"]["source"],
        json!({"kind":"plugin","plugin":SOURCE,"form":"snapshot","sections":[{"name":SECTION,"text":line}]})
    );
    assert_eq!(
        event["data"]["content"],
        json!([{"type":"text","text":format!("{PREFIX}{line}")} ])
    );
}

fn assert_wire(call: &ModelCall, cwd: &str) {
    let line = directory_line(cwd);
    let messages = call.payload["messages"].as_array().unwrap();
    assert!(messages
        .iter()
        .filter(|message| message["role"] == "system")
        .all(|message| !message["content"]
            .to_string()
            .contains("Current working directory:")));
    let matching = messages
        .iter()
        .filter(|message| {
            message["role"] == "user"
                && message["content"].as_str() == Some(&format!("{PREFIX}{line}"))
        })
        .count();
    assert_eq!(matching, 1, "{}", call.payload);
}

async fn directory(origin: &str, session: &str) -> Value {
    call(
        origin,
        "session.workingDirectory",
        json!({"sessionId":session}),
    )
    .await
}

async fn set_directory(origin: &str, session: &str, path: &Path) -> Value {
    call(
        origin,
        "session.setWorkingDirectory",
        json!({"sessionId":session,"cwd":path}),
    )
    .await
}

fn snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-working-directory.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn required_working_directory_context_reaches_every_preset_and_survives_replay() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Required directory context</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let authored = profile.path().join(".agent-presets/directory-authored");
    fs::create_dir_all(&authored).unwrap();
    private_document(&authored.join("agent.cordis.yml"), &json!([{"id":"persona","name":"@hydraharness/harness-persona","config":{"prefix":"Only this complete persona is in the system prompt.","complete":true,"includeRuntimeContext":false}}]).to_string());
    let inventory = call(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let modules = inventory["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["moduleName"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        modules.len(),
        modules.iter().copied().collect::<BTreeSet<_>>().len()
    );
    let mut observed = Vec::new();
    for preset in [
        "standard",
        "chat",
        "code",
        "minimal",
        "cordis",
        "directory-authored",
    ] {
        let session = format!("directory-preset-{preset}");
        call(
            &origin,
            "session.create",
            json!({"sessionId":session,"cwd":project.path(),"agentPreset":preset}),
        )
        .await;
        let current = directory(&origin, &session).await;
        let cwd = current["cwd"].as_str().unwrap();
        assert_eq!(current["original"], current["cwd"]);
        call(
            &origin,
            "session.prompt",
            prompt(&session, "Name the directory from required context."),
        )
        .await;
        let first = next(&mut calls).await;
        assert_wire(&first, cwd);
        let first_events = directory_events(&history(&origin, &session).await);
        assert_eq!(first_events.len(), 1);
        assert_snapshot(&first_events[0], cwd);
        first.answer("The directory context is available.").await;
        ended(&origin, &session, 1, "completed").await;
        call(
            &origin,
            "session.prompt",
            prompt(&session, "Keep the same working directory."),
        )
        .await;
        let second = next(&mut calls).await;
        assert_wire(&second, cwd);
        assert_eq!(
            directory_events(&history(&origin, &session).await),
            first_events
        );
        second.answer("The same context remains available.").await;
        ended(&origin, &session, 2, "completed").await;
        observed.push(json!({"preset":preset,"contextEvents":1,"systemContainsDirectory":false,"requiredWhenOptionalContextOff":true}));
    }
    assert_eq!(
        call(
            &origin,
            "pluginInventory/list",
            json!({"args":{"request":{}}})
        )
        .await,
        inventory
    );
    let before = history(&origin, "directory-preset-chat").await;
    let path = transcript_path(profile.path(), "directory-preset-chat");
    let bytes = fs::read(&path).unwrap();
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, "directory-preset-chat").await, before);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(calls.try_recv().is_err());
    snapshot(
        "presets",
        json!({"presets":observed,"sameRegistry":true,"replayKeepsBytes":true,"modelRequests":12}),
    );
    stop(child).await;
}

#[tokio::test]
async fn selected_directory_drives_relative_reads_and_recovers_to_original_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Selected directory</title>",
    )
    .unwrap();
    let selected = project.path().join("selected directory");
    fs::create_dir(&selected).unwrap();
    fs::write(
        project.path().join("sentinel.txt"),
        "ROOT_DIRECTORY_SENTINEL",
    )
    .unwrap();
    fs::write(selected.join("sentinel.txt"), "SELECTED_DIRECTORY_SENTINEL").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let workspace = call(&origin, "workspace.create", json!({"path":project.path()})).await;
    let session = "selected-working-directory";
    call(&origin, "session.create", json!({"sessionId":session,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"})).await;
    let original = directory(&origin, session).await["cwd"]
        .as_str()
        .unwrap()
        .to_owned();
    let chosen = set_directory(&origin, session, &selected).await;
    assert_eq!(chosen["original"], original);
    assert_ne!(chosen["cwd"], chosen["original"]);
    let selected_cwd = chosen["cwd"].as_str().unwrap().to_owned();
    for rejected in [
        foreign.path().to_path_buf(),
        project.path().join("missing-child"),
        PathBuf::from("relative-child"),
    ] {
        let result = rpc(
            &origin,
            "session.setWorkingDirectory",
            "refused-directory",
            json!({"sessionId":session,"cwd":rejected}),
        )
        .await;
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(directory(&origin, session).await, chosen);
    }
    call(
        &origin,
        "session.prompt",
        prompt(session, "Read sentinel.txt in the selected directory."),
    )
    .await;
    let first = next(&mut calls).await;
    assert_wire(&first, &selected_cwd);
    mcp::tool_call(
        &first,
        "selected-read",
        "read",
        json!({"file_path":"sentinel.txt"}),
    )
    .await;
    let second = next(&mut calls).await;
    let result = second.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "selected-read")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(result.contains("SELECTED_DIRECTORY_SENTINEL"), "{result}");
    assert!(!result.contains("ROOT_DIRECTORY_SENTINEL"), "{result}");
    assert_wire(&second, &selected_cwd);
    second.answer("The selected-directory file was read.").await;
    let saved = ended(&origin, session, 1, "completed").await;
    assert_eq!(directory_events(&saved).len(), 1);
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, saved);
    assert_eq!(directory(&origin, session).await, chosen);
    let moved = project.path().join("moved-selected-directory");
    fs::rename(&selected, &moved).unwrap();
    call(
        &origin,
        "session.prompt",
        prompt(
            session,
            "Continue after the selected directory disappeared.",
        ),
    )
    .await;
    let recovered = next(&mut calls).await;
    assert_wire(&recovered, &original);
    let events = history(&origin, session).await;
    let snapshots = directory_events(&events);
    assert_eq!(snapshots.len(), 2);
    assert_snapshot(snapshots.last().unwrap(), &original);
    let changes = events
        .iter()
        .filter(|event| event["type"] == "workspace-root/change")
        .collect::<Vec<_>>();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0]["data"]["cwd"], selected_cwd);
    assert_eq!(changes[1]["data"]["cwd"], original);
    let recovery_text = format!(
        "The working directory {} is unavailable. The working directory is now {}.",
        json!(selected_cwd),
        json!(original)
    );
    let notices = recovered.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| {
            message["role"] == "user" && message["content"].as_str() == Some(recovery_text.as_str())
        })
        .count();
    assert_eq!(notices, 1, "{}", recovered.payload);
    recovered
        .answer("The original directory was restored.")
        .await;
    ended(&origin, session, 2, "completed").await;
    let current = directory(&origin, session).await;
    assert_eq!(current["cwd"], original);
    assert_eq!(current["original"], original);
    snapshot(
        "selection",
        json!({"relativeReadUsesSelection":true,"rejectedChangesKeepSelection":3,"coldSelectionPreserved":true,"automaticRecovery":true,"changeEvents":2,"contextEvents":2,"recoveryNotices":1,"modelRequests":3}),
    );
    stop(child).await;
}

#[tokio::test]
async fn directory_notice_keeps_blank_agent_preset_switchable_across_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let selected = project.path().join("selected");
    fs::create_dir(&selected).unwrap();
    fs::write(web.path().join("index.html"), "<title>Blank preset</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let session = "blank-working-directory";
    call(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":project.path(),"agentPreset":"standard"}),
    )
    .await;
    let saved = set_directory(&origin, session, &selected).await;
    let inventory = call(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    for preset in ["chat", "code", "minimal", "cordis", "standard"] {
        let changed = call(
            &origin,
            "agentPreset.select",
            json!({"sessionId":session,"agentPreset":preset}),
        )
        .await;
        assert_eq!(changed["agentPreset"], preset);
    }
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let changed = call(
        &origin,
        "agentPreset.select",
        json!({"sessionId":session,"agentPreset":"chat"}),
    )
    .await;
    assert_eq!(changed["agentPreset"], "chat");
    assert_eq!(
        call(
            &origin,
            "pluginInventory/list",
            json!({"args":{"request":{}}})
        )
        .await,
        inventory
    );
    assert_eq!(directory(&origin, session).await, saved);
    assert!(calls.try_recv().is_err());
    call(
        &origin,
        "session.prompt",
        prompt(
            session,
            "Continue with the selected preset and working directory.",
        ),
    )
    .await;
    let request = next(&mut calls).await;
    assert_wire(&request, saved["cwd"].as_str().unwrap());
    request.answer("The working directory is unchanged.").await;
    let events = ended(&origin, session, 1, "completed").await;
    assert_eq!(directory_events(&events).len(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event["type"] == "user/message"
                    && event["data"]["source"]["kind"] == "working-directory"
            })
            .count(),
        1
    );
    let locked = rpc(
        &origin,
        "agentPreset.select",
        "started-preset",
        json!({"sessionId":session,"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(locked["ok"], false);
    assert_eq!(locked["error"]["code"], "agent-preset-locked");
    stop(child).await;
}

#[tokio::test]
async fn unavailable_original_directory_stops_before_model_dispatch() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let project = parent.path().join("original-project");
    fs::create_dir(&project).unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Unavailable directory</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let session = "unavailable-working-directory";
    call(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":project,"agentPreset":"chat"}),
    )
    .await;
    fs::rename(&project, parent.path().join("relocated-project")).unwrap();
    call(
        &origin,
        "session.prompt",
        prompt(
            session,
            "The missing original directory prevents this request.",
        ),
    )
    .await;
    let events = ended(&origin, session, 1, "error").await;
    assert!(
        events
            .iter()
            .any(|event| event.to_string().contains("WORKING_DIRECTORY_UNAVAILABLE")),
        "{events:#?}"
    );
    assert!(directory_events(&events).is_empty());
    assert!(calls.try_recv().is_err());
    snapshot(
        "unavailable",
        json!({"error":"WORKING_DIRECTORY_UNAVAILABLE","modelRequests":0,"directorySnapshots":0}),
    );
    stop(child).await;
}
