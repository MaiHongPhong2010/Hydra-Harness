//! Exercise immutable edits, replayable admissions, and independent fork checkouts through HTTP.

use super::*;

async fn open(
    profile: &Path,
    work: &Path,
) -> (
    Child,
    String,
    String,
    Value,
    mpsc::Receiver<ModelCall>,
    String,
) {
    fs::write(work.join("index.html"), "<title>Session versions</title>").unwrap();
    let (endpoint, calls) = start_model().await;
    let (child, origin) = start_host(profile, work, &endpoint).await;
    let registered = rpc(
        &origin,
        "workspace.create",
        "versions-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let workspace = registered["value"]["workspace"]["workspaceId"].clone();
    let created = rpc(
        &origin,
        "session.create",
        "versions-create",
        json!({"workspaceId":workspace,"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    (
        child,
        origin,
        created["value"]["sessionId"].as_str().unwrap().into(),
        workspace,
        calls,
        endpoint,
    )
}

async fn history(origin: &str, id: &str) -> Value {
    let response = rpc(
        origin,
        "session.history",
        "versions-history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response
}

async fn idle(origin: &str, id: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let listing = rpc(origin, "session.list", "versions-list", json!({})).await;
            if listing["value"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["sessionId"] == id && item["running"] == false)
            {
                return history_events(&history(origin, id).await);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn submit(origin: &str, id: &str, text: &str) {
    let response = rpc(
        origin,
        "session.prompt",
        &format!("human-{}", uuid::Uuid::new_v4()),
        prompt(id, text),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn humans(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .map(|event| {
            event["data"]["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .collect()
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

fn snapshot(value: Value) {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-session-versions.json");
    let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        value,
        expected,
        "actual native session versions transcript:\n{}",
        serde_json::to_string_pretty(&value).unwrap()
    );
}

#[tokio::test]
async fn immutable_prompt_revisions_coalesce_survive_restart_and_reference_old_paths() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, id, workspace, mut calls, endpoint) =
        open(profile.path(), work.path()).await;
    submit(&origin, &id, "original question").await;
    next(&mut calls).await.answer("original answer").await;
    let first = idle(&origin, &id).await;
    let message = first
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    let payload = json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"same revision key / with spaces",
        "edit":{"messageSeq":message,"text":"edited question"}});
    let (a, b) = tokio::join!(
        rpc(&origin, "session.revise", "revision-a", payload.clone()),
        rpc(&origin, "session.revise", "revision-b", payload.clone())
    );
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a, b, "same durable admission across overlapping requests");
    let version = a["value"]["revision"]["versionId"].clone();
    assert_eq!(a["value"]["sessionId"], id);
    let revised = next(&mut calls).await;
    assert!(revised.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "user" && message["content"] == "edited question"));
    assert!(!revised.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["content"] == "original answer"
            || message["content"] == "original question"));
    revised.answer("revised answer").await;
    let revised = idle(&origin, &id).await;
    assert_eq!(humans(&revised), ["edited question"]);
    let durable = raw(profile.path(), &id);
    assert!(durable
        .iter()
        .any(|event| event["type"] == "assistant/message"
            && event["data"]["message"]["content"][0]["text"] == "original answer"));
    assert_eq!(
        durable
            .iter()
            .filter(|event| event["type"] == "session/revision")
            .count(),
        1
    );
    let conflict=rpc(&origin,"session.revise","revision-conflict",json!({"sessionId":id,"workspaceId":workspace,
        "idempotencyKey":"same revision key / with spaces","edit":{"messageSeq":message,"text":"different edit"}})).await;
    assert_eq!(conflict["error"]["code"], "fork-unavailable");
    let selected = rpc(
        &origin,
        "session.selectVersion",
        "original-view",
        json!({"sessionId":id,"versionId":"original","mode":"view"}),
    )
    .await;
    assert_eq!(selected["ok"], true, "{selected}");
    let original = history_events(&history(&origin, &id).await);
    assert_eq!(humans(&original), ["original question"]);
    let referenced = rpc(
        &origin,
        "session.selectVersion",
        "edited-reference",
        json!({"sessionId":id,"versionId":version,"mode":"reference"}),
    )
    .await;
    assert_eq!(referenced["ok"], true, "{referenced}");
    submit(&origin, &id, "continue original").await;
    let continued = next(&mut calls).await;
    let reference = continued.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find(|text| text.starts_with("Referenced session version "))
        .unwrap()
        .to_owned();
    assert!(reference.contains("edited question") && reference.contains("revised answer"));
    assert!(reference.ends_with("Next offset: end"));
    continued.answer("original continued").await;
    idle(&origin, &id).await;
    assert_eq!(
        history(&origin, &id).await["value"]["versionId"],
        "original"
    );
    let restored = rpc(
        &origin,
        "session.selectVersion",
        "edited-view",
        json!({"sessionId":id,"versionId":version,"mode":"view"}),
    )
    .await;
    assert_eq!(restored["ok"], true, "{restored}");
    stop(child).await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let replay = rpc(&origin, "session.revise", "revision-restart", payload).await;
    assert_eq!(
        replay, a,
        "completed generation is not duplicated after restart"
    );
    assert!(timeout(Duration::from_millis(50), calls.recv())
        .await
        .is_err());
    let listing = rpc(
        &origin,
        "session.list",
        "restored-version-catalog",
        json!({}),
    )
    .await;
    let summary = listing["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == id)
        .unwrap();
    assert_eq!(summary["versionState"]["current"], version);
    assert_eq!(
        summary["versionState"]["versions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    snapshot(
        json!({"revisedHumans":humans(&revised),"originalHumans":humans(&original),
        "sameSession":a["value"]["sessionId"]==id,"attempt":a["value"]["revision"]["attempt"],
        "durableRevisionCount":durable.iter().filter(|event|event["type"]=="session/revision").count(),
        "originalAnswerPreserved":true,"referenceContainsBothEditedMessages":true,"restartReceiptEqual":replay==a,
        "restoredVersionCount":summary["versionState"]["versions"].as_array().unwrap().len()}),
    );
    stop(child).await;
}

#[tokio::test]
async fn revisions_drain_active_generation_and_retry_only_failed_attempts() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, id, workspace, mut calls, endpoint) =
        open(profile.path(), work.path()).await;
    submit(&origin, &id, "active original").await;
    let old = next(&mut calls).await;
    let recorded = history_events(&history(&origin, &id).await);
    let message = recorded
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    let accepted = rpc(
        &origin,
        "session.revise",
        "revise-active",
        json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"interrupt-key",
        "edit":{"messageSeq":message,"text":"replacement after cancellation"}}),
    )
    .await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    timeout(WAIT, async {
        while !old.response.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(old);
    let failed = next(&mut calls).await;
    assert!(failed.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "user"
            && message["content"] == "replacement after cancellation"));
    drop(failed);
    let recorded = idle(&origin, &id).await;
    assert_eq!(
        recorded
            .iter()
            .rev()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "error"
    );
    let retry_payload =
        json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"retry-key"});
    let retry = rpc(
        &origin,
        "session.revise",
        "retry-failed",
        retry_payload.clone(),
    )
    .await;
    assert_eq!(retry["ok"], true, "{retry}");
    assert_eq!(retry["value"]["revision"]["attempt"], 2);
    assert_eq!(
        retry["value"]["revision"]["createdAt"],
        accepted["value"]["revision"]["createdAt"]
    );
    assert_eq!(
        retry["value"]["revision"]["admission"]["messageId"],
        accepted["value"]["revision"]["admission"]["messageId"]
    );
    next(&mut calls).await.answer("successful retry").await;
    idle(&origin, &id).await;
    let not_failed = rpc(
        &origin,
        "session.revise",
        "retry-success-refused",
        json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"third-key"}),
    )
    .await;
    assert_eq!(not_failed["error"]["code"], "fork-unavailable");
    stop(child).await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let replay = rpc(&origin, "session.revise", "retry-replay", retry_payload).await;
    assert_eq!(replay, retry);
    assert!(timeout(Duration::from_millis(50), calls.recv())
        .await
        .is_err());
    stop(child).await;
}

