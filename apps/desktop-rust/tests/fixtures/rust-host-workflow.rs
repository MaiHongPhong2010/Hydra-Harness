//! Replay foreground Workflow orchestration over the native Web and model wires.

use super::*;

async fn start(
    profile: &Path,
    web: &Path,
    endpoint: &str,
    session: &str,
    preset: &str,
) -> (Child, String) {
    fs::write(web.join("index.html"), "<title>Native Workflow</title>").unwrap();
    let (child, origin) = start_host(profile, web, endpoint).await;
    let workspace = rpc(
        &origin,
        "workspace.create",
        "workflow-workspace",
        json!({"path":web}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let created = rpc(&origin, "session.create", "workflow-session", json!({"sessionId":session,"workspaceId":workspace["value"]["workspace"]["workspaceId"],"agentPreset":preset})).await;
    assert_eq!(created["ok"], true, "{created}");
    (child, origin)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn submit(origin: &str, session: &str, text: &str) {
    let response = rpc(origin, "session.prompt", text, prompt(session, text)).await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "workflow-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    history_events(&response)
}

async fn ended(mux: &mut WebSocketStream<TcpStream>, session: &str) {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(mux).await;
            if frame["type"] == "session/event"
                && frame["sessionId"] == session
                && frame["event"]["type"] == "turn/end"
            {
                assert_eq!(frame["event"]["data"]["reason"]["kind"], "completed");
                return;
            }
        }
    })
    .await
    .unwrap();
}

fn offered(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

fn tool_text<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing tool result {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap()
}

fn workflow_events(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("tool-workflow/"))
        })
        .map(|event| json!({"type":event["type"],"data":event["data"]}))
        .collect()
}

