//! Exercise provider request identity through real nested delegation and Session recovery.

use super::*;

const SESSION_TYPE: &str = "x-deepseek-harness-session-type";
const PARENT_SESSION: &str = "x-deepseek-harness-subagent-parent-session-id";
const SESSION_ID: &str = "x-deepseek-harness-session-id";
const REMOTE_PATH: &str = "/anthropic/v1/messages";

fn identity(call: &ModelCall, session: &str, parent: Option<&str>) -> Value {
    assert_eq!(call.headers[SESSION_ID], session);
    let session_type = call
        .headers
        .get(SESSION_TYPE)
        .map(|value| value.to_str().unwrap());
    let parent_header = call
        .headers
        .get(PARENT_SESSION)
        .map(|value| value.to_str().unwrap());
    assert_eq!(session_type, parent.map(|_| "subagent"));
    assert_eq!(parent_header, parent);
    assert!(call
        .payload
        .as_object()
        .unwrap()
        .keys()
        .all(|key| !key.starts_with("dsh_")));
    assert!(call.payload.get("dsh_plugin_packages").is_none());
    assert!(call.payload.get("dsh_session_log").is_none());
    assert!(call.payload["messages"].as_array().is_some());
    assert!(call.payload["system"].is_string() || call.payload["system"].is_array());
    json!({
        "sessionType":session_type,
        "hasDirectParent":parent_header.is_some(),
        "hasPackageInventory":call.payload.get("dsh_plugin_packages").is_some(),
        "hasSessionLog":call.payload.get("dsh_session_log").is_some()
    })
}

fn contains_text(call: &ModelCall, expected: &str) {
    assert!(
        message_blocks(&call.payload)
            .iter()
            .any(|block| { block["type"] == "text" && block["text"] == expected }),
        "missing exact message {expected}: {}",
        call.payload
    );
}

async fn delegate(call: ModelCall, id: &str, text: &str) {
    assert!(call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "subagent"));
    begin(&call).await;
    block(
        &call,
        0,
        json!({"type":"tool_use","id":id,"name":"subagent","input":{}}),
    )
    .await;
    let args = json!({"description":"Verify immediate request parent","prompt":text,"run_in_background":false});
    delta(
        &call,
        0,
        json!({"type":"input_json_delta","partial_json":args.to_string()}),
    )
    .await;
    close(&call, 0).await;
    stop_message(&call, "tool_use").await;
}

fn child_id(call: &ModelCall, parent: &str) -> String {
    let id = call.headers[SESSION_ID].to_str().unwrap().to_owned();
    assert_ne!(id, parent);
    id
}

fn tool_result(call: &ModelCall, id: &str, expected: &str) {
    let blocks = message_blocks(&call.payload);
    let result = blocks
        .iter()
        .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == id)
        .unwrap();
    assert!(result["content"].to_string().contains(expected), "{result}");
    assert_ne!(result["is_error"], true);
}

#[tokio::test]
async fn deepseek_api_extensions_use_immediate_subagent_headers_and_preserve_messages_after_restart(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = server().await;
    configure(profile.path(), &format!("{endpoint}/anthropic"), json!({}));
    let settings = profile.path().join("settings.yaml");
    let mut value: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    value["tool-subagent"] = json!({"maxDepth":3});
    value["subagent"] = json!({"maxActivePerTree":8,"maxChildrenPerTree":16});
    private_document(&settings, &value.to_string());
    let (process, origin) = start(profile.path(), work.path()).await;
    let registry = request(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
    let root = "deepseek-extension-root";
    request(&origin, "session.create", json!({"sessionId":root,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"})).await;
    let root_prompt = "Request identity belongs outside this exact conversation message.";
    submit(&origin, root, root_prompt, false).await;
    let initial = next(&mut calls, REMOTE_PATH).await.stream();
    let mut observed = vec![json!({"request":"root","identity":identity(&initial,root,None)})];
    contains_text(&initial, root_prompt);
    delegate(
        initial,
        "spawn-child",
        "Child prompt with exact preserved text.",
    )
    .await;

    let child_request = next(&mut calls, REMOTE_PATH).await.stream();
    let child = child_id(&child_request, root);
    observed.push(json!({"request":"child","identity":identity(&child_request,&child,Some(root))}));
    contains_text(&child_request, "Child prompt with exact preserved text.");
    delegate(
        child_request,
        "spawn-grandchild",
        "Grandchild prompt with exact preserved text.",
    )
    .await;

    let grandchild_request = next(&mut calls, REMOTE_PATH).await.stream();
    let grandchild = child_id(&grandchild_request, &child);
    assert_ne!(grandchild, root);
    observed.push(json!({"request":"grandchild","identity":identity(&grandchild_request,&grandchild,Some(&child))}));
    contains_text(
        &grandchild_request,
        "Grandchild prompt with exact preserved text.",
    );
    finish_message(grandchild_request, "Grandchild result is preserved.").await;

    let child_return = next(&mut calls, REMOTE_PATH).await.stream();
    observed.push(
        json!({"request":"child-return","identity":identity(&child_return,&child,Some(root))}),
    );
    tool_result(
        &child_return,
        "spawn-grandchild",
        "Grandchild result is preserved.",
    );
    finish_message(child_return, "Child result is preserved.").await;
    let root_return = next(&mut calls, REMOTE_PATH).await.stream();
    observed.push(json!({"request":"root-return","identity":identity(&root_return,root,None)}));
    tool_result(&root_return, "spawn-child", "Child result is preserved.");
    finish_message(root_return, "Root delegation complete.").await;
    let root_events = ended(&origin, root, 1, "completed").await;
    assert!(root_events
        .iter()
        .all(|event| event["type"] != "session-log-deepseek/delivery-accepted"));

    let side = request(&origin, "session.fork", json!({"sessionId":root})).await;
    let side_id = side["sessionId"].as_str().unwrap();
    submit(
        &origin,
        side_id,
        "Side conversation stays distinct from subagent origin.",
        false,
    )
    .await;
    let side_request = next(&mut calls, REMOTE_PATH).await.stream();
    observed.push(json!({"request":"side","identity":identity(&side_request,side_id,None)}));
    contains_text(
        &side_request,
        "Side conversation stays distinct from subagent origin.",
    );
    finish_message(side_request, "Side result.").await;
    ended(&origin, side_id, 2, "completed").await;
    assert_eq!(
        request(
            &origin,
            "pluginInventory/list",
            json!({"args":{"request":{}}})
        )
        .await,
        registry
    );
    stop(process).await;

    let (process, origin) = start(profile.path(), work.path()).await;
    submit(
        &origin,
        root,
        "Cold root request keeps its exact text.",
        false,
    )
    .await;
    let cold = next(&mut calls, REMOTE_PATH).await.stream();
    observed.push(json!({"request":"cold-root","identity":identity(&cold,root,None)}));
    contains_text(&cold, "Cold root request keeps its exact text.");
    contains_text(&cold, "Root delegation complete.");
    finish_message(cold, "Cold root result.").await;
    ended(&origin, root, 2, "completed").await;
    assert!(calls.try_recv().is_err());
    snapshot(
        "native-deepseek-api-extensions.json",
        json!({"requests":observed,"messageTextPreserved":true,"foregroundResultsPreserved":true,"registryUnchanged":true,"modelRequests":7}),
    );
    stop(process).await;
}