#[tokio::test]
async fn forks_respect_completed_boundaries_and_never_mutate_the_source_transcript() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, id, workspace, mut calls, _) = open(profile.path(), work.path()).await;
    let unavailable = rpc(
        &origin,
        "session.fork",
        "no-turn-yet",
        json!({"sessionId":id}),
    )
    .await;
    assert_eq!(unavailable["error"]["code"], "fork-unavailable");
    submit(&origin, &id, "first turn").await;
    next(&mut calls).await.answer("completed first").await;
    idle(&origin, &id).await;
    submit(&origin, &id, "second turn held").await;
    let held = next(&mut calls).await;
    let events = history_events(&history(&origin, &id).await);
    let opening = events
        .iter()
        .rev()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    let anchored = rpc(
        &origin,
        "session.fork",
        "open-anchor",
        json!({"sessionId":id,"atSeq":opening}),
    )
    .await;
    assert_eq!(anchored["error"]["code"], "fork-unavailable");
    let before = fs::read(transcript_path(profile.path(), &id)).unwrap();
    let forked = rpc(
        &origin,
        "session.fork",
        "last-complete",
        json!({"sessionId":id}),
    )
    .await;
    assert_eq!(forked["ok"], true, "{forked}");
    let fork = forked["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        fs::read(transcript_path(profile.path(), &id)).unwrap(),
        before
    );
    assert_eq!(
        humans(&history_events(&history(&origin, fork).await)),
        ["first turn"]
    );
    let header = zstd::stream::decode_all(
        fs::read(transcript_path(profile.path(), fork))
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    let header: Value =
        serde_json::from_slice(header.split(|byte| *byte == b'\n').next().unwrap()).unwrap();
    assert_eq!(header["parentSession"], id);
    assert!(header.get("origin").is_none());
    assert_eq!(header["agentPreset"], "standard");
    let before_turn = rpc(
        &origin,
        "session.fork",
        "before-active-turn",
        json!({"sessionId":id,"beforeSeq":opening}),
    )
    .await;
    assert_eq!(before_turn["ok"], true, "{before_turn}");
    assert_eq!(before_turn["value"]["revision"]["turn"], 2);
    let registered = rpc(&origin, "workspace.list", "fork-workspace", json!({})).await;
    let members = &registered["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["workspaceId"] == workspace)
        .unwrap()["sessionIds"];
    assert!(members
        .as_array()
        .unwrap()
        .iter()
        .any(|member| member == fork));
    held.answer("second completed").await;
    idle(&origin, &id).await;
    stop(child).await;
}

#[tokio::test]
async fn explicit_worktree_forks_reject_nonrepositories_missing_sources_and_invalid_choices_without_children(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, id, workspace, mut calls, _) = open(profile.path(), work.path()).await;
    submit(&origin, &id, "complete the nonrepository source").await;
    next(&mut calls).await.answer("source complete").await;
    idle(&origin, &id).await;
    let source_log = fs::read(transcript_path(profile.path(), &id)).unwrap();
    let before = rpc(&origin, "session.list", "worktree-before", json!({})).await;
    let before_workspaces = rpc(
        &origin,
        "workspace.list",
        "worktree-workspaces-before",
        json!({}),
    )
    .await;
    let refused = rpc(
        &origin,
        "session.fork",
        "worktree-required",
        json!({"sessionId":id,"worktree":true}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "fork-unavailable", "{refused}");
    assert!(refused["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Git repository"));
    let missing = rpc(
        &origin,
        "session.fork",
        "worktree-missing",
        json!({"sessionId":"absent-fork-source","worktree":true}),
    )
    .await;
    assert_eq!(missing["ok"], false, "{missing}");
    for choice in [Value::Null, json!("true"), json!(1)] {
        let invalid = rpc(
            &origin,
            "session.fork",
            "worktree-invalid",
            json!({"sessionId":id,"worktree":choice}),
        )
        .await;
        assert_eq!(invalid["error"]["code"], "bad-request", "{invalid}");
        assert!(invalid["error"]["message"]
            .as_str()
            .unwrap()
            .contains("boolean"));
    }
    assert_eq!(
        rpc(&origin, "session.list", "worktree-after", json!({})).await,
        before
    );
    assert_eq!(
        rpc(
            &origin,
            "workspace.list",
            "worktree-workspaces-after",
            json!({})
        )
        .await,
        before_workspaces
    );
    assert!(!profile.path().join("worktrees").exists());
    assert_eq!(
        fs::read(transcript_path(profile.path(), &id)).unwrap(),
        source_log
    );
    let forked = rpc(
        &origin,
        "session.fork",
        "current-workspace",
        json!({"sessionId":id,"worktree":false}),
    )
    .await;
    assert_eq!(forked["ok"], true, "{forked}");
    let fork = forked["value"]["sessionId"].as_str().unwrap();
    let listing = rpc(&origin, "session.list", "current-workspace-list", json!({})).await;
    let item = listing["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == fork)
        .unwrap();
    assert_eq!(
        Path::new(item["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        work.path().canonicalize().unwrap()
    );
    let listing = rpc(
        &origin,
        "workspace.list",
        "current-workspace-members",
        json!({}),
    )
    .await;
    let owner = listing["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["workspaceId"] == workspace)
        .unwrap();
    assert!(owner["sessionIds"]
        .as_array()
        .unwrap()
        .contains(&json!(fork)));
    assert!(!profile.path().join("worktrees").exists());
    assert_eq!(
        fs::read(transcript_path(profile.path(), &id)).unwrap(),
        source_log
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

fn git_executable() -> PathBuf {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join(name))
        .find(|path| path.is_file())
        .expect("Git is installed for native fork fixtures")
}

fn shell_executable() -> PathBuf {
    #[cfg(windows)]
    let candidates = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .filter(|path| path.is_absolute())
        .map(|path| path.join("pwsh.exe"))
        .chain(
            std::env::var_os("ProgramFiles")
                .map(|path| PathBuf::from(path).join("PowerShell/7/pwsh.exe")),
        )
        .collect::<Vec<_>>();
    #[cfg(not(windows))]
    let candidates = vec![PathBuf::from("/bin/bash"), PathBuf::from("/usr/bin/bash")];
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .expect("The native platform shell is installed")
        .canonicalize()
        .unwrap()
}

async fn git(executable: &Path, cwd: &Path, args: &[&str]) {
    let _ = git_output(executable, cwd, args).await;
}

async fn git_output(executable: &Path, cwd: &Path, args: &[&str]) -> Vec<u8> {
    let mut command = Command::new(executable);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    let result = timeout(
        WAIT,
        command
            .current_dir(cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        result.status.success(),
        "Git fixture setup failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

#[tokio::test]
async fn repository_forks_copy_dirty_files_and_bind_file_shell_and_review_to_the_child_checkout() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let git_path = git_executable();
    git(&git_path, repo.path(), &["init", "-b", "main"]).await;
    for (key, value) in [
        ("user.name", "Hydra fixture"),
        ("user.email", "hydra@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
    ] {
        git(&git_path, repo.path(), &["config", "--local", key, value]).await;
    }
    fs::write(repo.path().join("tracked.txt"), "base\n").unwrap();
    fs::write(
        repo.path().join(".gitattributes"),
        "tracked.txt filter=fixture\n",
    )
    .unwrap();
    git(&git_path, repo.path(), &["add", "."]).await;
    git(&git_path, repo.path(), &["commit", "-m", "Initial fixture"]).await;
    git(
        &git_path,
        repo.path(),
        &[
            "config",
            "--local",
            "filter.fixture.smudge",
            "hydra-forbidden-filter",
        ],
    )
    .await;
    git(
        &git_path,
        repo.path(),
        &["config", "--local", "filter.fixture.required", "true"],
    )
    .await;
    let sentinel = repo.path().join("HOOK_MUST_NOT_RUN");
    let hook = repo.path().join(".git/hooks/post-checkout");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nprintf invoked > '{}'\n",
            sentinel
                .to_string_lossy()
                .replace('\\', "/")
                .replace('\'', "'\\''")
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(repo.path().join("tracked.txt"), "dirty tracked\n").unwrap();
    fs::create_dir(repo.path().join("new folder")).unwrap();
    fs::write(
        repo.path().join("new folder/new data.bin"),
        [0_u8, 1, 2, 255],
    )
    .unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native repository forks</title>",
    )
    .unwrap();
    let mut config = json!({"permission":{"defaultPreset":"danger-full-access"},"shell":{}});
    config["shell"][if cfg!(windows) {
        "pwshPath"
    } else {
        "bashPath"
    }] = json!(shell_executable());
    private_document(&profile.path().join("settings.yaml"), &config.to_string());
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    let mut search = vec![git_path.parent().unwrap().to_path_buf()];
    if let Some(root) = std::env::var_os("SystemRoot") {
        search.push(PathBuf::from(root).join("System32"));
    }
    command.env("PATH", std::env::join_paths(search).unwrap());
    let (child, origin) = start_command(command).await;
    let registered = rpc(
        &origin,
        "workspace.create",
        "fork-git-register",
        json!({"path":repo.path()}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let source_workspace = registered["value"]["workspace"]["workspaceId"].clone();
    let created = rpc(
        &origin,
        "session.create",
        "fork-git-create",
        json!({"workspaceId":source_workspace,"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let source = created["value"]["sessionId"].as_str().unwrap();
    submit(&origin, source, "seed for separate checkout").await;
    next(&mut calls).await.answer("source completed").await;
    idle(&origin, source).await;
    let source_log = fs::read(transcript_path(profile.path(), source)).unwrap();
    let forked = rpc(
        &origin,
        "session.fork",
        "fork-git",
        json!({"sessionId":source}),
    )
    .await;
    assert_eq!(forked["ok"], true, "{forked}");
    let fork = forked["value"]["sessionId"].as_str().unwrap();
    let listing = rpc(&origin, "session.list", "fork-git-list", json!({})).await;
    let item = listing["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == fork)
        .unwrap();
    let cwd = PathBuf::from(item["cwd"].as_str().unwrap());
    assert_ne!(
        cwd.canonicalize().unwrap(),
        repo.path().canonicalize().unwrap()
    );
    assert!(cwd
        .canonicalize()
        .unwrap()
        .starts_with(profile.path().join("worktrees").canonicalize().unwrap()));
    assert_eq!(
        fs::read(cwd.join("tracked.txt")).unwrap(),
        b"dirty tracked\n"
    );
    assert_eq!(
        fs::read(cwd.join("new folder/new data.bin")).unwrap(),
        [0_u8, 1, 2, 255]
    );
    assert!(!sentinel.exists(), "repository hooks are disabled");
    assert_eq!(
        fs::read(transcript_path(profile.path(), source)).unwrap(),
        source_log
    );
    let workspaces = rpc(&origin, "workspace.list", "fork-git-workspaces", json!({})).await;
    let child_workspace = workspaces["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|workspace| {
            workspace["sessionIds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id == fork)
        })
        .unwrap();
    assert_ne!(child_workspace["workspaceId"], source_workspace);
    assert_eq!(
        Path::new(child_workspace["path"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        cwd.canonicalize().unwrap()
    );
    let (required, shared) = tokio::join!(
        rpc(
            &origin,
            "session.fork",
            "fork-explicit-worktree",
            json!({"sessionId":source,"worktree":true})
        ),
        rpc(
            &origin,
            "session.fork",
            "fork-explicit-current",
            json!({"sessionId":source,"worktree":false})
        )
    );
    assert_eq!(required["ok"], true, "{required}");
    assert_eq!(shared["ok"], true, "{shared}");
    let required_id = required["value"]["sessionId"].as_str().unwrap();
    let shared_id = shared["value"]["sessionId"].as_str().unwrap();
    assert_ne!(required_id, shared_id);
    let listing = rpc(&origin, "session.list", "fork-explicit-list", json!({})).await;
    let items = listing["value"]["items"].as_array().unwrap();
    let required_cwd = PathBuf::from(
        items
            .iter()
            .find(|item| item["sessionId"] == required_id)
            .unwrap()["cwd"]
            .as_str()
            .unwrap(),
    );
    let shared_cwd = PathBuf::from(
        items
            .iter()
            .find(|item| item["sessionId"] == shared_id)
            .unwrap()["cwd"]
            .as_str()
            .unwrap(),
    );
    assert_ne!(
        required_cwd.canonicalize().unwrap(),
        repo.path().canonicalize().unwrap()
    );
    assert_ne!(
        required_cwd.canonicalize().unwrap(),
        cwd.canonicalize().unwrap()
    );
    assert!(
        required_cwd.join(".git").is_file(),
        "the required checkout is a real Git worktree"
    );
    let common = git_output(&git_path, &required_cwd, &["rev-parse", "--git-common-dir"]).await;
    let common = PathBuf::from(std::str::from_utf8(&common).unwrap().trim());
    let common = if common.is_absolute() {
        common
    } else {
        required_cwd.join(common)
    };
    assert_eq!(
        common.canonicalize().unwrap(),
        repo.path().join(".git").canonicalize().unwrap()
    );
    assert_eq!(
        fs::read(required_cwd.join("tracked.txt")).unwrap(),
        b"dirty tracked\n"
    );
    assert_eq!(
        fs::read(required_cwd.join("new folder/new data.bin")).unwrap(),
        [0_u8, 1, 2, 255]
    );
    assert!(
        !sentinel.exists(),
        "explicit worktrees also disable repository hooks"
    );
    assert_eq!(
        shared_cwd.canonicalize().unwrap(),
        repo.path().canonicalize().unwrap()
    );
    assert!(!profile.path().join("worktrees").join(shared_id).exists());
    let listing = rpc(
        &origin,
        "workspace.list",
        "fork-explicit-workspaces",
        json!({}),
    )
    .await;
    let workspaces = listing["value"]["items"].as_array().unwrap();
    let required_workspace = workspaces
        .iter()
        .find(|item| {
            item["sessionIds"]
                .as_array()
                .unwrap()
                .contains(&json!(required_id))
        })
        .unwrap();
    let shared_workspace = workspaces
        .iter()
        .find(|item| {
            item["sessionIds"]
                .as_array()
                .unwrap()
                .contains(&json!(shared_id))
        })
        .unwrap();
    assert_ne!(required_workspace["workspaceId"], source_workspace);
    assert_eq!(shared_workspace["workspaceId"], source_workspace);
    let observed = json!({
        "absentCreatesDistinctCheckout":cwd.canonicalize().unwrap()!=repo.path().canonicalize().unwrap(),
        "trueCreatesRealWorktree":required_cwd.join(".git").is_file(),
        "trueSharesRepositoryObjects":common.canonicalize().unwrap()==repo.path().join(".git").canonicalize().unwrap(),
        "trueCopiesDirtyFiles":fs::read(required_cwd.join("tracked.txt")).unwrap()==b"dirty tracked\n",
        "trueCreatesSeparateWorkspace":required_workspace["workspaceId"]!=source_workspace,
        "falseKeepsSourceCwd":shared_cwd.canonicalize().unwrap()==repo.path().canonicalize().unwrap(),
        "falseKeepsSourceWorkspace":shared_workspace["workspaceId"]==source_workspace,
        "falseCreatesNoManagedCheckout":!profile.path().join("worktrees").join(shared_id).exists()
    });
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-session-fork-worktrees.json"
    ))
    .unwrap();
    assert_eq!(
        observed, expected,
        "Actual explicit fork worktree choices: {observed:#}"
    );
    submit(&origin, fork, "write and report this checkout").await;
    let call = next(&mut calls).await;
    let shell = if cfg!(windows) { "pwsh" } else { "bash" };
    let args = [
        (
            "write",
            json!({"file_path":"fork-only.txt","content":"child only\n"}),
        ),
        (
            shell,
            json!({"command":if cfg!(windows){"(Get-Location).Path"}else{"pwd"},"description":"Read the fork checkout"}),
        ),
    ];
    let tools = args
        .iter()
        .enumerate()
        .map(|(index, (name, args))| {
            json!({"index":index,"id":format!("fork-tool-{index}"),
        "function":{"name":name,"arguments":args.to_string()}})
        })
        .collect::<Vec<_>>();
    call.event(json!({"choices":[{"delta":{"tool_calls":tools},"finish_reason":"tool_calls"}]}))
        .await;
    call.send("data: [DONE]\n\n").await;
    drop(call);
    let after = next(&mut calls).await;
    assert_eq!(
        fs::read(cwd.join("fork-only.txt")).unwrap(),
        b"child only\n"
    );
    assert!(!repo.path().join("fork-only.txt").exists());
    assert!(
        after.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["content"].as_str())
            .any(|text| text.contains(fork)),
        "shell reports the child checkout: {}",
        after.payload
    );
    after.answer("child checkout verified").await;
    idle(&origin, fork).await;
    let review = rpc(
        &origin,
        "review.workspace",
        "fork-git-review",
        json!({"sessionId":fork,"mode":"uncommitted"}),
    )
    .await;
    assert_eq!(review["ok"], true, "{review}");
    for key in ["workspace", "repository"] {
        assert_eq!(
            Path::new(review["value"][key].as_str().unwrap())
                .canonicalize()
                .unwrap(),
            cwd.canonicalize().unwrap(),
            "Review {key} must resolve the actual child checkout"
        );
    }
    assert!(
        review["value"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "fork-only.txt"
                && file["patch"]
                    .as_str()
                    .is_some_and(|patch| patch.contains("+child only"))),
        "{review}"
    );
    assert_eq!(
        fs::read(repo.path().join("tracked.txt")).unwrap(),
        b"dirty tracked\n"
    );
    assert_eq!(
        fs::read(transcript_path(profile.path(), source)).unwrap(),
        source_log
    );
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let before = rpc(
        &origin,
        "session.list",
        "fork-without-git-before",
        json!({}),
    )
    .await;
    let before_workspaces = rpc(
        &origin,
        "workspace.list",
        "fork-without-git-workspaces",
        json!({}),
    )
    .await;
    let checkout_count = fs::read_dir(profile.path().join("worktrees"))
        .unwrap()
        .count();
    let failed = rpc(
        &origin,
        "session.fork",
        "fork-without-git-required",
        json!({"sessionId":source,"worktree":true}),
    )
    .await;
    assert_eq!(failed["error"]["code"], "fork-unavailable", "{failed}");
    assert!(failed["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Git is required"));
    assert_eq!(
        rpc(&origin, "session.list", "fork-without-git-after", json!({})).await,
        before
    );
    assert_eq!(
        rpc(
            &origin,
            "workspace.list",
            "fork-without-git-workspaces-after",
            json!({})
        )
        .await,
        before_workspaces
    );
    assert_eq!(
        fs::read_dir(profile.path().join("worktrees"))
            .unwrap()
            .count(),
        checkout_count
    );
    assert_eq!(
        fs::read(transcript_path(profile.path(), source)).unwrap(),
        source_log
    );
    let shared = rpc(
        &origin,
        "session.fork",
        "fork-without-git-current",
        json!({"sessionId":source,"worktree":false}),
    )
    .await;
    assert_eq!(shared["ok"], true, "{shared}");
    let listing = rpc(&origin, "session.list", "fork-without-git-list", json!({})).await;
    let item = listing["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == shared["value"]["sessionId"])
        .unwrap();
    assert_eq!(
        Path::new(item["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        repo.path().canonicalize().unwrap()
    );
    assert_eq!(
        fs::read_dir(profile.path().join("worktrees"))
            .unwrap()
            .count(),
        checkout_count
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn prompt_edits_retain_image_bytes_and_reject_missing_or_forged_attachments_before_commit() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, id, workspace, mut calls, _) = open(profile.path(), work.path()).await;
    let submitted=rpc(&origin,"session.prompt","image-original",json!({"sessionId":id,"mode":"queue","content":[
        {"type":"image","mediaType":"image/png","data":PNG,"name":"retained.png"},{"type":"text","text":"original image prompt"}
    ]})).await;
    assert_eq!(submitted["ok"], true, "{submitted}");
    let first = next(&mut calls).await;
    let image = first.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_array())
        .last()
        .unwrap()
        .iter()
        .find(|part| part["type"] == "image_url")
        .unwrap()
        .clone();
    first.answer("original image answer").await;
    let recorded = idle(&origin, &id).await;
    let user = recorded
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap();
    let attachment = user["data"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["type"] == "image")
        .unwrap()
        .clone();
    let edited = rpc(
        &origin,
        "session.revise",
        "image-empty-text",
        json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"image-preserved",
        "edit":{"messageSeq":user["seq"],"text":""}}),
    )
    .await;
    assert_eq!(edited["ok"], true, "{edited}");
    let second = next(&mut calls).await;
    assert!(second.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_array())
        .last()
        .unwrap()
        .contains(&image));
    second.answer("image retained after empty text edit").await;
    let recorded = idle(&origin, &id).await;
    let user = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap();
    assert_eq!(user["data"]["content"][0], attachment);
    assert_eq!(user["data"]["content"][1], json!({"type":"text","text":""}));
    let forged = rpc(
        &origin,
        "session.revise",
        "forged-edit-attachment",
        json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"forged-image",
        "edit":{"messageSeq":user["seq"],"text":"new","attachments":[]}}),
    )
    .await;
    assert_eq!(forged["error"]["code"], "bad-request");
    let digest = attachment["attachment"]["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    assert_eq!(digest.len(), 64);
    let blob = profile
        .path()
        .join("attachments/v1/objects")
        .join(&digest[..2])
        .join(digest);
    let retained = blob.with_extension("fixture-backup");
    allow_fixture_image_mutation(&blob);
    fs::rename(&blob, &retained).unwrap();
    let bytes = fs::read(transcript_path(profile.path(), &id)).unwrap();
    let payload = json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"missing-image-key",
        "edit":{"messageSeq":user["seq"],"text":"retry after image restored"}});
    let missing = rpc(&origin, "session.revise", "missing-image", payload.clone()).await;
    assert_eq!(missing["error"]["code"], "fork-unavailable", "{missing}");
    assert_eq!(
        fs::read(transcript_path(profile.path(), &id)).unwrap(),
        bytes
    );
    assert!(timeout(Duration::from_millis(50), calls.recv())
        .await
        .is_err());
    fs::rename(retained, blob).unwrap();
    let restored = rpc(&origin, "session.revise", "restored-image", payload).await;
    assert_eq!(
        restored["ok"], true,
        "a failed preflight does not consume the identity: {restored}"
    );
    let third = next(&mut calls).await;
    assert!(third.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_array())
        .last()
        .unwrap()
        .contains(&image));
    third.answer("restored image revision").await;
    idle(&origin, &id).await;
    stop(child).await;
}

#[tokio::test]
async fn before_first_turn_forks_preserve_inherited_title_provenance_without_forging_a_user_pin() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, source, _, mut calls, endpoint) = open(profile.path(), work.path()).await;
    submit(&origin, &source, "Original source human title").await;
    next(&mut calls).await.answer("source answer").await;
    let source_events = idle(&origin, &source).await;
    let first = source_events
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    let source_title =
        history(&origin, &source).await["value"]["projections"]["values"]["title"].clone();
    assert!(source_title.is_string());
    let forked = rpc(
        &origin,
        "session.fork",
        "before-first-fallback",
        json!({"sessionId":source,"beforeSeq":first}),
    )
    .await;
    assert_eq!(forked["ok"], true, "{forked}");
    let fork = forked["value"]["sessionId"].as_str().unwrap().to_owned();
    let initial = history(&origin, &fork).await;
    assert!(humans(&history_events(&initial)).is_empty());
    assert_eq!(
        initial["value"]["projections"]["values"]["title"],
        source_title
    );
    let inherited = raw(profile.path(), &fork)
        .into_iter()
        .find(|event| event["type"] == "session/title-inherited")
        .unwrap();
    assert_eq!(inherited["ignorable"], true);
    assert_eq!(inherited["data"]["parentSessionId"], source);
    assert_eq!(inherited["data"]["title"]["source"]["kind"], "fallback");
    assert_eq!(inherited["data"]["title"]["messageSeqs"], json!([first]));
    submit(&origin, &fork, "Fresh child human").await;
    next(&mut calls).await.answer("child answered").await;
    let child_events = idle(&origin, &fork).await;
    assert_eq!(
        history(&origin, &fork).await["value"]["projections"]["values"]["title"],
        source_title,
        "canonical fallback keeps an existing inherited title"
    );
    let first_child = child_events
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    let grand = rpc(
        &origin,
        "session.fork",
        "fork-existing-revision",
        json!({"sessionId":fork,"beforeSeq":first_child}),
    )
    .await;
    assert_eq!(grand["ok"], true, "{grand}");
    assert_eq!(
        grand["value"]["revision"]["conversationId"], source,
        "before-turn forks retain the original conversation identity"
    );
    let grand = grand["value"]["sessionId"].as_str().unwrap().to_owned();
    let renamed = rpc(
        &origin,
        "session.rename",
        "pin-original-title",
        json!({"sessionId":source,"title":"User pinned title"}),
    )
    .await;
    assert_eq!(renamed["ok"], true, "{renamed}");
    let pinned = rpc(
        &origin,
        "session.fork",
        "before-first-manual",
        json!({"sessionId":source,"beforeSeq":first}),
    )
    .await;
    assert_eq!(pinned["ok"], true, "{pinned}");
    let pinned = pinned["value"]["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(
        history(&origin, &pinned).await["value"]["projections"]["values"]["title"],
        "User pinned title"
    );
    stop(child).await;
    let settings_path = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    settings["plugins"]["enabled"]["hydra-native:session-title-first-prompt-llm"] = json!(false);
    settings["plugins"]["enabled"]["hydra-native:session-title-all-prompts-llm"] = json!(true);
    private_document(&settings_path, &settings.to_string());
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(
        history(&origin, &fork).await["value"]["projections"]["values"]["title"],
        source_title
    );
    assert_eq!(
        history(&origin, &grand).await["value"]["projections"]["values"]["title"],
        source_title
    );
    assert_eq!(
        history(&origin, &pinned).await["value"]["projections"]["values"]["title"],
        "User pinned title"
    );
    submit(
        &origin,
        &grand,
        "A local human can update the inherited automatic title",
    )
    .await;
    let a = next(&mut calls).await;
    let b = next(&mut calls).await;
    let is_title = |call: &ModelCall| {
        call.payload["messages"][0]["content"]
            .as_str()
            .is_some_and(|text| text.starts_with("Create a concise title"))
    };
    assert_ne!(is_title(&a), is_title(&b));
    let (title, main) = if is_title(&a) { (a, b) } else { (b, a) };
    title.answer("Fresh inherited title").await;
    main.answer("grandchild answered").await;
    timeout(WAIT, async {
        loop {
            if history(&origin, &grand).await["value"]["projections"]["values"]["title"]
                == "Fresh inherited title"
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    idle(&origin, &grand).await;
    submit(&origin, &pinned, "This human cannot replace a manual title").await;
    next(&mut calls).await.answer("manual pin preserved").await;
    idle(&origin, &pinned).await;
    assert_eq!(
        history(&origin, &pinned).await["value"]["projections"]["values"]["title"],
        "User pinned title"
    );
    assert!(timeout(Duration::from_millis(50), calls.recv())
        .await
        .is_err());
    stop(child).await;
}

#[tokio::test]
async fn editing_during_an_automatic_goal_round_pauses_the_goal_before_the_version_changes() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (child, origin, id, workspace, mut calls, _) = open(profile.path(), work.path()).await;
    submit(&origin, &id, "Keep working toward the requested goal").await;
    let first = next(&mut calls).await;
    mcp::tool_call(
        &first,
        "revision-goal-create",
        "create_goal",
        json!({"objective":"Verify the revision goal pause","max_goal_rounds":4}),
    )
    .await;
    drop(first);
    let created = next(&mut calls).await;
    created.answer("Continue with the active goal").await;
    let automatic = next(&mut calls).await;
    let before = history_events(&history(&origin, &id).await);
    assert!(before
        .iter()
        .any(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "goal"));
    let original = before
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["seq"]
        .clone();
    let revised = rpc(
        &origin,
        "session.revise",
        "revise-goal-round",
        json!({"sessionId":id,"workspaceId":workspace,"idempotencyKey":"goal-version",
        "edit":{"messageSeq":original,"text":"Replace the initial goal instruction"}}),
    )
    .await;
    assert_eq!(revised["ok"], true, "{revised}");
    timeout(WAIT, async {
        while !automatic.response.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(automatic);
    let after = next(&mut calls).await;
    assert!(after.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "user"
            && message["content"] == "Replace the initial goal instruction"));
    after
        .answer("The edited request completed without resuming the old goal")
        .await;
    idle(&origin, &id).await;
    let raw = raw(profile.path(), &id);
    let paused = raw
        .iter()
        .position(|event| event["type"] == "goal/change" && event["data"]["operation"] == "pause")
        .expect("the owning goal runtime persists the cancellation pause");
    let version = raw
        .iter()
        .position(|event| event["type"] == "session/version")
        .unwrap();
    assert!(
        paused < version,
        "the goal pause must precede the immutable version admission"
    );
    assert_eq!(
        history(&origin, &id).await["value"]["projections"]["values"]["goal"]["goal"]["phase"],
        "paused"
    );
    assert!(
        timeout(Duration::from_millis(50), calls.recv())
            .await
            .is_err(),
        "no automatic goal round may restart"
    );
    stop(child).await;
}

#[tokio::test]
async fn repository_forks_refuse_to_copy_a_private_host_profile_from_a_sibling_directory() {
    let repo = tempfile::tempdir().unwrap();
    let project = repo.path().join("project");
    fs::create_dir(&project).unwrap();
    let profile = repo.path().join("private-profile");
    let executable = git_executable();
    git(&executable, repo.path(), &["init", "-b", "main"]).await;
    for (key, value) in [
        ("user.name", "Hydra fixture"),
        ("user.email", "hydra@example.invalid"),
        ("commit.gpgsign", "false"),
    ] {
        git(&executable, repo.path(), &["config", "--local", key, value]).await;
    }
    fs::write(project.join("project.txt"), "ordinary source\n").unwrap();
    git(&executable, repo.path(), &["add", "."]).await;
    git(
        &executable,
        repo.path(),
        &["commit", "-m", "Private sibling fixture"],
    )
    .await;
    fs::create_dir(&profile).unwrap();
    fs::write(
        project.join("index.html"),
        "<title>Private sibling fork</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(&profile, &project, &endpoint);
    let mut search = vec![executable.parent().unwrap().to_path_buf()];
    if let Some(root) = std::env::var_os("SystemRoot") {
        search.push(PathBuf::from(root).join("System32"));
    }
    command.env("PATH", std::env::join_paths(search).unwrap());
    let (child, origin) = start_command(command).await;
    let sentinel = profile.join("fixture-private-sentinel.txt");
    fs::write(&sentinel, b"PRIVATE_HOST_SENTINEL_MUST_NOT_BE_COPIED").unwrap();
    let registered = rpc(
        &origin,
        "workspace.create",
        "private-sibling-workspace",
        json!({"path":project}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let created = rpc(
        &origin,
        "session.create",
        "private-sibling-session",
        json!({"workspaceId":registered["value"]["workspace"]["workspaceId"]}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let id = created["value"]["sessionId"].as_str().unwrap();
    submit(&origin, id, "Complete the source before the protected fork").await;
    next(&mut calls).await.answer("source complete").await;
    idle(&origin, id).await;
    let before = fs::read(transcript_path(&profile, id)).unwrap();
    let refused = rpc(
        &origin,
        "session.fork",
        "private-sibling-fork",
        json!({"sessionId":id}),
    )
    .await;
    assert_eq!(refused["error"]["code"], "fork-unavailable", "{refused}");
    assert!(!refused
        .to_string()
        .contains("PRIVATE_HOST_SENTINEL_MUST_NOT_BE_COPIED"));
    assert_eq!(
        fs::read(&sentinel).unwrap(),
        b"PRIVATE_HOST_SENTINEL_MUST_NOT_BE_COPIED"
    );
    assert_eq!(fs::read(transcript_path(&profile, id)).unwrap(), before);
    let worktrees = profile.join("worktrees");
    assert!(
        !worktrees.exists() || fs::read_dir(&worktrees).unwrap().next().is_none(),
        "no checkout may be created before repository authority is checked"
    );
    assert!(timeout(Duration::from_millis(50), calls.recv())
        .await
        .is_err());
    stop(child).await;
}