async fn member_ended(origin: &str, session: &str, seq: u64) {
    timeout(WAIT, async {
        loop {
            if history(origin, session).await.iter().any(|event| {
                event["type"] == "tool-workflow/agent-end" && event["data"]["seq"] == seq
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

fn normalized_records(records: &[Value]) -> Value {
    let run = records[0]["data"]["runId"].as_str().unwrap();
    assert!(!run.is_empty());
    let mut children = std::collections::BTreeSet::new();
    let mut values: Vec<_> = records
        .iter()
        .map(|event| {
            assert_eq!(event["data"]["runId"], run, "{records:?}");
            let mut event = event.clone();
            event["data"]["runId"] = json!("$RUN");
            if event["type"] == "tool-workflow/agent-start" {
                let child = event["data"]["childId"].as_str().unwrap().to_owned();
                assert!(!child.is_empty());
                assert!(children.insert(child), "child reused: {records:?}");
                event["data"]["childId"] = json!(format!("$CHILD_{}", event["data"]["seq"]));
            }
            event
        })
        .collect();
    for group in values.chunk_by_mut(|left, right| {
        left["type"] == "tool-workflow/agent-start" && right["type"] == left["type"]
    }) {
        if group.len() > 1 {
            group.sort_by_key(|record| record["data"]["seq"].as_u64());
        }
    }
    json!(values)
}

fn committed_tool_text<'a>(events: &'a [Value], id: &str) -> &'a str {
    let results: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .collect();
    assert_eq!(results.len(), 1, "{events:?}");
    let result = &results[0]["data"]["message"]["content"][0];
    assert_eq!(result["isError"], false, "{result}");
    result["content"][0]["text"].as_str().unwrap()
}

fn snapshot(name: &str, actual: &Value) {
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/snapshots")
                .join(name),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        actual,
        &expected,
        "{}",
        serde_json::to_string_pretty(actual).unwrap()
    );
}

fn has_tool_result(call: &ModelCall, id: &str) -> bool {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool" && message["tool_call_id"] == id)
}

async fn background_pair(
    calls: &mut mpsc::Receiver<ModelCall>,
    id: &str,
) -> (ModelCall, ModelCall) {
    let a = next(calls).await;
    let b = next(calls).await;
    if has_tool_result(&a, id) {
        (a, b)
    } else {
        (b, a)
    }
}

fn background_job(call: &ModelCall, id: &str) -> String {
    let text = tool_text(call, id);
    let job = text
        .split("as job ")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"))
        .split('.')
        .next()
        .unwrap();
    assert!(job.starts_with("job-"), "{text}");
    job.to_owned()
}

async fn idle(origin: &str, session: &str) {
    timeout(WAIT, async {
        loop {
            let reply = rpc(origin, "session.list", "workflow-idle", json!({})).await;
            if reply["value"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["sessionId"] == session)
                .is_some_and(|item| item["running"] == false)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn job_phase(
    mux: &mut WebSocketStream<TcpStream>,
    session: &str,
    job: &str,
    detail: &str,
) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(mux).await;
            if frame["type"] == "session/jobs" && frame["sessionId"] == session {
                if let Some(found) = frame["jobs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["id"] == job && row["detail"] == detail)
                {
                    assert_eq!(found["kind"], "workflow");
                    assert_eq!(found["status"], "running");
                    return found.clone();
                }
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn completed_workflow_workers_reap_without_overwriting_their_durable_results() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "workflow-completion-cleanup";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session, "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, session, "Complete independent short workflows.").await;
    let mut call = next(&mut calls).await;
    for iteration in 0..8 {
        let id = format!("workflow-completion-{iteration}");
        mcp::tool_call(&call, &id, "workflow", json!({
            "script":"return {iteration: args.iteration};",
            "meta":{"name":"completion-cleanup","description":"Retain the result after natural worker exit."},
            "args":{"iteration":iteration}
        })).await;
        call = next(&mut calls).await;
        let rendered = tool_text(&call, &id);
        assert!(rendered.contains("completed (0 agents)"), "{rendered}");
        let (_, value) = rendered.split_once("Return value:\n").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(value).unwrap(),
            json!({"iteration":iteration})
        );
        assert_eq!(
            committed_tool_text(&history(&origin, session).await, &id),
            rendered
        );
    }
    let records = workflow_events(&history(&origin, session).await);
    assert_eq!(
        records
            .iter()
            .filter(|row| row["type"] == "tool-workflow/run-start")
            .count(),
        8
    );
    assert_eq!(
        records
            .iter()
            .filter(|row| row["type"] == "tool-workflow/run-end")
            .count(),
        8
    );
    assert!(
        records
            .iter()
            .filter(|row| row["type"] == "tool-workflow/run-end")
            .all(|row| row["data"]["stopReason"] == "completed"),
        "{records:?}"
    );
    assert!(!records
        .iter()
        .any(|row| row["type"] == "tool-workflow/agent-start"));
    call.answer("Each workflow result survived worker cleanup.")
        .await;
    ended(&mut mux, session).await;
    let saved = history(&origin, session).await;
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, saved);
    stop(child).await;
}

#[tokio::test]
async fn standard_workflow_runs_two_live_children_and_commits_ordered_foreground_result() {
    let profile = tempfile::tempdir().unwrap();
    // The fixture holds both replies until both calls arrive. CPU-based defaults can serialize them.
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"workflow-ptc":{"maxConcurrentAgents":2}}).to_string(),
    );
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "native-workflow-parallel";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session, "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        session,
        "Run a Workflow with two parallel reviewers.",
    )
    .await;
    let first = next(&mut calls).await;
    assert!(offered(&first).contains(&"workflow"));
    let schema = &first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "workflow")
        .unwrap()["function"]["parameters"];
    assert_eq!(schema["properties"]["script"]["type"], "string");
    assert_eq!(schema["properties"]["meta"]["type"], "object");
    assert_eq!(schema["properties"]["args"]["type"], "object");
    for field in ["script", "meta"] {
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!(field)),
            "{schema}"
        );
    }
    let script = r#"phase('Review');
