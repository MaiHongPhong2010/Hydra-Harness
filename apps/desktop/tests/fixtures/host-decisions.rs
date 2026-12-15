//! Run advisory choices through native Agent and child loops against exact local model routes.

use super::*;

const PRIMARY: &str = "decision-main";
const ADVISOR: &str = "decision-advisor";
const MODEL: &str = "same-model-id";
const SESSION: &str = "decision-session";
const PRIVATE: &str = "PRIVATE_CONVERSATION_MUST_STAY_OUT_OF_ADVISOR_INPUT";

async fn launch(
    profile: &Path,
    work: &Path,
    primary: &str,
    advisor: &str,
    child_route: bool,
) -> (Child, String) {
    fs::write(work.join("index.html"), "<title>Native decisions</title>").unwrap();
    if !profile.join("settings.yaml").exists() {
        let provider = |endpoint: &str, key: &str| {
            json!({"api":"openai-completions",
            "baseURL":endpoint.strip_suffix("/chat/completions").unwrap(),"apiKeyEnv":key,
            "models":[{"id":MODEL,"contextWindow":8192,"maxTokens":256}]})
        };
        let mut settings = json!({
            "browser-decisions":{"enabled":true,"timeoutMs":5000},
            "agent-default-model":{"provider":PRIMARY,"model":MODEL},
            "llm-pi-ai":{"providers":{
                PRIMARY:provider(primary,"DECISION_MAIN_KEY"),
                ADVISOR:provider(advisor,"DECISION_ADVISOR_KEY")}},
            "compaction-basic":{"auto":false}});
        if child_route {
            settings["tool-subagent"] = json!({"agentOptions":{"provider":ADVISOR,"model":MODEL}});
        }
        private_document(&profile.join("settings.yaml"), &settings.to_string());
    }
    let mut command = host_command(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("DECISION_MAIN_KEY", "local-main-key")
        .env("DECISION_ADVISOR_KEY", "local-advisor-key");
    start_command(command).await
}

async fn apply(origin: &str, method: &str, payload: Value) -> Value {
    let response = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(response["ok"], true, "{method}: {response}");
    response["value"].clone()
}

async fn create(origin: &str, work: &Path) {
    let workspace = apply(origin, "workspace.create", json!({"path":work})).await;
    apply(
        origin,
        "session.create",
        json!({"sessionId":SESSION,"workspaceId":workspace["workspace"]["workspaceId"]}),
    )
    .await;
}

async fn configure(origin: &str, fields: &[(&str, Value)]) {
    let described = apply(origin, "settings.describe", json!({})).await;
    let namespace = described["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "browser-decisions")
        .unwrap();
    let ops: Vec<_> = fields
        .iter()
        .map(|(key, value)| json!({"op":"set","path":[key],"value":value}))
        .collect();
    apply(
        origin,
        "settings.mutate",
        json!({"ns":"browser-decisions","expectedRevision":namespace["revision"],"ops":ops}),
    )
    .await;
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn decision_names(call: &ModelCall) -> Vec<String> {
    call.payload["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .filter(|name| matches!(*name, "process_decide" | "browser_decide"))
        .map(str::to_owned)
        .collect()
}

fn result(call: &ModelCall, id: &str) -> String {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn invoke(call: &ModelCall, id: &str, tool: &str) {
    assert!(decision_names(call).iter().any(|name| name == tool));
    mcp::tool_call(
        call,
        id,
        tool,
        json!({"state":"Two permitted actions are available.",
        "question":"Which action advances the task?","choices":["continue","stop"]}),
    )
    .await;
}

fn isolated(call: &ModelCall, key: &str) {
    assert_eq!(call.authorization.as_deref(), Some(key));
    assert_eq!(call.payload["model"], MODEL);
    assert!(call
        .payload
        .get("tools")
        .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)));
    assert_eq!(call.payload["messages"].as_array().unwrap().len(), 2);
    assert!(!call.payload.to_string().contains(PRIVATE));
    assert!(!call.payload.to_string().contains("tool_call_id"));
    let data = call.payload["messages"][1]["content"].as_str().unwrap();
    assert!(data.contains("Two permitted actions are available."));
    assert!(data.contains("continue") && data.contains("stop"));
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let page = rpc(
        origin,
        "session.history",
        "decision-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(page["ok"], true, "{page}");
    history_events(&page)
}

async fn completed(origin: &str, session: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, session).await;
            if events.iter().any(|event| event["type"] == "turn/end") {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn requests(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| event["type"] == "decision/request")
        .map(|event| event["data"].clone())
        .collect()
}

#[tokio::test]
async fn native_decisions_follow_session_pin_exact_provider_and_finish_pending_calls_after_off() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (main_endpoint, mut main) = start_model_with_ids(&[MODEL]).await;
    let (advisor_endpoint, mut advisor) = start_model_with_ids(&[MODEL]).await;
    let (child, origin) = launch(
        profile.path(),
        work.path(),
        &main_endpoint,
        &advisor_endpoint,
        false,
    )
    .await;
    create(&origin, work.path()).await;
    apply(&origin, "session.prompt", prompt(SESSION, PRIVATE)).await;
    let first = next(&mut main).await;
    invoke(&first, "session-choice", "process_decide").await;
    let session_advice = next(&mut main).await;
    isolated(&session_advice, "Bearer local-main-key");
    let logged = requests(&history(&origin, SESSION).await);
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0]["callId"], "session-choice");
    assert_eq!(logged[0]["config"]["provider"], PRIMARY);
    assert_eq!(logged[0]["config"]["model"], MODEL);
    assert_eq!(logged[0]["tools"], json!([]));
    assert_eq!(
        logged[0]["system"],
        session_advice.payload["messages"][0]["content"]
    );
    assert!(!logged[0].to_string().contains(PRIVATE));
    session_advice
        .answer(r#"{"choice":"continue","confidence":0.9}"#)
        .await;
    let continuation = next(&mut main).await;
    let session_result = result(&continuation, "session-choice");
    assert_eq!(
        session_result,
        "Decision model chose continue (90% confidence)."
    );
    configure(
        &origin,
        &[("provider", json!(ADVISOR)), ("model", json!(MODEL))],
    )
    .await;
    invoke(&continuation, "pinned-choice", "browser_decide").await;
    let pinned = next(&mut advisor).await;
    isolated(&pinned, "Bearer local-advisor-key");
    assert!(main.try_recv().is_err());
    configure(&origin, &[("enabled", json!(false))]).await;
    pinned
        .answer(r#"{"choice":"stop","confidence":0.75}"#)
        .await;
    let final_call = next(&mut main).await;
    let pinned_result = result(&final_call, "pinned-choice");
    assert_eq!(pinned_result, "Decision model chose stop (75% confidence).");
    let offered_after_off = decision_names(&final_call);
    assert!(offered_after_off.is_empty());
    final_call
        .answer("The supplied advice completed both choices.")
        .await;
    let events = completed(&origin, SESSION).await;
    let requests = requests(&events);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["config"]["provider"], ADVISOR);
    assert_eq!(requests[1]["config"]["model"], MODEL);
    let purposes: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "llm/call-start")
        .map(|event| event["data"]["purpose"].clone())
        .collect();
    assert_eq!(
        purposes,
        json!([
            "conversation",
            "auxiliary",
            "conversation",
            "auxiliary",
            "conversation"
        ])
        .as_array()
        .unwrap()
        .clone()
    );
    let actual = json!({"session":{"provider":requests[0]["config"]["provider"],"model":requests[0]["config"]["model"],"result":session_result},
        "pinned":{"provider":requests[1]["config"]["provider"],"model":requests[1]["config"]["model"],"result":pinned_result},
        "purposes":purposes,"offeredAfterOff":offered_after_off,
        "requestCount":requests.len()});
    stop(child).await;
    let (restarted, origin) = launch(
        profile.path(),
        work.path(),
        &main_endpoint,
        &advisor_endpoint,
        false,
    )
    .await;
    assert_eq!(history(&origin, SESSION).await, events);
    assert!(main.try_recv().is_err() && advisor.try_recv().is_err());
    stop(restarted).await;
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-decisions.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "ACTUAL native-decisions.json\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn native_decisions_reject_an_unsupplied_candidate_without_breaking_the_agent_turn() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[MODEL]).await;
    let (child, origin) = launch(profile.path(), work.path(), &endpoint, &endpoint, false).await;
    create(&origin, work.path()).await;
    apply(&origin, "session.prompt", prompt(SESSION, PRIVATE)).await;
    let first = next(&mut calls).await;
    invoke(&first, "invalid-choice", "process_decide").await;
    let advice = next(&mut calls).await;
    isolated(&advice, "Bearer local-main-key");
    advice
        .answer(r#"{"choice":"UNSUPPLIED_ACTION_MUST_NOT_ESCAPE","confidence":0.9}"#)
        .await;
    let continuation = next(&mut calls).await;
    let text = result(&continuation, "invalid-choice");
    assert!(text.starts_with("Decision model unavailable:"), "{text}");
    assert!(!text.contains("UNSUPPLIED_ACTION_MUST_NOT_ESCAPE"));
    continuation
        .answer("The agent can continue after unavailable advice.")
        .await;
    let events = completed(&origin, SESSION).await;
    assert_eq!(requests(&events).len(), 1);
    assert_eq!(
        events
            .iter()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    stop(child).await;
}

#[tokio::test]
async fn native_decisions_follow_the_child_model_and_record_advice_only_in_its_session() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (main_endpoint, mut main) = start_model_with_ids(&[MODEL]).await;
    let (advisor_endpoint, mut advisor) = start_model_with_ids(&[MODEL]).await;
    let (child, origin) = launch(
        profile.path(),
        work.path(),
        &main_endpoint,
        &advisor_endpoint,
        true,
    )
    .await;
    create(&origin, work.path()).await;
    apply(&origin, "session.prompt", prompt(SESSION, PRIVATE)).await;
    let first = next(&mut main).await;
    mcp::tool_call(
        &first,
        "start-child",
        "subagent",
        json!({"description":"Choose a child action",
        "prompt":"Ask for advice between permitted child actions.","run_in_background":false}),
    )
    .await;
    let child_call = next(&mut advisor).await;
    assert_eq!(
        child_call.authorization.as_deref(),
        Some("Bearer local-advisor-key")
    );
    invoke(&child_call, "child-choice", "process_decide").await;
    let advice = next(&mut advisor).await;
    isolated(&advice, "Bearer local-advisor-key");
    assert!(main.try_recv().is_err());
    advice
        .answer(r#"{"choice":"continue","confidence":0.9}"#)
        .await;
    let continuation = next(&mut advisor).await;
    assert_eq!(
        result(&continuation, "child-choice"),
        "Decision model chose continue (90% confidence)."
    );
    continuation
        .answer("The child completed its advised action.")
        .await;
    let parent = next(&mut main).await;
    assert!(result(&parent, "start-child").contains("The child completed its advised action."));
    parent.answer("The delegated action completed.").await;
    let parent_events = completed(&origin, SESSION).await;
    assert!(requests(&parent_events).is_empty());
    let catalog = apply(&origin, "subagent.list", json!({"parentSessionId":SESSION})).await;
    let descriptor = catalog["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "child")
        .unwrap();
    let page = rpc(
        &origin,
        "subagent.history",
        "decision-child-history",
        json!({"parentSessionId":SESSION,
        "childSessionId":descriptor["id"],"mode":descriptor["mode"],"maxMessages":1000}),
    )
    .await;
    assert_eq!(page["ok"], true, "{page}");
    let events = history_events(&page);
    let requests = requests(&events);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["callId"], "child-choice");
    assert_eq!(requests[0]["config"]["provider"], ADVISOR);
    assert_eq!(requests[0]["config"]["model"], MODEL);
    stop(child).await;
}
