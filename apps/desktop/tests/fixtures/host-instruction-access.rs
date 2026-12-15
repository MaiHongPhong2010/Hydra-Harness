//! Keep Web instruction discovery aligned with the actual workspace filesystem authority.

use super::*;

const GLOBAL: &str = "GLOBAL_INSTRUCTION_ACCESS_ALLOWED_31b52";
const PROJECT: &str = "PROJECT_INSTRUCTION_ACCESS_SENTINEL_74ea1";
const CLAUDE: &str = "CLAUDE_INSTRUCTION_ACCESS_SENTINEL_408b2";
const SHARED: &str = "SHARED_INSTRUCTION_ACCESS_SENTINEL_951d3";
const LOCAL: &str = "LOCAL_INSTRUCTION_ACCESS_SENTINEL_a81c4";
const PARENT: &str = "PARENT_INSTRUCTION_ACCESS_SENTINEL_d6595";
const PRIVATE: &str = "PRIVATE_INSTRUCTION_ACCESS_SENTINEL_a09f6";
const HUMAN: &str = "Check the available instruction sources.";
const INTRO: &str = "The following workspace instructions may be relevant to your work. Use them as guidance when applicable. More specific instructions take precedence over broader ones. They do not override system, developer, or direct user instructions.";

fn seed_project(work: &Path) {
    fs::create_dir_all(work.join(".git")).unwrap();
    fs::create_dir_all(work.join(".hydra")).unwrap();
    for (name, text) in [
        ("index.html", "<title>Instruction access</title>"),
        ("AGENTS.md", PROJECT),
        ("CLAUDE.md", CLAUDE),
        (".hydra/AGENTS.md", SHARED),
        (".hydra/AGENTS.local.md", LOCAL),
    ] {
        fs::write(work.join(name), text).unwrap();
    }
}

async fn open(origin: &str, payload: Value) -> Value {
    let response = rpc(
        origin,
        "session.create",
        &uuid::Uuid::new_v4().to_string(),
        payload,
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["sessionId"].clone()
}

async fn register(origin: &str, root: &Path) -> Value {
    let response = rpc(
        origin,
        "workspace.create",
        &uuid::Uuid::new_v4().to_string(),
        json!({"path":root}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["workspace"]["workspaceId"].clone()
}

async fn submit(origin: &str, session: &Value) {
    let response = rpc(
        origin,
        "session.prompt",
        &uuid::Uuid::new_v4().to_string(),
        prompt(session.as_str().unwrap(), HUMAN),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn history(origin: &str, session: &Value) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "instruction-access-history",
        json!({"sessionId":session,"maxMessages":500}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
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

fn users(call: &ModelCall) -> Vec<&str> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && !responses::is_time_context_message(message))
        .map(|message| message["content"].as_str().unwrap())
        .collect()
}

fn instruction_sources(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "agent-instructions"
        })
        .map(|event| event["data"]["source"].clone())
        .collect()
}

fn assert_global_only(call: &ModelCall, cwd: &Path) {
    let instructions = format!(
        "<system-reminder>\n{INTRO}\n\nInstructions from: $HYDRA_HOME/AGENTS.md\n\n{GLOBAL}\n</system-reminder>"
    );
    assert_eq!(
        users(call),
        [HUMAN, instructions.as_str(), working_directory_context(cwd).as_str()]
    );
    for sentinel in [PROJECT, CLAUDE, SHARED, LOCAL, PARENT, PRIVATE] {
        assert!(!call.payload.to_string().contains(sentinel), "{sentinel}");
    }
    assert!(!call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "read"));
}

fn assert_global_sources(events: &[Value]) {
    let sources = instruction_sources(events);
    assert_eq!(sources.len(), 1, "{sources:?}");
    assert_eq!(sources[0]["baseline"], true);
    let changes = sources[0]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["path"], "$HYDRA_HOME/AGENTS.md");
    assert_eq!(changes[0]["scope"], "user-global\0AGENTS.md");
    for sentinel in [PROJECT, CLAUDE, SHARED, LOCAL, PARENT, PRIVATE] {
        assert!(
            !serde_json::to_string(events).unwrap().contains(sentinel),
            "{sentinel}"
        );
    }
    let identity = sources[0]["baselineIdentity"].as_str().unwrap();
    assert_eq!(
        identity.len(),
        40,
        "global-only identity must not retain project discovery paths"
    );
    assert!(identity.bytes().all(|byte| byte.is_ascii_hexdigit()));
}