const reviews = await parallel([
  () => agent(args.first, {label:'alpha', phase:'Review'}),
  () => agent(args.second, {label:'beta', phase:'Review'})
]);
return {reviews};"#;
    mcp::tool_call(&first, "workflow-parallel", "workflow", json!({"script":script,
        "meta":{"name":"parallel-review","description":"Collect two independent reviews.","phases":[{"title":"Review"}]},
        "args":{"first":"WORKFLOW_ALPHA: Return the first review.","second":"WORKFLOW_BETA: Return the second review."}})).await;
    let a = next(&mut calls).await;
    let b = next(&mut calls).await;
    let (alpha, beta) = if a.payload["messages"].to_string().contains("WORKFLOW_ALPHA") {
        (a, b)
    } else {
        (b, a)
    };
    assert!(alpha.payload["messages"]
        .to_string()
        .contains("WORKFLOW_ALPHA"));
    assert!(beta.payload["messages"]
        .to_string()
        .contains("WORKFLOW_BETA"));
    let active = timeout(WAIT, async {
        loop {
            let records = workflow_events(&history(&origin, session).await);
            if records.len() >= 3 {
                break records;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both Workflow member starts should be durable");
    assert_eq!(
        active.len(),
        3,
        "both children must be live before either response: {active:?}"
    );
    assert_eq!(active[0]["type"], "tool-workflow/run-start");
    assert_eq!(active[1]["type"], "tool-workflow/agent-start");
    assert_eq!(active[2]["type"], "tool-workflow/agent-start");
    assert!(calls.try_recv().is_err());
    beta.answer("Second review").await;
    member_ended(&origin, session, 2).await;
    assert!(
        calls.try_recv().is_err(),
        "parent resumed while first child was pending"
    );
    alpha.answer("First review").await;
    let continuation = next(&mut calls).await;
    let rendered = tool_text(&continuation, "workflow-parallel").to_owned();
    let committed = history(&origin, session).await;
    assert_eq!(
        committed_tool_text(&committed, "workflow-parallel"),
        rendered
    );
    let records = workflow_events(&committed);
    assert_eq!(records.len(), 6, "{records:?}");
    let run = records[0]["data"]["runId"].as_str().unwrap();
    assert!(records[1..]
        .iter()
        .all(|event| event["data"]["runId"] == run));
    let actual = json!({"whilePending":normalized_records(&active),"records":normalized_records(&records),"result":rendered});
    snapshot("native-workflow-parallel.json", &actual);
    continuation
        .answer("Both independent reviews are complete.")
        .await;
    ended(&mut mux, session).await;
    let saved = history(&origin, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (restarted, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, saved);
    stop(restarted).await;
}

#[tokio::test]
async fn ordinary_child_failure_yields_null_and_keeps_the_workflow_completed() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "native-workflow-failure";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session, "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        session,
        "Run a Workflow and retain a failed child as null.",
    )
    .await;
    let first = next(&mut calls).await;
    mcp::tool_call(&first, "workflow-failure", "workflow", json!({
        "script":"return {review: await agent('WORKFLOW_FAILED: Return a review.', {label:'failed-review'})};",
        "meta":{"name":"failed-review","description":"Retain an ordinary child failure."}})).await;
    let failed = next(&mut calls).await;
    assert!(failed.payload["messages"]
        .to_string()
        .contains("WORKFLOW_FAILED"));
    failed
        .event(json!({"error":{"message":"fixture child failure"}}))
        .await;
    drop(failed);
    let continuation = next(&mut calls).await;
    let rendered = tool_text(&continuation, "workflow-failure").to_owned();
    let committed = history(&origin, session).await;
    assert_eq!(
        committed_tool_text(&committed, "workflow-failure"),
        rendered
    );
    let records = workflow_events(&committed);
    assert_eq!(records.len(), 4, "{records:?}");
    snapshot(
        "native-workflow-failure.json",
        &json!({"records":normalized_records(&records),"result":rendered}),
    );
    continuation
        .answer("The child failed, so its review is null.")
        .await;
    ended(&mut mux, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn ptc_default_omits_workflow_from_direct_tools_and_program_tools() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "native-workflow-ptc";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session, "code").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        session,
        "Inspect the tools available inside Code Mode.",
    )
    .await;
    let first = next(&mut calls).await;
    assert!(offered(&first).contains(&"run_code"));
    assert!(!offered(&first).contains(&"workflow"));
    mcp::tool_call(&first, "workflow-program-absence", "run_code", json!({
        "code":"console.log('workflow availability', typeof tools.workflow); return {workflow: typeof tools.workflow};",
        "description":"Inspect Workflow availability inside Code Mode."})).await;
    let continuation = next(&mut calls).await;
    assert!(
        tool_text(&continuation, "workflow-program-absence")
            .contains("workflow availability undefined"),
        "{}",
        continuation.payload
    );
    assert!(workflow_events(&history(&origin, session).await).is_empty());
    continuation
        .answer("Workflow is absent from the default PTC program tools.")
        .await;
    ended(&mut mux, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn background_workflow_outlives_parent_turn_and_kill_drains_a_later_child() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "native-workflow-background-kill";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session, "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    let mut jobs = socket(&origin, "events.mux").await;
    submit(
        &origin,
        session,
        "Run a background Workflow that continues after this turn.",
    )
    .await;
    let first = next(&mut calls).await;
    mcp::tool_call(&first, "workflow-background-start", "workflow", json!({
        "script":"phase('Seed'); await agent('WORKFLOW_GATE: Wait for the first review.', {label:'gate'}); phase('Review'); return await agent('WORKFLOW_LATE: Wait for the late review.', {label:'late'});",
        "meta":{"name":"background-lifetime","description":"Continue a workflow after the launching parent turn.","phases":[{"title":"Seed"},{"title":"Review"}]},
        "run_in_background":true})).await;
    let (parent, gate) = background_pair(&mut calls, "workflow-background-start").await;
    let job = background_job(&parent, "workflow-background-start");
    assert!(gate.payload["messages"]
        .to_string()
        .contains("WORKFLOW_GATE"));
    job_phase(&mut jobs, session, &job, "Seed").await;
    parent
        .answer("The background workflow can continue independently.")
        .await;
    ended(&mut mux, session).await;
    idle(&origin, session).await;
    assert!(
        !gate.response.is_closed(),
        "parent completion cancelled its background workflow"
    );
    assert!(calls.try_recv().is_err());
    gate.answer("The initial review is complete.").await;
    let late = next(&mut calls).await;
    assert!(late.payload["messages"]
        .to_string()
        .contains("WORKFLOW_LATE"));
    let phase = job_phase(&mut jobs, session, &job, "Review").await;
    let active = workflow_events(&history(&origin, session).await);
    assert_eq!(active.len(), 4, "{active:?}");
    assert_eq!(active[2]["type"], "tool-workflow/agent-end");
    assert_eq!(active[2]["data"]["outcome"], "completed");
    assert_eq!(active[3]["data"]["label"], "late");
    submit(
        &origin,
        session,
        "Cancel the background Workflow and collect its output.",
    )
    .await;
    let cancel = next(&mut calls).await;
    mcp::tool_call(
        &cancel,
        "workflow-background-progress",
        "job_output",
        json!({"job_id":job,"wait":false}),
    )
    .await;
    let progressed = next(&mut calls).await;
    let progress = tool_text(&progressed, "workflow-background-progress").to_owned();
    assert!(
        progress.contains("status: running") && progress.contains("Review"),
        "{progress}"
    );
    mcp::tool_call(
        &progressed,
        "workflow-background-kill",
        "job_kill",
        json!({"job_id":job}),
    )
    .await;
    let killed = next(&mut calls).await;
    let kill = tool_text(&killed, "workflow-background-kill").to_owned();
    assert_eq!(kill, format!("requested cancellation of job {job}"));
    mcp::tool_call(
        &killed,
        "workflow-background-drain",
        "job_output",
        json!({"job_id":job,"wait":true,"timeout_ms":10000}),
    )
    .await;
    let drained = next(&mut calls).await;
    let output = tool_text(&drained, "workflow-background-drain").to_owned();
    assert!(output.contains("status: killed"), "{output}");
    assert!(
        late.response.is_closed(),
        "job drained before its model stream closed"
    );
    let records = workflow_events(&history(&origin, session).await);
    assert_eq!(records.len(), 6, "{records:?}");
    snapshot(
        "native-workflow-background-cancel.json",
        &json!({
        "phase":{"kind":phase["kind"],"label":phase["label"],"status":phase["status"],"detail":phase["detail"]},
        "records":normalized_records(&records),"childStreamClosed":late.response.is_closed()}),
    );
    drained
        .answer("The background workflow and its late child were cancelled.")
        .await;
    ended(&mut mux, session).await;
    idle(&origin, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn background_job_output_returns_a_scoped_structured_child_object() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "native-workflow-background-object";
    let (child, origin) = start(profile.path(), web.path(), &endpoint, session, "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        session,
        "Run a background Workflow with a structured child result.",
    )
    .await;
    let first = next(&mut calls).await;
    assert!(!offered(&first).contains(&"structured_output"));
    let schema = json!({"type":"object","properties":{"value":{"type":"integer"}},"required":["value"],"additionalProperties":false});
    mcp::tool_call(&first, "workflow-object-start", "workflow", json!({
        "script":"return await agent('WORKFLOW_OBJECT: Report the value seven.', {label:'object-review',schema:args.schema});",
        "meta":{"name":"object-review","description":"Return a child object without parsing final text."},
        "args":{"schema":schema},"run_in_background":true})).await;
    let (parent, reviewer) = background_pair(&mut calls, "workflow-object-start").await;
    let job = background_job(&parent, "workflow-object-start");
    assert!(reviewer.payload["messages"]
        .to_string()
        .contains("WORKFLOW_OBJECT"));
    let output_tool = reviewer.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "structured_output")
        .unwrap();
    assert_eq!(output_tool["function"]["parameters"], schema);
    assert!(!offered(&parent).contains(&"structured_output"));
    mcp::tool_call(
        &parent,
        "workflow-object-output",
        "job_output",
        json!({"job_id":job,"wait":true,"timeout_ms":10000}),
    )
    .await;
    mcp::tool_call(
        &reviewer,
        "workflow-object-result",
        "structured_output",
        json!({"value":7}),
    )
    .await;
    let continuation = next(&mut calls).await;
    assert!(
        has_tool_result(&continuation, "workflow-object-output"),
        "structured_output must finish its child without another model request: {}",
        continuation.payload
    );
    let output = tool_text(&continuation, "workflow-object-output").to_owned();
    let canonical =
        "workflow \"object-review\" completed (1 agent).\nReturn value:\n{\n  \"value\": 7\n}";
    assert!(
        output.contains(canonical) && output.contains("status: completed"),
        "{output}"
    );
    assert!(!offered(&continuation).contains(&"structured_output"));
    let committed = history(&origin, session).await;
    assert_eq!(
        committed_tool_text(&committed, "workflow-object-output"),
        output
    );
    let records = workflow_events(&committed);
    assert_eq!(records.len(), 4, "{records:?}");
    let child_id = records[1]["data"]["childId"].as_str().unwrap();
    let child_history = rpc(&origin, "subagent.history", "workflow-object-child-history", json!({"parentSessionId":session,"childSessionId":child_id,"mode":"one-shot","maxMessages":1000})).await;
    assert_eq!(child_history["ok"], true, "{child_history}");
    let child_events = history_events(&child_history);
    assert_eq!(
        committed_tool_text(&child_events, "workflow-object-result"),
        "Structured output recorded."
    );
    assert!(!committed
        .iter()
        .any(|event| event["type"] == "tool/call" && event["data"]["name"] == "structured_output"));
    snapshot(
        "native-workflow-background-object.json",
        &json!({"schema":schema,"result":canonical,"records":normalized_records(&records)}),
    );
    continuation
        .answer("The background workflow returned the exact object value seven.")
        .await;
    ended(&mut mux, session).await;
    idle(&origin, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
