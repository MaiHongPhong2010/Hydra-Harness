//! Actual subagent settlement retry, agent jobs and child-owned shell completions.

use super::*;

async fn register(origin: &str, work: &Path, parent: &str) {
    let workspace = rpc(
        origin,
        "workspace.create",
        "job-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let opened = rpc(
        origin,
        "session.create",
        "job-parent",
        json!({"sessionId":parent,"workspaceId":workspace["value"]["workspace"]["workspaceId"]}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
}
async fn pair(calls: &mut mpsc::Receiver<ModelCall>, id: &str) -> (ModelCall, ModelCall) {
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
async fn update_models(origin: &str, models: Value) {
    let settings = rpc(origin, "settings.describe", "retry-settings", json!({})).await;
    let namespace = settings["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap();
    let reply=rpc(origin,"settings.mutate","retry-routes",json!({"ns":"llm-pi-ai","expectedRevision":namespace["revision"],"ops":[{"op":"set","path":["providers","fixture","models"],"value":models}]})).await;
    assert_eq!(reply["ok"], true, "{reply}");
}

#[tokio::test]
async fn failed_settlement_admission_keeps_ownership_and_retries_one_stable_notice() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let parent = "settlement-retry-parent";
    fs::write(
        work.path().join("index.html"),
        "<title>Settlement retry</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&["parent", "child"]).await;
    let base = endpoint.strip_suffix("/chat/completions").unwrap();
    let models = json!([{"id":"parent","maxTokens":128},{"id":"child","maxTokens":128}]);
    private_document(&profile.path().join("settings.yaml"),&json!({"llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":base,"models":models}}},"agent-default-model":{"provider":"fixture","model":"parent"},"tool-subagent":{"agentOptions":{"provider":"fixture","model":"child"}}}).to_string());
    let mut command = host_command(profile.path(), work.path(), &endpoint);
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    let (process, origin) = start_command(command).await;
    register(&origin, work.path(), parent).await;
    let mut host = socket(&origin, "events.host").await;
    submit(
        &origin,
        parent,
        "retry-parent-prompt",
        "Delegate a child and retain failed notifications.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(&request,"retry-child","subagent",json!({"description":"Settlement retry child","prompt":"Complete the independent child task.","run_in_background":true})).await;
    let (parent_call, child_call) = pair(&mut calls, "retry-child").await;
    let child = wait_child(&origin, parent, "continuable").await;
    assert_eq!(parent_call.payload["model"], "parent");
    assert_eq!(child_call.payload["model"], "child");
    update_models(&origin, json!([{"id":"child","maxTokens":128}])).await;
    child_call
        .answer("The child finished before notification admission.")
        .await;
    timeout(WAIT, async {
        loop {
            let frame = next_frame(&mut host).await;
            if frame["type"] == "host/agent-error"
                && frame["sessionId"] == child
                && frame["message"] == "Unable to persist the subagent outcome"
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        catalog(&origin, &child).await["parentAvailable"],
        true,
        "failed admission must keep the child activation owned"
    );
    let before = parent_history(&origin, parent).await;
    assert!(!before
        .iter()
        .any(|event| event["data"]["inserted"]
            .as_array()
            .is_some_and(|messages| messages
                .iter()
                .any(|message| message["source"]["kind"] == "subagent-settled"))));
    let child_events = history(&origin, parent, &child, "continuable").await;
    let terminal = child_events
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/end")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let stable = format!("subagent-settlement:{child}:{terminal}");
    update_models(&origin, models).await;
    parent_call
        .answer("The parent completed its current turn.")
        .await;
    let retried = next(&mut calls).await;
    assert!(retried.payload["messages"]
        .to_string()
        .contains("The child finished before notification admission."));
    retried
        .answer("The retained child notification was delivered.")
        .await;
    idle(&origin, parent).await;
    submit(
        &origin,
        parent,
        "retry-again",
        "Confirm that the child notice is not duplicated.",
    )
    .await;
    next(&mut calls)
        .await
        .answer("No duplicate child notification.")
        .await;
    idle(&origin, parent).await;
    let events = parent_history(&origin, parent).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "user/message" && event["data"]["id"] == stable)
            .count(),
        1
    );
    assert_eq!(catalog(&origin, &child).await["parentAvailable"], false);
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
}

#[tokio::test]
async fn one_shot_background_uses_real_owned_jobs_for_output_kill_and_shutdown() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let parent = "agent-job-parent";
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tool-subagent-fork":{"backgroundMode":"one-shot"}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, parent).await;
    submit(
        &origin,
        parent,
        "agent-job-request",
        "Run actual one-shot children through Jobs.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(&request,"agent-job-start","subagent_fork",json!({"description":"Return actual job output","prompt":"Produce actual child job output.","run_in_background":true})).await;
    let (parent_call, child_call) = pair(&mut calls, "agent-job-start").await;
    let started = result(&parent_call, "agent-job-start").to_owned();
    let job = started
        .strip_prefix("started background subagent job ")
        .unwrap()
        .to_owned();
    assert!(job.starts_with("job-"));
    let child = wait_child(&origin, parent, "one-shot").await;
    assert_ne!(child, job);
    invoke(
        &parent_call,
        "agent-job-output",
        "job_output",
        json!({"job_id":job,"wait":true,"timeout_ms":10000}),
    )
    .await;
    child_call.answer("Actual child job output.").await;
    let returned = next(&mut calls).await;
    let output = result(&returned, "agent-job-output").to_owned();
    assert!(
        output.contains("Actual child job output.") && output.contains("status: completed"),
        "{output}"
    );
    let opened = rpc(
        &origin,
        "session.create",
        "job-outsider",
        json!({"sessionId":"job-outsider","cwd":work.path()}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
    submit(
        &origin,
        "job-outsider",
        "steal-job",
        "Attempt another parent's job output.",
    )
    .await;
    let outsider = next(&mut calls).await;
    invoke(
        &outsider,
        "foreign-agent-job",
        "job_output",
        json!({"job_id":job}),
    )
    .await;
    let refused = next(&mut calls).await;
    assert!(result(&refused, "foreign-agent-job").contains("unknown background job"));
    refused.answer("The job belongs to its own parent.").await;
    idle(&origin, "job-outsider").await;
    invoke(&returned,"agent-job-held","subagent_fork",json!({"description":"Cancel actual held child","prompt":"Hold this actual child job request.","run_in_background":true})).await;
    let (held_parent, held_child) = pair(&mut calls, "agent-job-held").await;
    let held_start = result(&held_parent, "agent-job-held").to_owned();
    let held_job = held_start
        .strip_prefix("started background subagent job ")
        .unwrap()
        .to_owned();
    invoke(
        &held_parent,
        "kill-agent-job",
        "job_kill",
        json!({"job_id":held_job}),
    )
    .await;
    let killed = next(&mut calls).await;
    let kill_text = result(&killed, "kill-agent-job").to_owned();
    assert!(kill_text.contains("requested cancellation"), "{kill_text}");
    invoke(
        &killed,
        "drain-agent-job",
        "job_output",
        json!({"job_id":held_job,"wait":true,"timeout_ms":10000}),
    )
    .await;
    let drained = next(&mut calls).await;
    let drained_text = result(&drained, "drain-agent-job").to_owned();
    assert!(drained_text.contains("status: killed"), "{drained_text}");
    assert!(held_child.response.is_closed());
    invoke(&drained,"shutdown-agent-job","subagent_fork",json!({"description":"Shutdown actual child job","prompt":"Remain held until Host shutdown.","run_in_background":true})).await;
    let (shutdown_parent, shutdown_child) = pair(&mut calls, "shutdown-agent-job").await;
    assert!(result(&shutdown_parent, "shutdown-agent-job")
        .starts_with("started background subagent job job-"));
    stop(process).await;
    assert!(shutdown_child.response.is_closed());
    let mut actual = json!({"start":started,"output":output,"secondStart":held_start,"kill":kill_text,"drained":drained_text});
    normalize(
        &mut actual,
        &[(job, "$JOB".into()), (held_job, "$CANCELLED_JOB".into())],
    );
    let actual = format!("{}\n", serde_json::to_string_pretty(&actual).unwrap());
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-subagent-jobs.json");
    assert_eq!(
        actual,
        fs::read_to_string(golden).unwrap(),
        "actual native subagent jobs transcript:\n{actual}"
    );
}

fn shell_program() -> (&'static str, PathBuf, &'static str) {
    #[cfg(windows)]
    {
        let path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .map(|path| path.join("pwsh.exe"))
            .chain(
                std::env::var_os("ProgramFiles")
                    .map(|path| PathBuf::from(path).join("PowerShell/7/pwsh.exe")),
            )
            .find(|path| path.is_file())
            .unwrap();
        ("pwsh",path,"while (-not [IO.File]::Exists((Join-Path (Get-Location) 'release-child-job'))) { Start-Sleep -Milliseconds 10 }; [Console]::Write('child shell job completed')")
    }
    #[cfg(not(windows))]
    {
        ("bash",PathBuf::from("/bin/bash"),"while [ ! -e release-child-job ]; do /bin/sleep 0.01; done; printf 'child shell job completed'")
    }
}

#[tokio::test]
async fn child_owned_background_shell_completion_wakes_the_actual_child_before_settlement() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let parent = "child-shell-owner";
    let (name, program, command) = shell_program();
    let mut settings = json!({"permission":{"defaultPreset":"danger-full-access"},"shell":{}});
    settings["shell"][if cfg!(windows) {
        "pwshPath"
    } else {
        "bashPath"
    }] = json!(program);
    private_document(&profile.path().join("settings.yaml"), &settings.to_string());
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start(profile.path(), work.path(), &endpoint, parent).await;
    submit(
        &origin,
        parent,
        "child-shell-parent",
        "Delegate a child with actual background shell work.",
    )
    .await;
    let request = next(&mut calls).await;
    invoke(&request,"child-shell-start","subagent",json!({"description":"Own actual shell completion","prompt":"Run and await your own background shell job.","run_in_background":true})).await;
    let (parent_call, child_call) = pair(&mut calls, "child-shell-start").await;
    let child = wait_child(&origin, parent, "continuable").await;
    invoke(&child_call,"child-shell-job",name,json!({"command":command,"description":"Wait for the owned completion gate","run_in_background":true})).await;
    let started = next(&mut calls).await;
    assert!(result(&started, "child-shell-job").starts_with("started background job job-"));
    started
        .answer("The child shell job is still running.")
        .await;
    timeout(WAIT, async {
        loop {
            let events = history(&origin, parent, &child, "continuable").await;
            if events.iter().any(|event| event["type"] == "turn/end") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(catalog(&origin, &child).await["parentAvailable"], true);
    assert!(!parent_history(&origin, parent)
        .await
        .iter()
        .any(|event| event["data"]["inserted"]
            .as_array()
            .is_some_and(|messages| messages
                .iter()
                .any(|message| message["source"]["kind"] == "subagent-settled"))));
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    fs::write(work.path().join("release-child-job"), "release").unwrap();
    let completed = next(&mut calls).await;
    assert!(completed.payload["messages"]
        .to_string()
        .contains("child shell job completed"));
    let events = history(&origin, parent, &child, "continuable").await;
    assert!(events.iter().any(|event| event["type"] == "user/message"
        && event["data"]["source"]["kind"] == "plugin"
        && event["data"]["source"]["plugin"] == "tool-jobs"));
    completed
        .answer("The actual child shell job completed and was checked.")
        .await;
    timeout(WAIT, async {
        loop {
            let events = parent_history(&origin, parent).await;
            if events.iter().any(|event| {
                event["data"]["inserted"]
                    .as_array()
                    .is_some_and(|messages| {
                        messages
                            .iter()
                            .any(|message| message["source"]["kind"] == "subagent-settled")
                    })
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    parent_call.answer("Read the finished child result.").await;
    let notice = next(&mut calls).await;
    assert!(notice.payload["messages"]
        .to_string()
        .contains("The actual child shell job completed and was checked."));
    notice
        .answer("The parent received the verified child shell result.")
        .await;
    idle(&origin, parent).await;
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(process).await;
}