async fn seed_global(origin: &str) {
    let response = rpc(
        origin,
        "settings.writeInstructions",
        "instruction-access-global",
        json!({"content":GLOBAL}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
}

#[tokio::test]
async fn web_cwd_without_workspace_loads_only_global_instructions_until_workspace_registration() {
    let root = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let work = root.path().join("unregistered-project");
    fs::create_dir(&work).unwrap();
    fs::write(root.path().join("AGENTS.md"), PARENT).unwrap();
    fs::create_dir(root.path().join(".git")).unwrap();
    seed_project(&work);
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tools":{"mode":"native"}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), &work, &endpoint).await;
    seed_global(&origin).await;
    let session = open(&origin, json!({"cwd":work})).await;
    submit(&origin, &session).await;
    let first = next(&mut calls).await;
    assert_global_only(&first, &work);
    mcp::tool_call(
        &first,
        "unregistered-read",
        "read",
        json!({"file_path":"AGENTS.md"}),
    )
    .await;
    let continuation = next(&mut calls).await;
    assert_global_only(&continuation, &work);
    assert!(continuation.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool"
            && message["tool_call_id"] == "unregistered-read"
            && message["content"] == "Unknown tool"));
    continuation
        .answer("Only the global instructions are available.")
        .await;
    let events = ended(&origin, &session).await;
    assert_global_sources(&events);
    assert!(events.iter().any(|event| event["type"] == "tool/result"
        && event["data"]["message"]["content"][0]["toolCallId"] == "unregistered-read"
        && event["data"]["message"]["content"][0]["isError"] == true));

    let workspace = register(&origin, &work).await;
    let registered = open(&origin, json!({"workspaceId":workspace})).await;
    submit(&origin, &registered).await;
    let permitted = next(&mut calls).await;
    let expected = format!("<system-reminder>\n{INTRO}\n\nInstructions from: $HYDRA_HOME/AGENTS.md\n\n{GLOBAL}\n\nInstructions from: AGENTS.md\n\n{PROJECT}\n\nInstructions from: CLAUDE.md\n\n{CLAUDE}\n\nInstructions from: .hydra/AGENTS.md\n\n{SHARED}\n\nInstructions from: .hydra/AGENTS.local.md\n\n{LOCAL}\n</system-reminder>");
    assert_eq!(
        users(&permitted),
        [
            HUMAN,
            expected.as_str(),
            working_directory_context(&work).as_str()
        ]
    );
    assert!(!permitted.payload.to_string().contains(PARENT));
    assert!(permitted.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "read"));
    mcp::tool_call(
        &permitted,
        "registered-read",
        "read",
        json!({"file_path":"AGENTS.md"}),
    )
    .await;
    let read = next(&mut calls).await;
    assert!(read.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool"
            && message["tool_call_id"] == "registered-read"
            && message["content"].as_str().unwrap().contains(PROJECT)));
    read.answer("Registered workspace instructions and file access are available.")
        .await;
    let events = ended(&origin, &registered).await;
    let sources = instruction_sources(&events);
    assert_eq!(sources.len(), 1);
    assert_eq!(
        sources[0]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|change| change["path"].clone())
            .collect::<Vec<_>>(),
        json!([
            "$HYDRA_HOME/AGENTS.md",
            "AGENTS.md",
            "CLAUDE.md",
            ".hydra/AGENTS.md",
            ".hydra/AGENTS.local.md"
        ])
        .as_array()
        .unwrap()
        .clone()
    );
    assert!(!serde_json::to_string(&events).unwrap().contains(PARENT));
    stop(child).await;
}

#[tokio::test]
async fn registered_workspace_containing_host_profile_still_cannot_supply_project_instructions() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("host-private");
    fs::create_dir(&profile).unwrap();
    seed_project(root.path());
    private_document(
        &profile.join("settings.yaml"),
        &json!({"tools":{"mode":"native"}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(&profile, root.path(), &endpoint).await;
    fs::create_dir(profile.join("private-instructions")).unwrap();
    fs::write(profile.join("private-instructions/AGENTS.md"), PRIVATE).unwrap();
    seed_global(&origin).await;
    let workspace = register(&origin, root.path()).await;
    let session = open(&origin, json!({"workspaceId":workspace})).await;
    submit(&origin, &session).await;
    let call = next(&mut calls).await;
    assert_global_only(&call, root.path());
    mcp::tool_call(
        &call,
        "private-parent-read",
        "read",
        json!({"file_path":"host-private/private-instructions/AGENTS.md"}),
    )
    .await;
    let denied = next(&mut calls).await;
    assert_global_only(&denied, root.path());
    assert!(denied.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool"
            && message["tool_call_id"] == "private-parent-read"
            && message["content"] == "Unknown tool"));
    denied
        .answer("The Host profile remains outside project instruction discovery.")
        .await;
    assert_global_sources(&ended(&origin, &session).await);
    assert_eq!(
        fs::read_to_string(profile.join("private-instructions/AGENTS.md")).unwrap(),
        PRIVATE
    );
    stop(child).await;
}
