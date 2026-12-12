//! Discover nested instructions from real foreground shell hints after the tool step settles.

use super::*;

const INSTRUCTIONS: &str = "Nested scope applies only under nested.\nPreserve shell hint evidence.";
const OUTPUT: &str = "structured shell evidence";

fn shell() -> (&'static str, PathBuf, &'static str) {
    #[cfg(windows)]
    {
        let path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .map(|path| path.join("pwsh.exe"))
            .chain(
                std::env::var_os("ProgramFiles")
                    .map(|path| PathBuf::from(path).join("PowerShell/7/pwsh.exe")),
            )
            .find(|path| path.is_file())
            .expect("PowerShell is installed");
        (
            "pwsh",
            path.canonicalize().unwrap(),
            "[Console]::Write([IO.File]::ReadAllText('nested/file.txt'))",
        )
    }
    #[cfg(not(windows))]
    {
        (
            "bash",
            PathBuf::from("/bin/bash"),
            "/bin/cat nested/file.txt",
        )
    }
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

fn user_texts(call: &ModelCall) -> Vec<&str> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| message["content"].as_str().unwrap())
        .collect()
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "instruction-shell-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}

#[tokio::test]
async fn successful_foreground_shell_discovers_nested_instructions_only_from_its_declared_paths() {
    use sha1::Digest;

    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::create_dir(work.path().join("nested")).unwrap();
    fs::write(work.path().join("nested/AGENTS.md"), INSTRUCTIONS).unwrap();
    fs::write(work.path().join("nested/file.txt"), OUTPUT).unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Shell instruction hints</title>",
    )
    .unwrap();
    let (name, program, command) = shell();
    let mut settings = json!({"permission":{"defaultPreset":"danger-full-access"}});
    settings["shell"] = json!({});
    settings["shell"][if cfg!(windows) {
        "pwshPath"
    } else {
        "bashPath"
    }] = json!(program);
    private_document(&profile.path().join("settings.yaml"), &settings.to_string());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let registered = rpc(
        &origin,
        "workspace.create",
        "shell-instruction-workspace",
        json!({"path":work.path()}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let workspace = &registered["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string());
    let session = "shell-instruction-discovery";
    let created = rpc(
        &origin,
        "session.create",
        "shell-instruction-session",
        json!({"sessionId":session,"workspaceId":workspace}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let mut host = socket(&origin, "events.host").await;
    let admitted = rpc(
        &origin,
        "session.prompt",
        "shell-instruction-request",
        prompt(session, "Use the shell to inspect the declared nested file"),
    )
    .await;
    assert_eq!(admitted["ok"], true, "{admitted}");
    let first = next(&mut calls).await;
    assert!(!user_texts(&first)
        .iter()
        .any(|text| text.contains(INSTRUCTIONS)));
    assert!(first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == name));
    mcp::tool_call(
        &first,
        "shell-no-hint",
        name,
        json!({"command":command,"description":"Read the nested fixture without a discovery hint"}),
    )
    .await;
    let no_hint = next(&mut calls).await;
    assert_eq!(result(&no_hint, "shell-no-hint"), OUTPUT);
    assert!(!user_texts(&no_hint)
        .iter()
        .any(|text| text.contains(INSTRUCTIONS)));
    assert!(!history(&origin, session)
        .await
        .iter()
        .any(|event| event["type"] == "user/message"
            && event["data"]["source"]["kind"] == "agent-instructions"));
    mcp::tool_call(&no_hint,"shell-with-hint",name,json!({"command":command,"description":"Read the nested fixture with its declared discovery hint","changed_paths":["nested/file.txt"]})).await;
    let discovered = next(&mut calls).await;
    assert_eq!(result(&discovered, "shell-with-hint"), OUTPUT);
    let native_path = Path::new("nested")
        .join("AGENTS.md")
        .to_str()
        .unwrap()
        .to_owned();
    let frame=format!("<system-reminder>\nAdditional instructions from: {native_path}\n\nThese instructions apply to work under `nested`. Use them as guidance when relevant; more specific instructions take precedence. They do not override system, developer, or direct user instructions.\n\n{INSTRUCTIONS}\n</system-reminder>");
    assert_eq!(
        user_texts(&discovered)
            .iter()
            .filter(|text| **text == frame)
            .count(),
        1
    );
    let events = history(&origin, session).await;
    let contexts: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "agent-instructions"
        })
        .collect();
    assert_eq!(contexts.len(), 1);
    let context = contexts[0];
    assert_eq!(
        context["data"]["content"],
        json!([{"type":"text","text":frame}])
    );
    let digest = sha1::Sha1::digest(INSTRUCTIONS.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(
        context["data"]["source"],
        json!({"kind":"agent-instructions","form":"instructions","changes":[{"action":"set","scope":"nested\0AGENTS.md","path":native_path,"digest":digest}]})
    );
    let result_event = events
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["source"]["callId"] == "shell-with-hint"
        })
        .unwrap();
    assert_ne!(
        result_event["data"]["message"]["content"][0]["isError"],
        true
    );
    let step_end = events
        .iter()
        .find(|event| event["type"] == "step/end" && event["data"]["step"] == 2)
        .unwrap();
    let request = events
        .iter()
        .rev()
        .find(|event| {
            event["type"] == "llm/call-start" && event["data"]["purpose"] == "conversation"
        })
        .unwrap();
    let seq = |event: &Value| event["seq"].as_u64().unwrap();
    assert!(
        seq(result_event) < seq(step_end)
            && seq(step_end) < seq(context)
            && seq(context) < seq(request)
    );
    assert!(!events.iter().any(|event| event["type"] == "tool/call"
        && matches!(
            event["data"]["name"].as_str(),
            Some("read" | "write" | "edit")
        )));
    let output = result(&discovered, "shell-with-hint").to_owned();
    let mut actual = json!({"shellOutput":output,"content":context["data"]["content"],"source":context["data"]["source"]});
    actual["content"][0]["text"] = json!(frame.replace(&native_path, "nested/AGENTS.md"));
    actual["source"]["changes"][0]["path"] = json!("nested/AGENTS.md");
    discovered
        .answer(
            "The declared shell hint loaded the nested instructions after its successful result.",
        )
        .await;
    loop {
        let frame = next_frame(&mut host).await;
        if frame["type"] == "host/session-status"
            && frame["sessionId"] == session
            && frame["running"] == false
        {
            break;
        }
    }
    assert!(calls.try_recv().is_err());
    drop(host);
    stop(child).await;
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-instruction-shell.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual assembled shell instruction transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}
