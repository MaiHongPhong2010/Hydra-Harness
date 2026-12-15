//! Exercise named tree discovery, sibling delivery and private Workflow isolation through model tools.

use super::*;

#[tokio::test]
async fn named_tree_lists_unsupported_branches_and_readable_descendants_without_delivery_authority()
{
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = "diagnostic-routing-lead";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, root).await;
    let first = next(&mut calls).await;
    invoke(&first, "diagnostic-reviewer", "subagent_run", json!({"name":"reviewer","description":"Review coordinator","prompt":"Create the diagnostic fixture descendant."})).await;
    let (root_request, reviewer_request) = pair(&mut calls, "diagnostic-reviewer").await;
    let reviewer = child_id(&origin, root, "reviewer").await;
    invoke(&reviewer_request, "diagnostic-checker", "subagent_run", json!({"name":"checker","description":"Deep checker","prompt":"Complete the diagnostic fixture check."})).await;
    let (reviewer_return, checker_request) = pair(&mut calls, "diagnostic-checker").await;
    let checker = child_id(&origin, &reviewer, "checker").await;
    invoke(&root_request, "diagnostic-sibling", "subagent_run", json!({"name":"executor","description":"Sibling executor","prompt":"Complete the sibling fixture."})).await;
    let (root_return, sibling_request) = pair(&mut calls, "diagnostic-sibling").await;
    let sibling = child_id(&origin, root, "executor").await;
    checker_request
        .answer("The checker fixture finished.")
        .await;
    reviewer_return
        .answer("The reviewer fixture finished.")
        .await;
    sibling_request
        .answer("The sibling fixture finished.")
        .await;
    root_return.answer("The tree fixture finished.").await;
    drain(&origin, root, &[&reviewer, &checker, &sibling], &mut calls).await;
    stop(process).await;

    let mut changed = Vec::new();
    for (id, unknown) in [(&reviewer, true), (&sibling, false)] {
        let mut events = raw(profile.path(), id);
        let own = 1 + events[0]["seedLength"].as_u64().unwrap() as usize;
        let descriptor = events[own..]
            .iter_mut()
            .find(|event| event["type"] == "subagent/descriptor")
            .unwrap();
        if unknown {
            descriptor["data"]["version"] = json!(99);
        } else {
            descriptor["data"]["unexpected"] = json!(true);
        }
        let bytes = events
            .into_iter()
            .flat_map(checksummed_frame)
            .collect::<Vec<_>>();
        let path = transcript_path(profile.path(), id);
        fs::write(&path, &bytes).unwrap();
        changed.push((path, bytes));
    }
    let (process, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let direct = catalog(&origin, root).await;
    assert!(direct["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry == &json!({"kind":"diagnostic","id":reviewer,"reason":"unsupported"})));
    assert!(direct["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry == &json!({"kind":"diagnostic","id":sibling,"reason":"corrupt"})));
    call(
        &origin,
        "session.prompt",
        prompt(
            root,
            "Inspect the readable descendants behind the unsupported branch.",
        ),
    )
    .await;
    let root_request = next(&mut calls).await;
    invoke(&root_request, "diagnostic-list", "list_agents", json!({})).await;
    let listed = next(&mut calls).await;
    let listing = result(&listed, "diagnostic-list");
    assert!(listing.contains("lead [running] — root agent"), "{listing}");
    assert!(
        listing.contains(&format!("{reviewer} [unsupported]")),
        "{listing}"
    );
    assert!(
        listing.contains(&format!("{checker} [inactive] — Deep checker")),
        "{listing}"
    );
    assert!(
        listing.contains(&format!("{sibling} [corrupt]")),
        "{listing}"
    );
    assert!(!listing.contains("reviewer/checker"));
    assert!(listing.find(&reviewer).unwrap() < listing.find(&checker).unwrap());
    let mut members = listing
        .lines()
        .skip(1)
        .map(|line| {
            let (name, suffix) = line.split_once(" [").unwrap();
            let (status, description) = suffix.split_once(']').unwrap();
            let name = name
                .replace(&reviewer, "$REVIEWER")
                .replace(&checker, "$CHECKER")
                .replace(&sibling, "$SIBLING");
            let mut value = json!({"name":name,"status":status});
            if let Some(description) = description.strip_prefix(" — ") {
                value["description"] = json!(description);
            }
            value
        })
        .collect::<Vec<_>>();
    members.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));

    invoke(
        &listed,
        "diagnostic-no-delivery",
        "send_message",
        json!({"agent":reviewer,"message":"UNSUPPORTED_DESCRIPTOR_MUST_NOT_ACCEPT_INPUT"}),
    )
    .await;
    let refused = next(&mut calls).await;
    let failure = tool_error(&root_history(&origin, root).await, "diagnostic-no-delivery");
    assert_eq!(failure["code"], "PERSISTENCE_UNAVAILABLE");
    let history = rpc(
        &origin,
        "subagent.history",
        "unsupported-history",
        json!({"parentSessionId":root,"childSessionId":reviewer,"mode":"continuable"}),
    )
    .await;
    assert_eq!(history["error"]["code"], "subagent-catalog-diagnostic");
    assert_eq!(history["error"]["details"]["reason"], "unsupported");
    assert!(calls.try_recv().is_err());
    refused
        .answer("Unsupported history was diagnosed without admitting a message.")
        .await;
    drain(&origin, root, &[], &mut calls).await;
    stop(process).await;
    for (path, bytes) in changed {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    snapshot(
        "native-subagent-catalog-diagnostics.json",
        json!({
            "members":members,
            "messageCode":failure["code"],
            "historyCode":history["error"]["code"],
            "historyReason":history["error"]["details"]["reason"],
            "unsupportedDescendantsTraversed":true,
            "unsupportedDescriptorNotAdmitted":true,
            "sourceTranscriptsUnchanged":true
        }),
    );
}

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn start(profile: &Path, work: &Path, endpoint: &str, root: &str) -> (Child, String) {
    fs::write(
        work.join("index.html"),
        "<title>Named subagent routing</title>",
    )
    .unwrap();
    private_document(&profile.join("settings.yaml"), &json!({"tool-subagent":{"toolName":"subagent_run","backgroundMode":"continuable","maxDepth":3},"subagent":{"maxActivePerTree":8,"maxChildrenPerTree":16}}).to_string());
    let (child, origin) = start_host(profile, work, endpoint).await;
    let workspace = call(&origin, "workspace.create", json!({"path":work})).await;
    call(&origin, "session.create", json!({"sessionId":root,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"})).await;
    call(
        &origin,
        "session.prompt",
        prompt(
            root,
            "NAMED_ROUTING_ROOT: Coordinate the named reviewers without exposing private branches.",
        ),
    )
    .await;
    (child, origin)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn invoke(request: &ModelCall, id: &str, tool: &str, arguments: Value) {
    assert!(
        request.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["function"]["name"] == tool),
        "{tool} absent: {}",
        request.payload
    );
    mcp::tool_call(request, id, tool, arguments).await;
}

fn has_result(request: &ModelCall, id: &str) -> bool {
    request.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool" && message["tool_call_id"] == id)
}

fn result<'a>(request: &'a ModelCall, id: &str) -> &'a str {
    request.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing {id}: {}", request.payload))["content"]
        .as_str()
        .unwrap()
}

async fn pair(calls: &mut mpsc::Receiver<ModelCall>, id: &str) -> (ModelCall, ModelCall) {
    let first = next(calls).await;
    let second = next(calls).await;
    match (has_result(&first, id), has_result(&second, id)) {
        (true, false) => (first, second),
        (false, true) => (second, first),
        _ => panic!(
            "expected one continuation for {id}: {}, {}",
            first.payload, second.payload
        ),
    }
}

async fn catalog(origin: &str, parent: &str) -> Value {
    call(origin, "subagent.list", json!({"parentSessionId":parent})).await
}

async fn child_id(origin: &str, parent: &str, name: &str) -> String {
    let catalog = catalog(origin, parent).await;
    catalog["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "child" && entry["name"] == name)
        .unwrap_or_else(|| panic!("missing named child {name}: {catalog}"))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn root_history(origin: &str, root: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "named-root-history",
        json!({"sessionId":root,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["hasMore"], false);
    history_events(&result)
}

async fn child_history(origin: &str, parent: &str, child: &str, mode: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "subagent.history",
        "named-child-history",
        json!({"parentSessionId":parent,"childSessionId":child,"mode":mode,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["hasMore"], false);
    history_events(&result)
}

async fn inactive(origin: &str, id: &str) {
    timeout(WAIT, async {
        while catalog(origin, id).await["parentAvailable"] != false {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

fn tool_error(events: &[Value], id: &str) -> Value {
    let event = events
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .unwrap();
    assert_eq!(
        event["data"]["message"]["content"][0]["isError"], true,
        "{event}"
    );
    event["data"]["error"].clone()
}

fn roster(text: &str) -> Vec<Value> {
    let mut lines = text.lines();
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("Subagent capacity: running="),
        "{text}"
    );
    let mut entries: Vec<_> = lines
        .map(|line| {
            let (name, rest) = line.split_once(" [").unwrap();
            let (status, description) = rest.split_once(']').unwrap();
            let description = description.strip_prefix(" — ").unwrap();
            json!({"name":name,"status":status,"description":description})
        })
        .collect();
    entries.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    entries
}

fn message<'a>(events: &'a [Value], marker: &str, sender: &str, address: &str) -> &'a Value {
    let matching: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["content"].to_string().contains(marker)
        })
        .collect();
    assert_eq!(matching.len(), 1, "{events:?}");
    let event = matching[0];
    assert_eq!(
        event["data"]["source"],
        json!({"kind":"agent-message","form":"relay","senderSessionId":sender})
    );
    let text: String = event["data"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, format!("Agent {address} sent a message: {marker}"));
    event
}

fn raw(profile: &Path, session: &str) -> Vec<Value> {
    let bytes =
        zstd::decode_all(fs::File::open(transcript_path(profile, session)).unwrap()).unwrap();
    bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect()
}

async fn drain(origin: &str, root: &str, children: &[&str], calls: &mut mpsc::Receiver<ModelCall>) {
    timeout(WAIT, async {
        loop {
            tokio::select! {
                request = calls.recv() => request.unwrap().answer("Named routing cleanup completed.").await,
                _ = tokio::time::sleep(Duration::from_millis(10)) => {
                    let rows = call(origin, "session.list", json!({})).await;
                    let idle = rows["items"].as_array().unwrap().iter().find(|row| row["sessionId"] == root).is_some_and(|row| row["running"] == false);
                    let mut released = true;
                    for child in children { released &= catalog(origin, child).await["parentAvailable"] == false; }
                    if idle && released { return; }
                },
            }
        }
    }).await.unwrap();
}

fn snapshot(name: &str, actual: Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    assert_eq!(
        actual,
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        "{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn named_siblings_route_to_a_cold_deep_member_and_wait_for_attributed_next_step_input() {
    let profile = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let work = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let root = "named-routing-lead";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, root).await;
    let first = next(&mut calls).await;
    invoke(&first, "named-reviewer", "subagent_run", json!({"name":"reviewer","description":"Review coordinator","prompt":"Review the assignment and create a deep checker."})).await;
    let (root_after_reviewer, reviewer_request) = pair(&mut calls, "named-reviewer").await;
    let reviewer = child_id(&origin, root, "reviewer").await;
    assert_eq!(
        result(&root_after_reviewer, "named-reviewer"),
        "started subagent reviewer"
    );
    invoke(&reviewer_request, "named-checker", "subagent_run", json!({"name":"checker","description":"Deep checker","prompt":"Perform the initial deep check."})).await;
    let (reviewer_after_checker, checker_request) = pair(&mut calls, "named-checker").await;
    assert_eq!(
        result(&reviewer_after_checker, "named-checker"),
        "started subagent reviewer/checker"
    );
    let checker = child_id(&origin, &reviewer, "checker").await;
    invoke(&root_after_reviewer, "named-executor", "subagent_run", json!({"name":"executor","description":"Independent executor","prompt":"Coordinate with the named review tree."})).await;
    let (root_after_executor, executor_request) = pair(&mut calls, "named-executor").await;
    assert_eq!(
        result(&root_after_executor, "named-executor"),
        "started subagent executor"
    );
    let activations = [
        result(&root_after_reviewer, "named-reviewer").to_owned(),
        result(&reviewer_after_checker, "named-checker").to_owned(),
        result(&root_after_executor, "named-executor").to_owned(),
    ];
    let executor = child_id(&origin, root, "executor").await;
    invoke(&executor_request, "named-roster", "list_agents", json!({})).await;
    let executor_roster = next(&mut calls).await;
    let members = roster(result(&executor_roster, "named-roster"));
    assert_eq!(
        members
            .iter()
            .map(|member| member["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["executor", "lead", "reviewer", "reviewer/checker"]
    );
    assert!(members.iter().all(|member| member["status"] == "running"));
    invoke(
        &executor_roster,
        "named-unknown",
        "send_message",
        json!({"agent":"missing-agent","message":"NAMED_UNKNOWN_MUST_NOT_DELIVER"}),
    )
    .await;
    let executor_unknown = next(&mut calls).await;
    let unknown = tool_error(
        &child_history(&origin, root, &executor, "continuable").await,
        "named-unknown",
    );
    assert_eq!(unknown["code"], "AGENT_NOT_FOUND");
    assert!(calls.try_recv().is_err());

    checker_request.answer("CHECKER_INITIAL_DONE").await;
    invoke(
        &reviewer_after_checker,
        "reviewer-initial-wait",
        "wait_agent",
        json!({"timeout_ms":10000}),
    )
    .await;
    let reviewer_waited = next(&mut calls).await;
    assert_eq!(
        serde_json::from_str::<Value>(result(&reviewer_waited, "reviewer-initial-wait")).unwrap(),
        json!({"timedOut":false})
    );
    assert!(reviewer_waited.payload["messages"]
        .to_string()
        .contains("CHECKER_INITIAL_DONE"));
    reviewer_waited
        .answer("The review coordinator is inactive until needed.")
        .await;
    inactive(&origin, &reviewer).await;
    inactive(&origin, &checker).await;
    invoke(
        &executor_unknown,
        "named-cold-send",
        "send_message",
        json!({"agent":"reviewer/checker","message":"NAMED_COLD_CHECKER_MESSAGE"}),
    )
    .await;
    let (executor_sent, checker_resumed) = pair(&mut calls, "named-cold-send").await;
    assert_eq!(
        result(&executor_sent, "named-cold-send"),
        "message delivered to agent reviewer/checker"
    );
    assert_eq!(catalog(&origin, &reviewer).await["parentAvailable"], false);
    assert_eq!(child_id(&origin, &reviewer, "checker").await, checker);
    let checker_events = child_history(&origin, &reviewer, &checker, "continuable").await;
    let cold = message(
        &checker_events,
        "NAMED_COLD_CHECKER_MESSAGE",
        &executor,
        "executor",
    )
    .clone();
    let stored = raw(profile.path(), &checker);
    assert_eq!(stored[0]["parentSession"], reviewer);
    let descriptors: Vec<_> = stored
        .iter()
        .filter(|event| event["type"] == "subagent/descriptor")
        .collect();
    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors[0]["data"]["name"], "checker");
    invoke(
        &executor_sent,
        "executor-wait",
        "wait_agent",
        json!({"timeout_ms":10000}),
    )
    .await;
    assert!(timeout(Duration::from_millis(50), calls.recv())
        .await
        .is_err());
    invoke(
        &checker_resumed,
        "checker-sibling-reply",
        "send_message",
        json!({"agent":"executor","message":"NAMED_CHECKER_SIBLING_REPLY"}),
    )
    .await;
    let (executor_waited, checker_replied) = pair(&mut calls, "executor-wait").await;
    let waited: Value = serde_json::from_str(result(&executor_waited, "executor-wait")).unwrap();
    assert_eq!(waited, json!({"timedOut":false}));
    assert_eq!(
        result(&checker_replied, "checker-sibling-reply"),
        "message delivered to agent executor"
    );
    assert!(executor_waited.payload["messages"]
        .to_string()
        .contains("NAMED_CHECKER_SIBLING_REPLY"));
    let executor_events = child_history(&origin, root, &executor, "continuable").await;
    let reply = message(
        &executor_events,
        "NAMED_CHECKER_SIBLING_REPLY",
        &checker,
        "reviewer/checker",
    )
    .clone();
    checker_replied
        .answer("The resumed deep checker is complete.")
        .await;
    executor_waited
        .answer("The executor received its sibling's attributed reply.")
        .await;
    root_after_executor
        .answer("The lead is collecting completed branch notices.")
        .await;
    drain(&origin, root, &[&reviewer, &checker, &executor], &mut calls).await;
    let mut cold_source = cold["data"]["source"].clone();
    cold_source["senderSessionId"] = json!("$EXECUTOR");
    let mut reply_source = reply["data"]["source"].clone();
    reply_source["senderSessionId"] = json!("$CHECKER");
    snapshot(
        "native-subagent-named-routing.json",
        json!({"activations":activations,"members":members,"unknownCode":unknown["code"],"coldSource":cold_source,"replySource":reply_source,"wait":waited,"creatorHeaderPreserved":stored[0]["parentSession"]==reviewer,"namedDescriptorCount":descriptors.len()}),
    );
    stop(process).await;
    let (restarted, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(child_id(&origin, root, "reviewer").await, reviewer);
    assert_eq!(child_id(&origin, root, "executor").await, executor);
    assert_eq!(child_id(&origin, &reviewer, "checker").await, checker);
    assert_eq!(
        message(
            &child_history(&origin, &reviewer, &checker, "continuable").await,
            "NAMED_COLD_CHECKER_MESSAGE",
            &executor,
            "executor"
        ),
        &cold
    );
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
}

#[tokio::test]
async fn named_tree_discovery_and_delivery_do_not_expose_private_workflow_members() {
    let profile = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let work = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let root = "named-routing-private-lead";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, root).await;
    let first = next(&mut calls).await;
    invoke(&first, "private-executor", "subagent_run", json!({"name":"executor","description":"Public executor","prompt":"Inspect only your public named tree."})).await;
    let (root_request, executor_request) = pair(&mut calls, "private-executor").await;
    let executor = child_id(&origin, root, "executor").await;
    invoke(&root_request, "private-workflow", "workflow", json!({"script":"return await agent('NAMED_PRIVATE_WORKFLOW_MEMBER: Perform private work.',{label:'private-member'});","meta":{"name":"private-routing-check","description":"Keep the Workflow member private."}})).await;
    let member_request = next(&mut calls).await;
    assert!(member_request.payload["messages"]
        .to_string()
        .contains("NAMED_PRIVATE_WORKFLOW_MEMBER"));
    let records = root_history(&origin, root).await;
    let member = records
        .iter()
        .find(|event| event["type"] == "tool-workflow/agent-start")
        .unwrap()["data"]["childId"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = child_history(&origin, root, &member, "one-shot").await;
    invoke(
        &executor_request,
        "private-roster",
        "list_agents",
        json!({}),
    )
    .await;
    let listed = next(&mut calls).await;
    let members = roster(result(&listed, "private-roster"));
    assert_eq!(
        members
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["executor", "lead"]
    );
    assert!(!result(&listed, "private-roster").contains(&member));
    invoke(
        &listed,
        "private-message-refused",
        "send_message",
        json!({"agent":member,"message":"PRIVATE_BRANCH_INBOX_MUST_NOT_CHANGE"}),
    )
    .await;
    let refused = next(&mut calls).await;
    let failure = tool_error(
        &child_history(&origin, root, &executor, "continuable").await,
        "private-message-refused",
    );
    assert_eq!(failure["code"], "AGENT_NOT_FOUND");
    assert_eq!(
        child_history(&origin, root, &member, "one-shot").await,
        before
    );
    assert!(calls.try_recv().is_err());
    snapshot(
        "native-subagent-private-routing.json",
        json!({"members":members,"privateMessageCode":failure["code"],"privateInboxUnchanged":true}),
    );
    member_request
        .answer("Private Workflow output stays with its owning call.")
        .await;
    let finished_workflow = next(&mut calls).await;
    assert!(has_result(&finished_workflow, "private-workflow"));
    refused
        .answer("The private branch was neither listed nor messaged.")
        .await;
    finished_workflow
        .answer("The lead received its private Workflow result.")
        .await;
    drain(&origin, root, &[&executor], &mut calls).await;
    stop(process).await;
}
