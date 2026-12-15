//! Read alternate transcript versions through actual model tools without selecting their paths.

use super::*;

const LIST: &str = "session_version_list";
const READ: &str = "session_version_read";
const MODULE: &str = "hydra-native:session-version-tools";

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn send(origin: &str, id: &str, text: &str) {
    let response = call(origin, "session.prompt", prompt(id, text)).await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn history(origin: &str, id: &str) -> Value {
    let response = call(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    response
}

async fn idle(origin: &str, id: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let listing = call(origin, "session.list", json!({})).await;
            if listing["value"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["sessionId"] == id && item["running"] == false)
            {
                return history(origin, id).await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn offered(model: &ModelCall, name: &str) -> bool {
    model.payload["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|tool| tool["function"]["name"] == name)
}

fn result(model: &ModelCall, id: &str) -> String {
    model.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn is_error(rows: &[Value], id: &str) -> bool {
    rows.iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .unwrap()["data"]["message"]["content"][0]["isError"]
        .as_bool()
        .unwrap()
}

fn raw(profile: &Path, id: &str) -> Vec<Value> {
    let bytes =
        zstd::stream::decode_all(fs::read(transcript_path(profile, id)).unwrap().as_slice())
            .unwrap();
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .skip(1)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn off_list_preset(profile: &Path) {
    let directory = profile.join(".agent-presets/version-tools-off-list");
    fs::create_dir_all(&directory).unwrap();
    private_document(&directory.join("agent.cordis.yml"),
        "- id: presentation\n  name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n- id: todo\n  name: 'hydra-native:todo'\n  config: {tools: [todo_write]}\n");
}

fn reader_preset(profile: &Path) {
    let directory = profile.join(".agent-presets/version-tools-reader");
    fs::create_dir_all(&directory).unwrap();
    private_document(&directory.join("agent.cordis.yml"),
        "- id: presentation\n  name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n- id: versions\n  name: 'hydra-native:session-version-tools'\n  config:\n    namespaces:\n      tool-session-version: {maxReferenceBytes: 256, catalogPageSize: 1}\n    tools: [session_version_list, session_version_read]\n");
}

fn snapshot(observed: Value) {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-version-tools.json");
    let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        observed,
        expected,
        "ACTUAL native-version-tools.json\n{}\nEND ACTUAL",
        serde_json::to_string_pretty(&observed).unwrap()
    );
}

#[tokio::test]
async fn model_version_tools_page_logged_paths_preserve_selection_and_obey_agent_and_host_scope() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Version tool fixture</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tool-session-version":{"maxReferenceBytes":65_536,"catalogPageSize":50}})
            .to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (initial, initial_origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let default = call(
        &initial_origin,
        "session.create",
        json!({"sessionId":"version-tools-default","cwd":web.path(),"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(default["ok"], true, "{default}");
    send(
        &initial_origin,
        "version-tools-default",
        "Show the default version reading capabilities.",
    )
    .await;
    let default_model = next(&mut calls).await;
    let default_exposes_both = offered(&default_model, LIST) && offered(&default_model, READ);
    assert!(default_exposes_both);
    default_model
        .answer("Default version readers are available.")
        .await;
    idle(&initial_origin, "version-tools-default").await;
    stop(initial).await;
    off_list_preset(profile.path());
    reader_preset(profile.path());
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = "version-tools-fixture";
    let created = call(
        &origin,
        "session.create",
        json!({"sessionId":id,"cwd":web.path(),"agentPreset":"version-tools-reader"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let original_prompt = "ORIGINAL_READER_SENTINEL 😀 ".repeat(20);
    send(&origin, id, &original_prompt).await;
    let original_model = next(&mut calls).await;
    assert!(offered(&original_model, LIST) && offered(&original_model, READ));
    assert_eq!(original_model.payload["tools"].as_array().unwrap().len(), 2);
    original_model.answer("Original preserved answer.").await;
    let first = history_events(&idle(&origin, id).await);
    let message_seq = first
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    let revised = call(
        &origin,
        "session.revise",
        json!({"sessionId":id,"workspaceId":null,"idempotencyKey":"version-tools-edit",
        "edit":{"messageSeq":message_seq,"text":"REVISED_ACTIVE_PROMPT"}}),
    )
    .await;
    assert_eq!(revised["ok"], true, "{revised}");
    let version = revised["value"]["revision"]["versionId"].clone();
    next(&mut calls)
        .await
        .answer("Revised active answer.")
        .await;
    let revision_history = idle(&origin, id).await;
    assert_eq!(revision_history["value"]["versionId"], version);
    let prior_selections = raw(profile.path(), id)
        .iter()
        .filter(|event| event["type"] == "session/version-selected")
        .count();
    send(
        &origin,
        id,
        "Read the original stored version as reference material.",
    )
    .await;
    let mut model = next(&mut calls).await;
    mcp::tool_call(&model, "catalog-first", LIST, json!({})).await;
    model = next(&mut calls).await;
    let first_catalog: Value = serde_json::from_str(&result(&model, "catalog-first")).unwrap();
    assert_eq!(
        first_catalog,
        json!({"current":version,"versions":["original"],"next_offset":1})
    );
    mcp::tool_call(&model, "catalog-next", LIST, json!({"offset":1})).await;
    model = next(&mut calls).await;
    let second_catalog: Value = serde_json::from_str(&result(&model, "catalog-next")).unwrap();
    assert_eq!(
        second_catalog,
        json!({"current":version,"versions":[version.clone()],"next_offset":null})
    );
    let mut offset = 0usize;
    let mut reference = String::new();
    let mut pages = Vec::new();
    loop {
        assert!(pages.len() < 32, "bounded reference must finish");
        let call_id = format!("read-page-{}", pages.len());
        mcp::tool_call(
            &model,
            &call_id,
            READ,
            json!({"version_id":"original","offset":offset}),
        )
        .await;
        model = next(&mut calls).await;
        let page = result(&model, &call_id);
        assert!(page.len() <= 256, "UTF-8 byte bound includes metadata");
        let header = format!("Referenced session version original\nOffset {offset}\n");
        let (body, next_offset) = page
            .strip_prefix(&header)
            .unwrap()
            .rsplit_once("\nNext offset: ")
            .unwrap();
        reference.push_str(body);
        let next_offset = next_offset.to_owned();
        pages.push(page);
        if next_offset == "end" {
            break;
        }
        let next_offset: usize = next_offset.parse().unwrap();
        assert!(next_offset > offset);
        offset = next_offset;
    }
    assert!(pages.len() > 1);
    let messages: Vec<Value> = reference
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let user = messages
        .iter()
        .find(|message| {
            message["role"] == "user" && message["content"][0]["text"] == original_prompt
        })
        .unwrap();
    assert_eq!(
        user["seq"], message_seq,
        "stored citations are not reindexed"
    );
    assert!(messages.iter().any(|message| message["role"] == "assistant"
        && message["content"][0]["text"] == "Original preserved answer."));
    assert!(!reference.contains("REVISED_ACTIVE_PROMPT"));
    let split = reference[..reference.find('😀').unwrap()]
        .encode_utf16()
        .count()
        + 1;
    let invalid = [
        (
            "negative-offset",
            LIST,
            json!({"offset":-1}),
            "Invalid version catalog offset.",
        ),
        (
            "foreign-session",
            LIST,
            json!({"sessionId":"another-agent"}),
            "Invalid version catalog arguments.",
        ),
        (
            "missing-id",
            READ,
            json!({}),
            "Invalid version reference arguments.",
        ),
        (
            "unknown-id",
            READ,
            json!({"version_id":"missing"}),
            "requested session version does not exist",
        ),
        (
            "split-code-point",
            READ,
            json!({"version_id":"original","offset":split}),
            "Version reference offset splits a Unicode code point.",
        ),
        (
            "out-of-range",
            READ,
            json!({"version_id":"original","offset":9007199254740991u64}),
            "Invalid version reference offset.",
        ),
        (
            "unknown-read-field",
            READ,
            json!({"version_id":"original","sessionId":"another-agent"}),
            "Invalid version reference arguments.",
        ),
    ];
    let mut errors = Vec::new();
    for (call_id, name, args, expected) in &invalid {
        mcp::tool_call(&model, call_id, name, args.clone()).await;
        model = next(&mut calls).await;
        let actual = result(&model, call_id);
        assert_eq!(actual, *expected);
        errors.push(actual);
    }
    model
        .answer("Stored version read without changing the active context.")
        .await;
    let saved = idle(&origin, id).await;
    assert_eq!(saved["value"]["versionId"], version);
    let saved_rows = history_events(&saved);
    for (call_id, _, _, _) in &invalid {
        assert!(is_error(&saved_rows, call_id));
    }
    for index in 0..pages.len() {
        assert!(!is_error(&saved_rows, &format!("read-page-{index}")));
    }
    assert_eq!(
        raw(profile.path(), id)
            .iter()
            .filter(|event| event["type"] == "session/version-selected")
            .count(),
        prior_selections
    );
    let created = call(&origin,"session.create",json!({"sessionId":"version-reader-off-list","cwd":web.path(),"agentPreset":"version-tools-off-list"})).await;
    assert_eq!(created["ok"], true, "{created}");
    send(
        &origin,
        "version-reader-off-list",
        "Try the unselected version reader.",
    )
    .await;
    let off_list = next(&mut calls).await;
    assert!(!offered(&off_list, LIST) && !offered(&off_list, READ));
    mcp::tool_call(
        &off_list,
        "off-list-read",
        READ,
        json!({"version_id":"original"}),
    )
    .await;
    let denied = next(&mut calls).await;
    let off_list_result = result(&denied, "off-list-read");
    assert_eq!(off_list_result, "Unknown tool");
    denied
        .answer("Unselected version tools were refused.")
        .await;
    assert!(is_error(
        &history_events(&idle(&origin, "version-reader-off-list").await),
        "off-list-read"
    ));
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history_events(&history(&origin, id).await), saved_rows);
    send(&origin, id, "List the saved version catalog after restart.").await;
    let restarted = next(&mut calls).await;
    assert_eq!(result(&restarted, "read-page-0"), pages[0]);
    mcp::tool_call(&restarted, "restarted-catalog", LIST, json!({})).await;
    let continued = next(&mut calls).await;
    assert_eq!(
        serde_json::from_str::<Value>(&result(&continued, "restarted-catalog")).unwrap(),
        first_catalog
    );
    continued
        .answer("The saved catalog and reference results survived restart.")
        .await;
    assert_eq!(idle(&origin, id).await["value"]["versionId"], version);
    let disabled = call(
        &origin,
        "pluginInventory/setEnabled",
        json!({"args":{"request":{"entryId":MODULE,"enabled":false}}}),
    )
    .await;
    assert_eq!(disabled["ok"], true, "{disabled}");
    assert_eq!(disabled["value"]["restartRequired"], true);
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let disabled_id = "version-tools-disabled";
    let created = call(
        &origin,
        "session.create",
        json!({"sessionId":disabled_id,"cwd":web.path(),"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    send(&origin, disabled_id, "Check the disabled version tools.").await;
    let disabled_model = next(&mut calls).await;
    assert!(!offered(&disabled_model, LIST) && !offered(&disabled_model, READ));
    mcp::tool_call(&disabled_model, "disabled-list", LIST, json!({})).await;
    let refused = next(&mut calls).await;
    let disabled_result = result(&refused, "disabled-list");
    assert_eq!(disabled_result, "Unknown tool");
    refused.answer("Disabled version tools were refused.").await;
    let disabled_history = idle(&origin, disabled_id).await;
    assert_eq!(history(&origin, id).await["value"]["versionId"], version);
    assert!(is_error(
        &history_events(&disabled_history),
        "disabled-list"
    ));
    stop(child).await;
    assert!(calls.try_recv().is_err());
    snapshot(json!({
        "defaultExposesBothTools":default_exposes_both,
        "agentBoundsOverrideHost":first_catalog["next_offset"]==1 && pages.iter().all(|page|page.len()<=256),
        "catalog":{"pageSize":1,"firstIds":first_catalog["versions"],"firstNextOffset":first_catalog["next_offset"],"secondIsCurrent":second_catalog["versions"][0]==version,"secondNextOffset":second_catalog["next_offset"]},
        "reference":{"header":"Referenced session version original","multiplePages":pages.len()>1,"allPagesWithin256Bytes":pages.iter().all(|page|page.len()<=256),"originalPromptRestored":user["content"][0]["text"]==original_prompt,"assistantText":"Original preserved answer.","originalCitationsPreserved":user["seq"]==message_seq,"revisedPromptExcluded":!reference.contains("REVISED_ACTIVE_PROMPT"),"activeVersionChanged":false},
        "invalidResults":errors,"offListResult":off_list_result,"disabledAfterRestartResult":disabled_result,"replay":{"catalogPreserved":true,"referenceResultPreserved":true,"selectedVersionPreserved":true}
    }));
}
