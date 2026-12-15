//! Replay the root-owned Agent Team board through native tools, Web controls and Code Mode.

use super::*;

const TOOLS: [&str; 4] = [
    "team_task_create",
    "team_task_list",
    "team_task_get",
    "team_task_update",
];

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn start(
    profile: &Path,
    work: &Path,
    endpoint: &str,
    session: &str,
    preset: &str,
) -> (Child, String) {
    fs::write(work.join("index.html"), "<title>Native Agent Team</title>").unwrap();
    let (child, origin) = start_host(profile, work, endpoint).await;
    let workspace = call(&origin, "workspace.create", json!({"path":work})).await;
    call(&origin, "session.create", json!({"sessionId":session,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":preset})).await;
    (child, origin)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn submit(origin: &str, session: &str, text: &str) {
    call(origin, "session.prompt", prompt(session, text)).await;
}

fn offered(request: &ModelCall) -> Vec<&str> {
    request.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

fn assert_tools(request: &ModelCall, enabled: bool) {
    let names = offered(request);
    for tool in TOOLS {
        assert_eq!(
            names.iter().filter(|name| **name == tool).count(),
            usize::from(enabled),
            "{tool}: {names:?}"
        );
    }
}

fn has_result(request: &ModelCall, id: &str) -> bool {
    request.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool" && message["tool_call_id"] == id)
}

fn text<'a>(request: &'a ModelCall, id: &str) -> &'a str {
    request.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing {id}: {}", request.payload))["content"]
        .as_str()
        .unwrap()
}

fn value(request: &ModelCall, id: &str) -> Value {
    serde_json::from_str(text(request, id)).unwrap()
}

async fn invoke(request: &ModelCall, id: &str, tool: &str, arguments: Value) {
    assert!(
        offered(request).contains(&tool),
        "{tool} absent: {}",
        request.payload
    );
    mcp::tool_call(request, id, tool, arguments).await;
}

async fn step(
    request: &ModelCall,
    id: &str,
    tool: &str,
    arguments: Value,
    calls: &mut mpsc::Receiver<ModelCall>,
) -> ModelCall {
    invoke(request, id, tool, arguments).await;
    let continued = next(calls).await;
    assert!(
        has_result(&continued, id),
        "unexpected continuation: {}",
        continued.payload
    );
    continued
}

async fn pair(calls: &mut mpsc::Receiver<ModelCall>, root_call: &str) -> (ModelCall, ModelCall) {
    let a = next(calls).await;
    let b = next(calls).await;
    match (has_result(&a, root_call), has_result(&b, root_call)) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => panic!(
            "expected one caller for {root_call}: {}, {}",
            a.payload, b.payload
        ),
    }
}

async fn history(origin: &str, session: &str) -> Value {
    call(
        origin,
        "session.history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await
}

fn events(history: &Value) -> Vec<Value> {
    assert_eq!(history["hasMore"], false);
    history["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["event"].clone())
        .collect()
}

async fn child_events(origin: &str, root: &str, child: &str) -> Vec<Value> {
    events(&call(origin, "subagent.history", json!({"parentSessionId":root,"childSessionId":child,"mode":"continuable","maxMessages":1000})).await)
}

fn succeeded(events: &[Value], id: &str) -> bool {
    let event = events
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .unwrap();
    event["data"]["message"]["content"][0]["isError"] == false
}

fn error(events: &[Value], id: &str) -> Value {
    assert!(!succeeded(events, id));
    events
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .unwrap()["data"]["error"]
        .clone()
}

async fn board(origin: &str, session: &str) -> Value {
    projection(call(origin, "agentTeams.get", json!({"sessionId":session})).await)
}

async fn enabled(origin: &str, session: &str, enabled: bool) -> Value {
    projection(
        call(
            origin,
            "agentTeams.setEnabled",
            json!({"sessionId":session,"enabled":enabled}),
        )
        .await,
    )
}

fn projection(mut value: Value) -> Value {
    assert!(value["hasUsedModel"].is_boolean(), "{value}");
    value.as_object_mut().unwrap().remove("hasUsedModel");
    value
}

async fn idle(origin: &str, session: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let list = call(origin, "session.list", json!({})).await;
            if list["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["sessionId"] == session && row["running"] == false)
            {
                let result = history(origin, session).await;
                assert_eq!(
                    events(&result)
                        .iter()
                        .rev()
                        .find(|event| event["type"] == "turn/end")
                        .unwrap()["data"]["reason"]["kind"],
                    "completed"
                );
                return result;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn inactive_child(origin: &str, child: &str) {
    timeout(WAIT, async {
        while call(origin, "subagent.list", json!({"parentSessionId":child})).await
            ["parentAvailable"]
            != false
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

fn normalize_owners(value: &mut Value, id: &str, label: &str) {
    match value {
        Value::Object(fields) => {
            if fields.get("ownerId").is_some_and(|value| value == id) {
                fields.insert("ownerId".into(), json!(label));
            }
            for value in fields.values_mut() {
                normalize_owners(value, id, label);
            }
        }
        Value::Array(values) => {
            for value in values {
                normalize_owners(value, id, label);
            }
        }
        _ => {}
    }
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
async fn standard_team_board_serializes_shared_revisions_exact_owners_dependencies_and_mode() {
    let profile = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let work = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let session = "agent-team-standard-lead";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) =
        start(profile.path(), work.path(), &endpoint, session, "standard").await;
    let initial = board(&origin, session).await;
    assert_eq!(initial, json!({"enabled":false,"tasks":[]}));
    assert_eq!(
        enabled(&origin, session, true).await,
        json!({"enabled":true,"tasks":[]})
    );
    submit(
        &origin,
        session,
        "Use one shared Team board and compare exact revisions.",
    )
    .await;
    let mut root = next(&mut calls).await;
    assert_tools(&root, true);
    root = step(&root, "team-create-design", "team_task_create", json!({"subject":"Design","description":"Implement the shared design.","write_scopes":["src"]}), &mut calls).await;
    let design = value(&root, "team-create-design");
    assert_eq!(
        design,
        json!({"id":"task-1","revision":1,"subject":"Design","description":"Implement the shared design.","status":"pending","blockedBy":[],"writeScopes":["src"],"ready":true,"writeScopeWarnings":[]})
    );
    root = step(&root, "team-create-tests", "team_task_create", json!({"subject":"Tests","description":"Verify the shared design.","blocked_by":["task-1"],"write_scopes":["tests"]}), &mut calls).await;
    let tests = value(&root, "team-create-tests");
    assert_eq!(
        tests,
        json!({"id":"task-2","revision":1,"subject":"Tests","description":"Verify the shared design.","status":"pending","blockedBy":["task-1"],"writeScopes":["tests"],"ready":false,"writeScopeWarnings":[]})
    );
    root = step(
        &root,
        "team-blocked-claim",
        "team_task_update",
        json!({"task_id":"task-2","expected_revision":1,"action":"claim"}),
        &mut calls,
    )
    .await;
    let blocked = error(
        &events(&history(&origin, session).await),
        "team-blocked-claim",
    );
    assert_eq!(blocked["code"], "TEAM_TASK_BLOCKED");
    invoke(&root, "team-reviewer", "subagent", json!({"name":"reviewer","description":"Team board reviewer","prompt":"Use the Lead's shared Team board as the named reviewer."})).await;
    let (mut root, mut reviewer_request) = pair(&mut calls, "team-reviewer").await;
    let catalog = call(&origin, "subagent.list", json!({"parentSessionId":session})).await;
    let reviewer = catalog["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "reviewer")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_tools(&reviewer_request, true);
    for method in ["agentTeams.get", "agentTeams.setEnabled"] {
        let payload = if method == "agentTeams.get" {
            json!({"sessionId":reviewer})
        } else {
            json!({"sessionId":reviewer,"enabled":false})
        };
        let refused = rpc(&origin, method, method, payload).await;
        assert_eq!(refused["ok"], false);
        assert_eq!(refused["error"]["code"], "TEAM_LEAD_REQUIRED");
    }
    let claim = json!({"task_id":"task-1","expected_revision":1,"action":"claim"});
    tokio::join!(
        invoke(&root, "team-root-cas", "team_task_update", claim.clone()),
        invoke(
            &reviewer_request,
            "team-reviewer-cas",
            "team_task_update",
            claim
        )
    );
    (root, reviewer_request) = pair(&mut calls, "team-root-cas").await;
    let root_events = events(&history(&origin, session).await);
    let reviewer_events = child_events(&origin, session, &reviewer).await;
    let root_won = succeeded(&root_events, "team-root-cas");
    let reviewer_won = succeeded(&reviewer_events, "team-reviewer-cas");
    assert_ne!(root_won, reviewer_won);
    let stale = if root_won {
        error(&reviewer_events, "team-reviewer-cas")
    } else {
        error(&root_events, "team-root-cas")
    };
    assert_eq!(stale["code"], "TEAM_TASK_STALE_REVISION");
    let winner = if root_won {
        value(&root, "team-root-cas")
    } else {
        value(&reviewer_request, "team-reviewer-cas")
    };
    assert_eq!(winner["revision"], 2);
    assert_eq!(winner["owner"], if root_won { "lead" } else { "reviewer" });
    let saved = board(&origin, session).await;
    assert_eq!(
        saved["tasks"][0]["ownerId"],
        if root_won { session } else { &reviewer }
    );
    root = step(
        &root,
        "team-lead-owner",
        "team_task_update",
        json!({"task_id":"task-1","expected_revision":2,"action":"reassign","owner":"lead"}),
        &mut calls,
    )
    .await;
    assert_eq!(value(&root, "team-lead-owner")["owner"], "lead");
    reviewer_request = step(&reviewer_request, "team-nonowner-edit", "team_task_update", json!({"task_id":"task-1","expected_revision":3,"action":"edit","subject":"Unauthorized replacement"}), &mut calls).await;
    let unauthorized = error(
        &child_events(&origin, session, &reviewer).await,
        "team-nonowner-edit",
    );
    assert_eq!(unauthorized["code"], "TEAM_TASK_UNAUTHORIZED");
    root = step(
        &root,
        "team-exact-reviewer",
        "team_task_update",
        json!({"task_id":"task-1","expected_revision":3,"action":"reassign","owner":"reviewer"}),
        &mut calls,
    )
    .await;
    let assigned = value(&root, "team-exact-reviewer");
    assert_eq!(assigned["revision"], 4);
    assert_eq!(assigned["owner"], "reviewer");
    assert!(assigned.get("ownerId").is_none());
    assert!(assigned.get("ownerName").is_none());
    let saved = board(&origin, session).await;
    assert_eq!(saved["tasks"][0]["ownerId"], reviewer);
    assert_eq!(saved["tasks"][0]["ownerName"], "reviewer");
    reviewer_request = step(
        &reviewer_request,
        "team-reviewer-get",
        "team_task_get",
        json!({"task_id":"task-1"}),
        &mut calls,
    )
    .await;
    assert_eq!(value(&reviewer_request, "team-reviewer-get"), assigned);
    reviewer_request = step(
        &reviewer_request,
        "team-reviewer-complete",
        "team_task_update",
        json!({"task_id":"task-1","expected_revision":4,"action":"complete"}),
        &mut calls,
    )
    .await;
    let completed = value(&reviewer_request, "team-reviewer-complete");
    assert_eq!(completed["revision"], 5);
    assert_eq!(completed["status"], "completed");
    root = step(
        &root,
        "team-ready-list",
        "team_task_list",
        json!({"ready":true}),
        &mut calls,
    )
    .await;
    let mut ready = tests.clone();
    ready["ready"] = json!(true);
    assert_eq!(value(&root, "team-ready-list"), json!({"tasks":[ready]}));
    root = step(&root, "team-cycle", "team_task_update", json!({"task_id":"task-1","expected_revision":5,"action":"set_dependencies","blocked_by":["task-2"]}), &mut calls).await;
    let cycle = error(&events(&history(&origin, session).await), "team-cycle");
    assert_eq!(cycle["code"], "TEAM_TASK_DEPENDENCY_CYCLE");
    reviewer_request
        .answer("The exact reviewer completed the shared design task.")
        .await;
    inactive_child(&origin, &reviewer).await;
    let before_disable = board(&origin, session).await;
    let disabled = enabled(&origin, session, false).await;
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["tasks"], before_disable["tasks"]);
    root = step(
        &root,
        "team-disabled-step",
        "todo_write",
        json!({"todos":[{"content":"Observe disabled Team tools","status":"completed"}]}),
        &mut calls,
    )
    .await;
    assert_tools(&root, false);
    assert_eq!(board(&origin, session).await, disabled);
    assert_eq!(enabled(&origin, session, true).await, before_disable);
    root = step(
        &root,
        "team-restored-step",
        "todo_write",
        json!({"todos":[{"content":"Observe restored Team tools","status":"completed"}]}),
        &mut calls,
    )
    .await;
    assert_tools(&root, true);
    root = step(
        &root,
        "team-root-get-tests",
        "team_task_get",
        json!({"task_id":"task-2"}),
        &mut calls,
    )
    .await;
    assert_eq!(value(&root, "team-root-get-tests"), ready);
    root.answer("The shared board survived disabling and reenabling.")
        .await;
    let saved_history = idle(&origin, session).await;
    let journal = events(&saved_history);
    let final_board = board(&origin, session).await;
    assert_eq!(
        saved_history["projections"]["values"]["agentTeam"],
        final_board
    );
    let task_events: Vec<_> = journal
        .iter()
        .filter(|event| event["type"] == "team/task")
        .collect();
    assert_eq!(task_events.len(), 6);
    assert!(task_events
        .iter()
        .all(|event| event["data"]["version"] == 2 && event["data"]["teamId"] == session));
    let revisions: Vec<_> = task_events
        .iter()
        .filter(|event| event["data"]["task"]["id"] == "task-1")
        .map(|event| event["data"]["task"]["revision"].clone())
        .collect();
    assert_eq!(
        revisions,
        json!([1, 2, 3, 4, 5]).as_array().unwrap().clone()
    );
    assert!(!child_events(&origin, session, &reviewer)
        .await
        .iter()
        .any(|event| event["type"] == "team/task"));
    let original_bytes = fs::read(transcript_path(profile.path(), session)).unwrap();
    let forked = call(&origin, "session.fork", json!({"sessionId":session})).await;
    let fork = forked["sessionId"].as_str().unwrap();
    let fork_initial = board(&origin, fork).await;
    assert_eq!(fork_initial, json!({"enabled":false,"tasks":[]}));
    enabled(&origin, fork, true).await;
    submit(
        &origin,
        fork,
        "Create a task owned only by this ordinary fork.",
    )
    .await;
    let fork_request = next(&mut calls).await;
    assert_tools(&fork_request, true);
    let fork_created = step(
        &fork_request,
        "team-fork-create",
        "team_task_create",
        json!({"subject":"Fork-only task","description":"Do not populate the parent Team."}),
        &mut calls,
    )
    .await;
    assert_eq!(value(&fork_created, "team-fork-create")["id"], "task-1");
    fork_created.answer("The fork's Team is independent.").await;
    idle(&origin, fork).await;
    let fork_board = board(&origin, fork).await;
    assert_eq!(fork_board["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(board(&origin, session).await, final_board);
    assert_eq!(
        fs::read(transcript_path(profile.path(), session)).unwrap(),
        original_bytes
    );
    stop(process).await;
    let (restarted, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(board(&origin, session).await, final_board);
    assert_eq!(board(&origin, fork).await, fork_board);
    let replayed = history(&origin, session).await;
    assert_eq!(events(&replayed), journal);
    assert_eq!(replayed["projections"]["values"]["agentTeam"], final_board);
    assert!(calls.try_recv().is_err());
    let mut normalized_board = final_board.clone();
    normalize_owners(&mut normalized_board, &reviewer, "$REVIEWER");
    let modes: Vec<_> = journal
        .iter()
        .filter(|event| event["type"] == "team/mode")
        .map(|event| event["data"]["enabled"].clone())
        .collect();
    snapshot(
        "native-agent-team-board.json",
        json!({"tools":TOOLS,"initial":initial,"created":[design,tests],"blockedCode":blocked["code"],"casWinnerCount":usize::from(root_won)+usize::from(reviewer_won),"staleCode":stale["code"],"unauthorizedCode":unauthorized["code"],"cycleCode":cycle["code"],"finalBoard":normalized_board,"taskOneRevisions":revisions,"modeTransitions":modes,"forkInitial":fork_initial,"forkBoard":fork_board}),
    );
    stop(restarted).await;
}

#[tokio::test]
async fn ptc_team_tasks_use_the_same_board_through_code_sdk_and_disappear_when_disabled() {
    let profile = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let work = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let session = "agent-team-code-lead";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, session, "code").await;
    enabled(&origin, session, true).await;
    submit(&origin, session, "Exercise all four Team SDK functions.").await;
    let first = next(&mut calls).await;
    assert_tools(&first, false);
    assert!(offered(&first).contains(&"run_code"));
    let program = "const names=Object.keys(tools).filter(name=>name.startsWith('team_task_')).sort(); const created=await tools.team_task_create({subject:'PTC task',description:'Use the shared SDK board.'}); const listed=await tools.team_task_list({}); const read=await tools.team_task_get({task_id:created.id}); const claimed=await tools.team_task_update({task_id:created.id,expected_revision:read.revision,action:'claim'}); return {names,created,listed,read,claimed};";
    let continued = step(
        &first,
        "team-code-board",
        "run_code",
        json!({"code":program,"description":"Create, list, get and claim a Team task."}),
        &mut calls,
    )
    .await;
    let sdk = value(&continued, "team-code-board");
    let mut names = TOOLS;
    names.sort_unstable();
    assert_eq!(sdk["names"], json!(names));
    assert_eq!(sdk["created"], sdk["read"]);
    assert_eq!(sdk["listed"], json!({"tasks":[sdk["created"]]}));
    assert_eq!(sdk["claimed"]["revision"], 2);
    assert_eq!(sdk["claimed"]["owner"], "lead");
    let actual_board = board(&origin, session).await;
    assert_eq!(actual_board["tasks"][0]["ownerId"], session);
    assert_eq!(actual_board["tasks"][0]["ownerName"], "lead");
    let logged = events(&history(&origin, session).await);
    for name in TOOLS {
        assert_eq!(
            logged
                .iter()
                .filter(
                    |event| event["type"] == "tool/code-dispatch" && event["data"]["name"] == name
                )
                .count(),
            1
        );
    }
    continued
        .answer("The Code SDK projected the same root-owned Team board.")
        .await;
    idle(&origin, session).await;
    let disabled = enabled(&origin, session, false).await;
    assert_eq!(disabled["tasks"], actual_board["tasks"]);
    submit(
        &origin,
        session,
        "Inspect the SDK after Team mode is disabled.",
    )
    .await;
    let no_team = next(&mut calls).await;
    let inspected = step(&no_team, "team-code-disabled", "run_code", json!({"code":"return Object.keys(tools).filter(name=>name.startsWith('team_task_')).sort();","description":"Inspect disabled Team SDK registrations."}), &mut calls).await;
    let disabled_names = value(&inspected, "team-code-disabled");
    assert_eq!(disabled_names, json!([]));
    inspected
        .answer("The board is retained while its tools are hidden.")
        .await;
    let complete = idle(&origin, session).await;
    assert_eq!(complete["projections"]["values"]["agentTeam"], disabled);
    let mut normalized_board = disabled;
    normalize_owners(&mut normalized_board, session, "$LEAD");
    snapshot(
        "native-agent-team-code.json",
        json!({"sdk":sdk,"disabledSdkNames":disabled_names,"board":normalized_board}),
    );
    assert!(calls.try_recv().is_err());
    stop(process).await;
}
