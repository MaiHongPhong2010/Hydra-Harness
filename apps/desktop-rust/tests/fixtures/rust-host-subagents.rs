//! Exercise durable child agents through the native model loop and public control RPCs.

#[path = "rust-host-subagent-jobs.rs"]
mod jobs;

use super::*;

async fn configure(origin: &str, namespace: &str, ops: Value) {
    let described = rpc(origin, "settings.describe", "quota-settings", json!({})).await;
    let section = described["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["ns"] == namespace)
        .unwrap();
    let updated = rpc(
        origin,
        "settings.mutate",
        "quota-configure",
        json!({"ns":namespace,"expectedRevision":section["revision"],"ops":ops}),
    )
    .await;
    assert_eq!(updated["ok"], true, "{updated}");
}

#[tokio::test]
async fn invalid_tree_limits_and_unbound_provider_aliases_refuse_before_host_admission() {
    let (endpoint, mut calls) = start_model().await;
    for (settings, diagnostic) in [
        (
            json!({"subagent":{"maxActivePerTree":0}}),
            "positive safe integers",
        ),
        (
            json!({"subagent":{"maxChildrenPerTree":null}}),
            "positive safe integers",
        ),
        (
            json!({"subagent-spawn-in-process":{"providerName":"same"},"subagent-fork-in-process":{"providerName":"same"},"tool-subagent":{"provider":"same"},"tool-subagent-fork":{"provider":"same"}}),
            "must be distinct",
        ),
        (
            json!({"tool-subagent":{"provider":"unregistered-native"}}),
            "unavailable provider",
        ),
        (
            json!({"subagent-spawn-in-process":{"providerName":" trailing "}}),
            "providerName",
        ),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        fs::write(
            work.path().join("index.html"),
            "<title>Invalid quota</title>",
        )
        .unwrap();
        private_document(&profile.path().join("settings.yaml"), &settings.to_string());
        let mut command = host_command(profile.path(), work.path(), &endpoint);
        let output = timeout(WAIT, command.spawn().unwrap().wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            !output.status.success(),
            "invalid quota/provider configuration unexpectedly served"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("hydra web:"));
    }
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
}
fn error_info(events: &[Value], id: &str) -> Value {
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
async fn released(origin: &str, child: &str) {
    timeout(WAIT, async {
        loop {
            if catalog(origin, child).await["parentAvailable"] == false {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
async fn calls_for_delegation(
    calls: &mut mpsc::Receiver<ModelCall>,
    id: &str,
) -> (ModelCall, ModelCall) {
    let a = next(calls).await;
    let b = next(calls).await;
    if a.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["tool_call_id"] == id)
    {
        (a, b)
    } else {
        (b, a)
    }
}

#[tokio::test]
async fn tree_quotas_share_pending_capacity_charge_failed_creation_and_survive_restart_with_provider_aliases(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let parent = "quota-root";
    private_document(&profile.path().join("settings.yaml"),&json!({"subagent":{"maxActivePerTree":1,"maxChildrenPerTree":3},"subagent-spawn-in-process":{"providerName":"fresh-native"},"subagent-fork-in-process":{"providerName":"history-native"},"tool-subagent":{"provider":"fresh-native"},"tool-subagent-fork":{"provider":"history-native","backgroundMode":"continuable"}}).to_string());
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, parent).await;
    submit(
        &origin,
        parent,
        "quota-seed",
        "A completed parent seed for the named fork provider.",
    )
    .await;
    next(&mut calls)
        .await
        .answer("The named fork must inherit this completed answer.")
        .await;
    idle(&origin, parent).await;
    submit(
        &origin,
        parent,
        "quota-start",
        "Exercise actual shared delegation quotas.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(&request,"quota-first","subagent",json!({"description":"Held quota child A","prompt":"First fresh child under the shared root quota.","run_in_background":true})).await;
    let (parent_call, child_call) = calls_for_delegation(&mut calls, "quota-first").await;
    let first = wait_child(&origin, parent, "continuable").await;
    assert!(!child_call.payload["messages"]
        .to_string()
        .contains("The named fork must inherit this completed answer."));
    invoke(
        &parent_call,
        "quota-sibling",
        "subagent",
        json!({"description":"Refused sibling","prompt":"This child must never be created.","run_in_background":true}),
    )
    .await;
    let sibling = next(&mut calls).await;
    assert!(result(&sibling, "quota-sibling").contains("active child limit"));
    invoke(&child_call,"quota-nested","subagent",json!({"description":"Refused nested child","prompt":"This descendant shares its root capacity.","run_in_background":true})).await;
    let nested = next(&mut calls).await;
    assert!(result(&nested, "quota-nested").contains("active child limit"));
    let sibling_error = error_info(&parent_history(&origin, parent).await, "quota-sibling");
    let nested_error = error_info(
        &history(&origin, parent, &first, "continuable").await,
        "quota-nested",
    );
    assert_eq!(sibling_error["code"], "SUBAGENT_CAPACITY");
    assert_eq!(nested_error["code"], "SUBAGENT_CAPACITY");
    assert_eq!(
        parent_history(&origin, parent)
            .await
            .iter()
            .filter(|event| event["type"] == "subagent/admission")
            .count(),
        1
    );
    assert!(catalog(&origin, &first).await["entries"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    nested
        .answer("First child completed and released active capacity.")
        .await;
    released(&origin, &first).await;
    configure(
        &origin,
        "tool-subagent",
        json!([{"op":"set","path":["agentOptions","model"],"value":"missing-quota-model"}]),
    )
    .await;
    invoke(
        &sibling,
        "quota-failed-settings-step",
        "list_agents",
        json!({"scope":"children"}),
    )
    .await;
    let sibling = next(&mut calls).await;
    assert!(result(&sibling, "quota-failed-settings-step").contains(&first));
    invoke(&sibling,"quota-failed-setup","subagent",json!({"description":"Admitted failed setup","prompt":"The selected child model is intentionally unavailable.","run_in_background":true})).await;
    let failed = next(&mut calls).await;
    assert!(!result(&failed, "quota-failed-setup").contains("started continuable subagent"));
    let setup_error = error_info(&parent_history(&origin, parent).await, "quota-failed-setup");
    assert_eq!(setup_error["code"], "PROVIDER_UNAVAILABLE");
    assert_eq!(
        parent_history(&origin, parent)
            .await
            .iter()
            .filter(|event| event["type"] == "subagent/admission")
            .count(),
        2
    );
    assert_eq!(
        catalog(&origin, parent).await["entries"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    configure(
        &origin,
        "tool-subagent",
        json!([{"op":"unset","path":["agentOptions","model"]}]),
    )
    .await;
    invoke(
        &failed,
        "quota-restored-settings-step",
        "list_agents",
        json!({"scope":"children"}),
    )
    .await;
    let failed = next(&mut calls).await;
    assert!(result(&failed, "quota-restored-settings-step").contains(&first));
    invoke(&failed,"quota-fork","subagent_fork",json!({"description":"Named fork quota child B","prompt":"Second child must inherit the completed parent seed.","run_in_background":true})).await;
    let (parent_call, fork_call) = calls_for_delegation(&mut calls, "quota-fork").await;
    assert!(fork_call.payload["messages"]
        .to_string()
        .contains("The named fork must inherit this completed answer."));
    let rows = catalog(&origin, parent).await;
    let second = rows["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["label"] == "Named fork quota child B")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        history(&origin, parent, &first, "continuable")
            .await
            .iter()
            .find(|event| event["type"] == "subagent/descriptor")
            .unwrap()["data"]["provider"],
        "fresh-native"
    );
    assert_eq!(
        history(&origin, parent, &second, "continuable")
            .await
            .iter()
            .rev()
            .find(|event| event["type"] == "subagent/descriptor")
            .unwrap()["data"]["provider"],
        "history-native"
    );
    fork_call
        .answer("The named fork completed its actual inherited task.")
        .await;
    released(&origin, &second).await;
    invoke(
        &parent_call,
        "quota-exhausted",
        "subagent",
        json!({"description":"Creation budget refused","prompt":"No fourth creation is allowed.","run_in_background":true}),
    )
    .await;
    let exhausted = next(&mut calls).await;
    assert!(result(&exhausted, "quota-exhausted").contains("creation budget"));
    let budget_error = error_info(&parent_history(&origin, parent).await, "quota-exhausted");
    assert_eq!(budget_error["code"], "SUBAGENT_BUDGET_EXHAUSTED");
    exhausted
        .answer("The tree creation budget remains exhausted.")
        .await;
    idle(&origin, parent).await;
    let durable = parent_history(&origin, parent).await;
    let admissions = durable
        .iter()
        .filter(|event| event["type"] == "subagent/admission")
        .map(|event| event["data"].clone())
        .collect::<Vec<_>>();
    assert_eq!(admissions, vec![json!({"parentId":parent}); 3]);
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
    let (process, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(parent_history(&origin, parent).await, durable);
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    let reopened = rpc(
        &origin,
        "session.create",
        "quota-reopen",
        json!({"sessionId":parent,"cwd":work.path()}),
    )
    .await;
    assert_eq!(reopened["ok"], true, "{reopened}");
    let followup = |id: &str, text: &str| json!({"parentSessionId":parent,"childSessionId":id,"mode":"continuable","content":[{"type":"text","text":text}]});
    let accepted = rpc(
        &origin,
        "subagent.prompt",
        "quota-resume-first",
        followup(
            &first,
            "Resume the existing first child without a creation charge.",
        ),
    )
    .await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    let resumed = next(&mut calls).await;
    let contention = rpc(
        &origin,
        "subagent.prompt",
        "quota-resume-contention",
        followup(
            &second,
            "This cold activation must share existing root capacity.",
        ),
    )
    .await;
    assert_eq!(contention["ok"], false, "{contention}");
    assert_eq!(contention["error"]["code"], "internal");
    assert_eq!(
        contention["error"]["details"]["subagentCode"],
        "SUBAGENT_CAPACITY"
    );
    assert_eq!(contention["error"]["details"]["childSessionId"], second);
    assert!(contention["error"]["message"]
        .as_str()
        .unwrap()
        .contains("active child limit"));
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    assert_eq!(
        parent_history(&origin, parent)
            .await
            .iter()
            .filter(|event| event["type"] == "subagent/admission")
            .count(),
        3
    );
    resumed
        .answer("The first existing child resumed without new creation.")
        .await;
    next(&mut calls)
        .await
        .answer("The root received the resumed first child.")
        .await;
    idle(&origin, parent).await;
    released(&origin, &first).await;
    let accepted = rpc(
        &origin,
        "subagent.prompt",
        "quota-resume-second",
        followup(
            &second,
            "Resume the same named fork after capacity releases.",
        ),
    )
    .await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    let resumed = next(&mut calls).await;
    assert!(resumed.payload["messages"]
        .to_string()
        .contains("The named fork completed its actual inherited task."));
    resumed
        .answer("The existing named fork resumed without re-forking.")
        .await;
    next(&mut calls)
        .await
        .answer("The root received the resumed named fork.")
        .await;
    idle(&origin, parent).await;
    released(&origin, &second).await;
    submit(
        &origin,
        parent,
        "quota-after-restart",
        "Try creating a new child after the Host restart.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(&request,"quota-still-exhausted","subagent",json!({"description":"Persisted budget refused","prompt":"A restart must not reset admitted attempts.","run_in_background":true})).await;
    let refused = next(&mut calls).await;
    assert!(result(&refused, "quota-still-exhausted").contains("creation budget"));
    let restored_error = error_info(
        &parent_history(&origin, parent).await,
        "quota-still-exhausted",
    );
    assert_eq!(restored_error["code"], "SUBAGENT_BUDGET_EXHAUSTED");
    refused
        .answer("The durable tree budget is still exhausted.")
        .await;
    idle(&origin, parent).await;
    assert_eq!(
        parent_history(&origin, parent)
            .await
            .iter()
            .filter(|event| event["type"] == "subagent/admission")
            .count(),
        3
    );
    assert_eq!(
        catalog(&origin, parent).await["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
    let mut actual = json!({"sibling":sibling_error,"nested":nested_error,"setupFailure":setup_error,"creationBudget":budget_error,"afterRestart":restored_error,"admissions":admissions,"coldResumeContention":contention});
    normalize(
        &mut actual,
        &[
            (first, "$FIRST_CHILD".into()),
            (second, "$SECOND_CHILD".into()),
        ],
    );
    let actual = format!("{}\n", serde_json::to_string_pretty(&actual).unwrap());
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-subagent-quotas.json");
    assert_eq!(
        actual,
        fs::read_to_string(golden).unwrap(),
        "actual native subagent quota transcript:\n{actual}"
    );
}

async fn start(profile: &Path, work: &Path, endpoint: &str, parent: &str) -> (Child, String) {
    fs::write(work.join("index.html"), "<title>Native subagents</title>").unwrap();
    let (child, origin) = start_host(profile, work, endpoint).await;
    let workspace = rpc(
        &origin,
        "workspace.create",
        "subagent-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let created = rpc(
        &origin,
        "session.create",
        "subagent-parent",
        json!({"sessionId":parent,"workspaceId":workspace["value"]["workspace"]["workspaceId"]}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    (child, origin)
}
async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
async fn invoke(call: &ModelCall, id: &str, name: &str, args: Value) {
    assert!(
        call.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == name),
        "{name} absent: {}",
        call.payload
    );
    mcp::tool_call(call, id, name, args).await;
}
fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap()
}
async fn catalog(origin: &str, parent: &str) -> Value {
    let reply = rpc(
        origin,
        "subagent.list",
        "child-list",
        json!({"parentSessionId":parent}),
    )
    .await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply["value"].clone()
}
async fn history(origin: &str, parent: &str, child: &str, mode: &str) -> Vec<Value> {
    let reply = rpc(
        origin,
        "subagent.history",
        "child-history",
        json!({"parentSessionId":parent,"childSessionId":child,"mode":mode,"maxMessages":1000}),
    )
    .await;
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["value"]["hasMore"], false);
    history_events(&reply)
}
async fn parent_history(origin: &str, parent: &str) -> Vec<Value> {
    let reply = rpc(
        origin,
        "session.history",
        "parent-history",
        json!({"sessionId":parent,"maxMessages":1000}),
    )
    .await;
    assert_eq!(reply["ok"], true, "{reply}");
    history_events(&reply)
}
async fn wait_child(origin: &str, parent: &str, mode: &str) -> String {
    timeout(WAIT, async {
        loop {
            let rows = catalog(origin, parent).await;
            if let Some(row) = rows["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["kind"] == "child" && row["mode"] == mode)
            {
                return row["id"].as_str().unwrap().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
async fn idle(origin: &str, session: &str) {
    timeout(WAIT, async {
        loop {
            let listed = rpc(origin, "session.list", "subagent-idle", json!({})).await;
            if listed["value"]["items"]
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
async fn submit(origin: &str, parent: &str, id: &str, text: &str) {
    let reply = rpc(origin, "session.prompt", id, prompt(parent, text)).await;
    assert_eq!(reply["ok"], true, "{reply}");
}
fn normalize(value: &mut Value, identities: &[(String, String)]) {
    match value {
        Value::String(text) => {
            for (from, to) in identities {
                *text = text.replace(from, to);
            }
        }
        Value::Array(values) => {
            for value in values {
                normalize(value, identities)
            }
        }
        Value::Object(values) => {
            for value in values.values_mut() {
                normalize(value, identities)
            }
        }
        _ => {}
    }
}
fn snapshot(value: Value, identities: &[(String, String)]) {
    let mut value = value;
    normalize(&mut value, identities);
    let actual = format!("{}\n", serde_json::to_string_pretty(&value).unwrap());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-subagents.json");
    assert_eq!(
        actual,
        fs::read_to_string(path).unwrap(),
        "actual native subagents transcript:\n{actual}"
    );
}

#[tokio::test]
async fn continuable_child_runs_real_tools_reports_settles_and_resumes_after_host_restart() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let parent = "subagent-parent";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, parent).await;
    assert_eq!(
        catalog(&origin, parent).await,
        json!({"entries":[],"parentAvailable":true})
    );
    submit(
        &origin,
        parent,
        "parent-work",
        "Delegate a scoped child task",
    )
    .await;
    let first = next(&mut calls).await;
    invoke(&first,"start-child","subagent",json!({"description":"Verify local child evidence","prompt":"Child scoped task: write the evidence file and report","run_in_background":true})).await;
    let a = next(&mut calls).await;
    let b = next(&mut calls).await;
    let (parent_call, child_call) = if a.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["tool_call_id"] == "start-child")
    {
        (a, b)
    } else {
        (b, a)
    };
    let child = wait_child(&origin, parent, "continuable").await;
    let acknowledgement = result(&parent_call, "start-child").to_owned();
    assert_eq!(acknowledgement,format!("started continuable subagent {child}; not a background job — wait for the runtime notice, do not call job_output or job_kill"));
    assert!(child_call.payload["messages"]
        .to_string()
        .contains("Child scoped task"));
    assert!(!child_call.payload["messages"]
        .to_string()
        .contains("Delegate a scoped child task"));
    let initial = history(&origin, parent, &child, "continuable").await;
    let descriptor = initial
        .iter()
        .find(|event| event["type"] == "subagent/descriptor")
        .unwrap();
    assert_eq!(
        descriptor["data"],
        json!({"version":2,"mode":"continuable","provider":"spawn","label":"Verify local child evidence"})
    );
    assert!(descriptor.get("surfaceOp").is_none());
    assert!(
        initial
            .iter()
            .position(|event| event["type"] == "turn/start")
            .unwrap()
            < initial
                .iter()
                .position(|event| event["type"] == "subagent/descriptor")
                .unwrap()
    );
    assert!(initial
        .iter()
        .any(|event| event["type"] == "approval/policy"
            && event["data"]["policy"] == "never"
            && event["data"]["source"] == "delegation"));
    assert_eq!(
        initial
            .iter()
            .find(|event| event["type"] == "user/message")
            .unwrap()["data"]["source"],
        json!({"kind":"coordinator","form":"relay","senderSessionId":parent})
    );
    invoke(
        &child_call,
        "child-write",
        "write",
        json!({"file_path":"child-evidence.txt","content":"actual child evidence\n"}),
    )
    .await;
    let written = next(&mut calls).await;
    assert!(result(&written, "child-write").contains("Created file"));
    assert_eq!(
        fs::read_to_string(work.path().join("child-evidence.txt")).unwrap(),
        "actual child evidence\n"
    );
    invoke(
        &written,
        "child-report",
        "report",
        json!({"output":"The child evidence file exists."}),
    )
    .await;
    let reported = next(&mut calls).await;
    let report_ack = result(&reported, "child-report").to_owned();
    assert!(report_ack.starts_with("report accepted by the agent that started you as message "));
    reported.answer("Child task verified.").await;
    timeout(WAIT, async {
        loop {
            let events = parent_history(&origin, parent).await;
            if events.iter().any(|event| {
                event["data"]["inserted"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| item["source"]["kind"] == "subagent-settled")
                })
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    parent_call.answer("Inspect the child notices.").await;
    let notices = next(&mut calls).await;
    assert!(notices.payload["messages"]
        .to_string()
        .contains("The child evidence file exists."));
    assert!(notices.payload["messages"]
        .to_string()
        .contains("Child task verified."));
    notices.answer("Parent verified the child evidence.").await;
    idle(&origin, parent).await;
    let parent_events = parent_history(&origin, parent).await;
    let child_events = history(&origin, parent, &child, "continuable").await;
    let report = parent_events
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "subagent-report"
        })
        .unwrap();
    let settled = parent_events
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "subagent-settled"
        })
        .unwrap();
    assert_eq!(
        parent_events
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "subagent-settled")
            .count(),
        1
    );
    assert_eq!(
        child_events
            .iter()
            .filter(|event| event["type"] == "subagent/descriptor")
            .count(),
        1
    );
    let terminal = child_events
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/end")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    assert_eq!(
        settled["data"]["id"],
        format!("subagent-settlement:{child}:{terminal}")
    );
    let mut identities = Vec::new();
    for (event, label) in [(report, "$REPORT"), (settled, "$SETTLEMENT")] {
        identities.push((event["data"]["id"].as_str().unwrap().into(), label.into()));
    }
    identities.push((child.clone(), "$CHILD".into()));
    let actual = json!({"acknowledgement":acknowledgement,"descriptor":descriptor["data"],"childSource":initial.iter().find(|event|event["type"]=="user/message").unwrap()["data"]["source"],"report":report["data"],"reportAcknowledgement":report_ack,"settlement":settled["data"]});
    stop(process).await;
    let (process, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(catalog(&origin, parent).await["parentAvailable"], false);
    assert_eq!(
        history(&origin, parent, &child, "continuable").await,
        child_events
    );
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    let address = json!({"parentSessionId":parent,"childSessionId":child,"mode":"continuable"});
    let mut followup = address.clone();
    followup["content"] = json!([{"type":"text","text":"Continue the same child conversation"}]);
    assert_eq!(
        rpc(
            &origin,
            "subagent.prompt",
            "unavailable-parent",
            followup.clone()
        )
        .await["error"]["code"],
        "subagent-parent-unavailable"
    );
    let opened = rpc(
        &origin,
        "session.create",
        "reopen-parent",
        json!({"sessionId":parent,"cwd":work.path()}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
    followup["clientTimeZone"] = json!("UTC");
    let receipt = rpc(
        &origin,
        "subagent.prompt",
        "child-human-followup",
        followup.clone(),
    )
    .await;
    assert_eq!(receipt["ok"], true, "{receipt}");
    let resumed = next(&mut calls).await;
    assert!(resumed.payload["messages"]
        .to_string()
        .contains("Child task verified."));
    let repeated = rpc(&origin, "subagent.prompt", "child-human-followup", followup).await;
    assert_eq!(repeated, receipt);
    let resumed_events = history(&origin, parent, &child, "continuable").await;
    assert!(resumed_events.starts_with(&child_events));
    assert_eq!(
        resumed_events
            .iter()
            .find(|event| event["type"] == "user/message"
                && event["data"]["id"] == receipt["value"]["messageId"])
            .unwrap()["data"]["source"],
        json!({"kind":"user","rpcId":"child-human-followup","clientTimeZone":"UTC"})
    );
    resumed.answer("Same child conversation continued.").await;
    next(&mut calls)
        .await
        .answer("Received the continued child result.")
        .await;
    idle(&origin, parent).await;
    assert_eq!(
        rpc(&origin, "subagent.interrupt", "idle-interrupt", address).await["value"]["accepted"],
        true
    );
    let denied = rpc(
        &origin,
        "subagent.history",
        "wrong-parent",
        json!({"parentSessionId":"unrelated-parent","childSessionId":child,"mode":"continuable"}),
    )
    .await;
    assert_eq!(denied["error"]["code"], "subagent-not-found");
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
    snapshot(actual, &identities);
}

fn raw(profile: &Path, session: &str) -> Vec<Value> {
    let decoded =
        zstd::stream::decode_all(fs::File::open(transcript_path(profile, session)).unwrap())
            .unwrap();
    String::from_utf8(decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn foreground_fork_copies_only_completed_events_and_parent_cancel_drains_the_child() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let parent = "fork-parent";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, parent).await;
    submit(
        &origin,
        parent,
        "complete-seed",
        "This is the completed seed conversation.",
    )
    .await;
    next(&mut calls)
        .await
        .answer("The completed answer belongs in a fork.")
        .await;
    idle(&origin, parent).await;
    let seed = parent_history(&origin, parent).await;
    assert_eq!(seed.last().unwrap()["type"], "turn/end");
    submit(
        &origin,
        parent,
        "fork-run",
        "Current in-flight turn must not enter the fork seed.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(&request,"fork-child","subagent_fork",json!({"description":"Inspect completed seed","prompt":"Inspect the completed seed and answer directly.","run_in_background":false})).await;
    let delegated = next(&mut calls).await;
    let child = wait_child(&origin, parent, "one-shot").await;
    assert!(delegated.payload["messages"]
        .to_string()
        .contains("The completed answer belongs in a fork."));
    assert!(!delegated.payload["messages"]
        .to_string()
        .contains("Current in-flight turn must not enter the fork seed."));
    assert!(!delegated.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "report"));
    let bytes = raw(profile.path(), &child);
    assert_eq!(bytes[0]["parentSession"], parent);
    assert_eq!(bytes[0]["origin"], "subagent");
    assert_eq!(bytes[0]["delegationDepth"], 1);
    assert_eq!(bytes[0]["seedLength"], seed.len());
    assert_eq!(&bytes[1..1 + seed.len()], seed.as_slice());
    assert_eq!(
        bytes
            .iter()
            .filter(|event| event["type"] == "subagent/descriptor")
            .count(),
        1
    );
    delegated.answer("The completed seed was preserved.").await;
    let returned = next(&mut calls).await;
    assert_eq!(
        result(&returned, "fork-child"),
        "The completed seed was preserved."
    );
    returned.answer("Foreground child result received.").await;
    idle(&origin, parent).await;
    let no_resume=rpc(&origin,"subagent.prompt","one-shot-resume",json!({"parentSessionId":parent,"childSessionId":child,"mode":"continuable","content":[{"type":"text","text":"Should not run"}]})).await;
    assert_eq!(no_resume["error"]["code"], "subagent-not-found");
    submit(
        &origin,
        parent,
        "cancel-fork",
        "Start a foreground child that stays held.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(
        &request,
        "held-fork",
        "subagent_fork",
        json!({"description":"Held foreground child","prompt":"Held foreground child request.","run_in_background":false}),
    )
    .await;
    let held = next(&mut calls).await;
    let rows = catalog(&origin, parent).await;
    let held_id = rows["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["label"] == "Held foreground child")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cancelled = rpc(
        &origin,
        "session.cancel",
        "cancel-parent",
        json!({"sessionId":parent}),
    )
    .await;
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    idle(&origin, parent).await;
    timeout(WAIT, async {
        loop {
            if held.response.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let aborted = history(&origin, parent, &held_id, "one-shot").await;
    assert_eq!(
        aborted
            .iter()
            .rev()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "aborted"
    );
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
    let raw_before = raw(profile.path(), &child);
    let path = transcript_path(profile.path(), &child);
    let mut corrupt = raw_before.clone();
    let own = 1 + corrupt[0]["seedLength"].as_u64().unwrap() as usize;
    let descriptor = corrupt[own..]
        .iter_mut()
        .find(|event| event["type"] == "subagent/descriptor")
        .unwrap();
    descriptor["data"]["unexpected"] = json!(true);
    let bytes = corrupt
        .into_iter()
        .flat_map(|event| checksummed_frame(event))
        .collect::<Vec<_>>();
    fs::write(&path, &bytes).unwrap();
    let (process, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let rows = catalog(&origin, parent).await;
    assert!(
        rows["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row == &json!({"kind":"diagnostic","id":child,"reason":"corrupt"})),
        "{rows}"
    );
    let refused = rpc(
        &origin,
        "subagent.history",
        "corrupt-child",
        json!({"parentSessionId":parent,"childSessionId":child,"mode":"one-shot"}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "subagent-catalog-diagnostic");
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
}

#[tokio::test]
async fn interrupt_parks_the_child_queue_and_parent_cancellation_does_not_own_accepted_background_work(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let parent = "continuation-owner";
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, parent).await;
    submit(
        &origin,
        parent,
        "background-owner",
        "Start independent background child work.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(
        &request,
        "background",
        "subagent",
        json!({"description":"Independent held child","prompt":"Independent child held request.","run_in_background":true}),
    )
    .await;
    let a = next(&mut calls).await;
    let b = next(&mut calls).await;
    let (parent_call, child_call) = if a.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["tool_call_id"] == "background")
    {
        (a, b)
    } else {
        (b, a)
    };
    let child = wait_child(&origin, parent, "continuable").await;
    let address = json!({"parentSessionId":parent,"childSessionId":child,"mode":"continuable"});
    configure(
        &origin,
        "tool-subagent",
        json!([{"op":"set","path":["provider"],"value":"fork"}]),
    )
    .await;
    configure(
        &origin,
        "subagent-spawn-in-process",
        json!([{"op":"set","path":["providerName"],"value":"renamed-spawn"}]),
    )
    .await;
    let mut queued = address.clone();
    queued["content"] = json!([{"type":"text","text":"Queued before interruption"}]);
    let queued = rpc(&origin, "subagent.prompt", "queued-child-human", queued).await;
    assert_eq!(queued["ok"], true, "{queued}");
    assert_eq!(
        history(&origin, parent, &child, "continuable")
            .await
            .iter()
            .find(|event| event["type"] == "subagent/descriptor")
            .unwrap()["data"]["provider"],
        "spawn"
    );
    let unauthorized = rpc(
        &origin,
        "subagent.interrupt",
        "other-parent",
        json!({"parentSessionId":"different-owner","childSessionId":child,"mode":"continuable"}),
    )
    .await;
    assert_eq!(unauthorized["error"]["code"], "subagent-unauthorized");
    assert!(!child_call.response.is_closed());
    assert_eq!(
        rpc(&origin, "subagent.interrupt", "stop-child", address.clone()).await["value"]
            ["accepted"],
        true
    );
    timeout(WAIT, async {
        loop {
            if child_call.response.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let stopped = timeout(WAIT, async {
        loop {
            let events = history(&origin, parent, &child, "continuable").await;
            if events.iter().any(|event| {
                event["type"] == "turn/end" && event["data"]["reason"]["kind"] == "aborted"
            }) {
                break events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(!stopped.iter().any(|event| event["type"] == "user/message"
        && event["data"]["id"] == queued["value"]["messageId"]));
    released(&origin, &child).await;
    let mut removed = address.clone();
    removed["content"] =
        json!([{"type":"text","text":"A removed provider cannot cold materialize a child"}]);
    assert_eq!(
        rpc(&origin, "subagent.prompt", "removed-cold-provider", removed).await["error"]["code"],
        "subagent-not-resumable"
    );
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    configure(
        &origin,
        "subagent-spawn-in-process",
        json!([{"op":"set","path":["providerName"],"value":"spawn"}]),
    )
    .await;
    configure(
        &origin,
        "tool-subagent",
        json!([{"op":"set","path":["provider"],"value":"spawn"}]),
    )
    .await;
    let mut resumed = address;
    resumed["content"] = json!([{"type":"text","text":"Resume with the parked queue"}]);
    let resumed_receipt = rpc(
        &origin,
        "subagent.prompt",
        "wake-parked-child",
        resumed.clone(),
    )
    .await;
    assert_eq!(resumed_receipt["ok"], true, "{resumed_receipt}");
    assert_eq!(
        rpc(&origin, "subagent.prompt", "wake-parked-child", resumed).await,
        resumed_receipt
    );
    let held = next(&mut calls).await;
    let messages = held.payload["messages"].to_string();
    assert!(
        messages.contains("Queued before interruption"),
        "{}",
        held.payload
    );
    assert!(
        !messages.contains("Resume with the parked queue"),
        "one queued human is claimed per turn: {}",
        held.payload
    );
    let queued_turn = history(&origin, parent, &child, "continuable").await;
    let first_claim = queued_turn
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["id"] == queued["value"]["messageId"]
        })
        .unwrap();
    assert!(!queued_turn
        .iter()
        .any(|event| event["type"] == "user/message"
            && event["data"]["id"] == resumed_receipt["value"]["messageId"]));
    assert_eq!(
        rpc(
            &origin,
            "session.cancel",
            "cancel-background-parent",
            json!({"sessionId":parent})
        )
        .await["ok"],
        true
    );
    idle(&origin, parent).await;
    assert!(parent_call.response.is_closed());
    assert!(!held.response.is_closed());
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    held.answer("The parked queued child turn completed.").await;
    let resumed_held = next(&mut calls).await;
    let messages = resumed_held.payload["messages"].to_string();
    assert!(
        messages.find("Queued before interruption").unwrap()
            < messages.find("Resume with the parked queue").unwrap(),
        "{}",
        resumed_held.payload
    );
    let resumed_turn = history(&origin, parent, &child, "continuable").await;
    let second_claim = resumed_turn
        .iter()
        .find(|event| {
            event["type"] == "user/message"
                && event["data"]["id"] == resumed_receipt["value"]["messageId"]
        })
        .unwrap();
    assert!(first_claim["seq"].as_u64().unwrap() < second_claim["seq"].as_u64().unwrap());
    assert!(resumed_turn.iter().any(|event| event["type"] == "turn/end"
        && event["data"]["reason"]["kind"] == "completed"
        && event["seq"].as_u64().unwrap() > first_claim["seq"].as_u64().unwrap()
        && event["seq"].as_u64().unwrap() < second_claim["seq"].as_u64().unwrap()));
    assert_eq!(
        resumed_turn
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["id"] == resumed_receipt["value"]["messageId"])
            .count(),
        1
    );
    stop(process).await;
    assert!(resumed_held.response.is_closed());
    let (process, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let events = history(&origin, parent, &child, "continuable").await;
    assert_eq!(
        events
            .iter()
            .rev()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "aborted"
    );
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
}
