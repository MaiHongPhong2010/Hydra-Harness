//! Compare real Git worktrees from the native executable and the saved session cwd.

use super::*;

fn git_executable() -> PathBuf {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .expect("Git is required for the workspace review fixture")
}

async fn git(executable: &Path, cwd: &Path, args: &[&str]) -> String {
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
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

async fn register_session(origin: &str, path: &Path) -> Value {
    let registration = rpc(origin, "workspace.create", "project", json!({"path":path})).await;
    assert_eq!(registration["ok"], true, "{registration}");
    let opened = rpc(
        origin,
        "session.create",
        "open",
        json!({"workspaceId":registration["value"]["workspace"]["workspaceId"]}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
    opened["value"]["sessionId"].clone()
}

async fn comparison(
    origin: &str,
    id: &Value,
    mode: &str,
    reference: Option<&str>,
    full: bool,
) -> Value {
    let mut payload = json!({"sessionId":id,"mode":mode,"fullContext":full});
    if let Some(reference) = reference {
        payload["ref"] = json!(reference);
    }
    let result = rpc(origin, "review.workspace", mode, payload).await;
    assert_eq!(result["ok"], true, "{mode}: {result}");
    assert_eq!(result["value"]["mode"], mode);
    result["value"].clone()
}

fn paths(result: &Value) -> Vec<&str> {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn native_git_review_uses_the_recorded_linked_worktree() {
    let executable = git_executable();
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("original");
    let linked = root.path().join("linked");
    let plain = root.path().join("plain");
    fs::create_dir_all(repo.join("inside")).unwrap();
    fs::create_dir(&plain).unwrap();
    git(&executable, &repo, &["init", "-b", "main"]).await;
    for (key, value) in [
        ("user.name", "Hydra fixture"),
        ("user.email", "hydra@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
    ] {
        git(&executable, &repo, &["config", "--local", key, value]).await;
    }
    fs::write(repo.join("outside.txt"), "parent\n").unwrap();
    let context: String = (0..14).map(|n| format!("context {n}\n")).collect();
    fs::write(repo.join("inside/live.txt"), format!("original\n{context}")).unwrap();
    fs::write(repo.join("inside/staged.txt"), "original index\n").unwrap();
    fs::write(
        repo.join(".gitattributes"),
        "inside/live.txt filter=fixture\n",
    )
    .unwrap();
    git(&executable, &repo, &["add", "."]).await;
    git(&executable, &repo, &["commit", "-m", "Initial commit"]).await;
    let initial = git(&executable, &repo, &["rev-parse", "HEAD"]).await;
    git(
        &executable,
        &repo,
        &["worktree", "add", "-b", "topic", linked.to_str().unwrap()],
    )
    .await;
    fs::write(linked.join("inside/committed.txt"), "committed\n").unwrap();
    git(&executable, &linked, &["add", "inside/committed.txt"]).await;
    git(&executable, &linked, &["commit", "-m", "Feature commit"]).await;
    git(
        &executable,
        &linked,
        &["branch", "--set-upstream-to=main", "topic"],
    )
    .await;
    fs::write(linked.join("inside/staged.txt"), "new index\n").unwrap();
    git(&executable, &linked, &["add", "inside/staged.txt"]).await;
    fs::write(
        linked.join("inside/live.txt"),
        format!("changed\n{context}"),
    )
    .unwrap();
    fs::write(linked.join("inside/binary.bin"), [1, 0, 2]).unwrap();
    fs::write(linked.join("inside/no-newline"), "tail").unwrap();
    fs::write(linked.join("outside.txt"), "linked sibling\n").unwrap();
    fs::write(repo.join("inside/live.txt"), "parent worktree edit\n").unwrap();
    git(
        &executable,
        &linked,
        &[
            "config",
            "--local",
            "filter.fixture.clean",
            "hydra-fixture-filter-unavailable",
        ],
    )
    .await;
    git(
        &executable,
        &linked,
        &["config", "--local", "filter.fixture.required", "true"],
    )
    .await;
    let index = PathBuf::from(
        git(
            &executable,
            &linked,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await,
    );
    let before_index = fs::read(&index).unwrap();

    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Git Review</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut launch = host_command(profile.path(), web.path(), &endpoint);
    launch.env("PATH", executable.parent().unwrap());
    let (child, origin) = start_command(launch).await;
    let session = register_session(&origin, &linked.join("inside")).await;
    let parent = register_session(&origin, &repo.join("inside")).await;
    let ordinary = register_session(&origin, &plain).await;
    let result = comparison(&origin, &session, "uncommitted", None, false).await;
    assert_eq!(result["branch"], "topic");
    assert_eq!(result["commits"][0]["subject"], "Feature commit");
    assert_eq!(
        paths(&result),
        ["live.txt", "staged.txt", "binary.bin", "no-newline"]
    );
    assert!(result["repository"].as_str().unwrap().ends_with("/linked"));
    let modified = &result["files"][0];
    assert_eq!(modified["status"], "modified");
    assert_eq!(modified["additions"], 1);
    assert_eq!(modified["deletions"], 1);
    let patch = modified["patch"].as_str().unwrap();
    assert!(patch.contains("+changed\n") && !patch.contains("context 13"));
    assert_eq!(result["files"][2]["binary"], true);
    assert_eq!(
        result["files"][3]["hunks"][0]["lines"],
        json!(["+tail", "\\ No newline at end of file"])
    );
    let full = comparison(&origin, &session, "uncommitted", None, true).await;
    assert!(full["files"][0]["patch"]
        .as_str()
        .unwrap()
        .contains("context 13"));
    assert!(
        comparison(&origin, &parent, "uncommitted", None, false).await["files"][0]["patch"]
            .as_str()
            .unwrap()
            .contains("+parent worktree edit\n")
    );
    assert!(
        comparison(&origin, &ordinary, "uncommitted", None, false).await["repository"].is_null()
    );
    assert_eq!(
        paths(&comparison(&origin, &session, "unstaged", None, false).await),
        ["live.txt", "binary.bin", "no-newline"]
    );
    assert_eq!(
        paths(&comparison(&origin, &session, "staged", None, false).await),
        ["staged.txt"]
    );
    assert_eq!(
        paths(&comparison(&origin, &session, "committed", None, false).await),
        ["committed.txt"]
    );
    let initial_diff = comparison(&origin, &session, "committed", Some(&initial), false).await;
    assert_eq!(paths(&initial_diff), ["live.txt", "staged.txt"]);
    assert_eq!(initial_diff["files"][0]["status"], "added");
    let branch = comparison(&origin, &session, "branch", None, false).await;
    assert_eq!(branch["baseRef"], "refs/heads/main");
    assert_eq!(paths(&branch), ["committed.txt"]);
    assert_eq!(
        paths(&comparison(&origin, &session, "branch", Some("main"), false).await),
        ["committed.txt"]
    );
    for invalid in [
        json!({"sessionId":session,"mode":"uncommitted","cwd":repo}),
        json!({"sessionId":session,"mode":"committed","ref":"--help"}),
    ] {
        let rejected = rpc(&origin, "review.workspace", "invalid", invalid).await;
        assert_eq!(rejected["ok"], false, "{rejected}");
    }

    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "persist",
            prompt(session.as_str().unwrap(), "Persist this session")
        )
        .await["ok"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    call.event(json!({"choices":[{"delta":{"content":"Saved"},"finish_reason":"stop"}]}))
        .await;
    call.send("data: [DONE]\n\n").await;
    timeout(WAIT, async {
        while next_event(&mut mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
    drop(mux);
    stop(child).await;
    let mut launch = host_command(profile.path(), web.path(), &endpoint);
    launch
        .env("PATH", executable.parent().unwrap())
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT");
    let (child, reopened) = start_command(launch).await;
    assert_eq!(
        comparison(&reopened, &session, "uncommitted", None, false).await,
        result,
    );
    stop(child).await;
    assert_eq!(fs::read(index).unwrap(), before_index);
    assert_eq!(
        fs::read_to_string(linked.join("inside/live.txt")).unwrap(),
        format!("changed\n{context}")
    );
    assert_eq!(
        fs::read_to_string(repo.join("inside/live.txt")).unwrap(),
        "parent worktree edit\n"
    );
}

#[tokio::test]
async fn native_git_review_reads_an_unborn_index_and_keeps_non_utf8_files_opaque() {
    let executable = git_executable();
    let repo = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Git Review</title>").unwrap();
    git(&executable, repo.path(), &["init", "-b", "main"]).await;
    git(
        &executable,
        repo.path(),
        &["config", "--local", "core.autocrlf", "false"],
    )
    .await;
    fs::write(repo.path().join("encoded.txt"), [0xff, b'\n']).unwrap();
    git(&executable, repo.path(), &["add", "encoded.txt"]).await;
    fs::write(repo.path().join("ordinary.txt"), "working copy\n").unwrap();
    let (endpoint, _calls) = start_model().await;
    let mut launch = host_command(profile.path(), web.path(), &endpoint);
    launch.env("PATH", executable.parent().unwrap());
    let (child, origin) = start_command(launch).await;
    let session = register_session(&origin, repo.path()).await;
    let result = comparison(&origin, &session, "uncommitted", None, false).await;
    assert_eq!(result["branch"], "main");
    assert_eq!(result["commits"], json!([]));
    assert_eq!(paths(&result), ["encoded.txt", "ordinary.txt"]);
    assert_eq!(result["files"][0]["binary"], true);
    assert_eq!(
        paths(&comparison(&origin, &session, "unstaged", None, false).await),
        ["ordinary.txt"]
    );
    let staged = comparison(&origin, &session, "staged", None, false).await;
    assert_eq!(paths(&staged), ["encoded.txt"]);
    assert_eq!(staged["files"][0]["binary"], true);
    assert!(staged["files"][0]["patch"].is_null());
    stop(child).await;
}
