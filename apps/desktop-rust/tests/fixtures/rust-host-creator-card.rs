//! Run personalized-page Creator Cards through real native child tools and durable installation.

use super::*;

const SESSION: &str = "native-creator-card";
const PRIVATE_PARENT: &str = "PRIVATE_PARENT_CHAT_MUST_NOT_ENTER_CREATOR_CONTEXT";

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let reply = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(reply["ok"], true, "{method}: {reply}");
    reply["value"].clone()
}

async fn history(origin: &str) -> Value {
    request(
        origin,
        "session.history",
        json!({"sessionId":SESSION,"maxMessages":1000}),
    )
    .await
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn offer(origin: &str, calls: &mut mpsc::Receiver<ModelCall>, title: &str) -> String {
    request(
        origin,
        "session.prompt",
        prompt(
            SESSION,
            &format!("Offer the requested page. Private parent context: {PRIVATE_PARENT}"),
        ),
    )
    .await;
    next(calls).await.answer(&format!("```action-card\n{}\n```",json!({
        "action":"create_personalized_page","title":title,"brief":"Create a small personal page.","details":{"slot":"sidebar-left"}
    }))).await;
    timeout(WAIT, async {
        loop {
            let page = history(origin).await;
            if let Some(proposals) =
                page["projections"]["values"]["actionCards"]["proposals"].as_object()
            {
                if let Some((id, _)) = proposals
                    .iter()
                    .find(|(_, proposal)| proposal["title"] == title)
                {
                    let finished = page["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|row| row["event"]["type"] == "turn/end")
                        .count();
                    if finished >= proposals.len() {
                        return id.clone();
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn act(origin: &str, card: &str, verb: &str) -> Value {
    let mut args = json!({"sessionId":SESSION,"cardId":card,"verb":verb});
    if verb == "create" {
        args["payload"] = json!({"slot":"sidebar-left"});
    }
    request(origin, "actionCards/act", json!({"args":args})).await
}

async fn phase(origin: &str, card: &str, expected: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let page = history(origin).await;
            let decision = &page["projections"]["values"]["actionCards"]["decisions"][card];
            if decision["phase"] == expected {
                return decision.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

fn prompt_field(value: &Value, key: &str) -> Option<String> {
    match value {
        Value::Object(fields) => fields
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| fields.values().find_map(|value| prompt_field(value, key))),
        Value::Array(values) => values.iter().find_map(|value| prompt_field(value, key)),
        Value::String(text) => {
            let (_, brief) = text.split_once("Creator brief (JSON data):\n")?;
            serde_json::from_str::<Value>(brief.lines().next()?)
                .ok()
                .and_then(|parsed| prompt_field(&parsed, key))
        }
        _ => None,
    }
}

fn child_identity(call: &ModelCall, parent: &Path) -> (String, std::path::PathBuf) {
    assert!(!call.payload.to_string().contains(PRIVATE_PARENT));
    let package = prompt_field(&call.payload["messages"], "packageName")
        .expect("reserved child package in prompt");
    assert!(package.starts_with("@dsh-local/view-"));
    let directory = std::path::PathBuf::from(
        prompt_field(&call.payload["messages"], "directory")
            .expect("Creator prompt identifies its fresh directory"),
    );
    assert!(directory.is_absolute() && directory.is_dir());
    assert_ne!(
        fs::canonicalize(&directory).unwrap(),
        fs::canonicalize(parent).unwrap()
    );
    for name in [
        "package.json",
        "cordis.patch.yml",
        "runtime.js",
        "client.js",
    ] {
        assert!(!directory.join(name).exists());
    }
    let tools: Vec<_> = call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert!(tools.contains(&"write") && tools.contains(&"structured_output"));
    for tool in tools {
        assert!(
            !tool.contains("mcp")
                && !tool.contains("subagent")
                && !tool.contains("delegate")
                && !tool.contains("shell")
                && !tool.contains("terminal")
                && !matches!(
                    tool,
                    "bash" | "shell" | "exec_command" | "terminal" | "task" | "spawn_agent"
                )
        );
    }
    (package, directory)
}

fn listing(profile: &Path) -> Value {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .args(["plugins", "list"])
        .env("HYDRA_HOME", profile)
        .env("PATH", profile.join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "Creator profile listing: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn selected(profile: &Path, package: &str, sha: &str, installed: bool) {
    let snapshot = listing(profile);
    let rows = snapshot["creationBundles"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], package);
    assert_eq!(rows[0]["bundleSha256"], sha);
    assert_eq!(rows[0]["installed"], installed);
    assert_eq!(rows[0]["application"], "not-applied");
    assert_eq!(snapshot["entries"], json!([]));
}

#[tokio::test]
async fn creator_card_builds_with_isolated_child_tools_and_installs_undoes_and_restores_its_bundle()
{
    let profile = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    fs::write(
        parent.path().join("index.html"),
        "<title>Creator Card</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), parent.path(), &endpoint).await;
    let workspace = request(&origin, "workspace.create", json!({"path":parent.path()})).await;
    request(&origin,"session.create",json!({"sessionId":SESSION,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"})).await;
    let card = offer(&origin, &mut calls, "A personalized sidebar").await;
    let unsupported = request(
        &origin,
        "actionCards/act",
        json!({"args":{"sessionId":SESSION,"cardId":card,"verb":"create","payload":{"slot":"sidebar-right"}}}),
    )
    .await;
    assert_eq!(
        unsupported,
        json!({"status":"refused","reason":"unsupported-location"})
    );
    assert!(timeout(Duration::from_millis(80), calls.recv())
        .await
        .is_err());
    let creating = act(&origin, &card, "create").await;
    assert_eq!(creating["status"], "settled");
    assert_eq!(creating["decision"]["phase"], "creating");
    assert!(creating["decision"]["data"]["childSessionId"]
        .as_str()
        .is_some_and(|id| id != SESSION));
    assert_eq!(act(&origin, &card, "create").await, creating);
    let mut generated = next(&mut calls).await;
    let (package, directory) = child_identity(&generated, parent.path());
    assert_eq!(creating["decision"]["data"]["bundleName"], package);
    assert!(fs::canonicalize(&directory)
        .unwrap()
        .starts_with(fs::canonicalize(profile.path().join("tasks/creator")).unwrap()));
    let package_json = json!({"name":package,"version":"1.0.0","type":"module",
        "exports":{".":"./runtime.js","./client":"./client.js"},
        "dsh":{"bundle":{"patch":"./cordis.patch.yml"},"client":{"platform":"web"}}})
    .to_string();
    let patch = json!([{"insert":[{"id":format!("{package}:main"),"name":package}]}]).to_string();
    let client = format!(
        "window.__ModuleLoader__.load({{id:{},factory:(require)=>{{return {{apply(){{}}}}}}}});\n",
        json!(package)
    );
    let files = [
        ("package.json", package_json),
        ("cordis.patch.yml", patch),
        ("runtime.js", "export default {apply(){}};\n".into()),
        ("client.js", client),
    ];
    for (index, (file, content)) in files.iter().enumerate() {
        let id = format!("creator-write-{index}");
        mcp::tool_call(
            &generated,
            &id,
            "write",
            json!({"file_path":file,"content":content}),
        )
        .await;
        generated = next(&mut calls).await;
        assert_eq!(fs::read_to_string(directory.join(file)).unwrap(), *content);
        assert!(!generated.payload.to_string().contains(PRIVATE_PARENT));
    }
    mcp::tool_call(
        &generated,
        "creator-ready",
        "structured_output",
        json!({"ready":true}),
    )
    .await;
    let installed = phase(&origin, &card, "installed").await;
    assert_eq!(installed["data"]["slot"], "sidebar-left");
    assert_eq!(installed["data"]["bundleName"], package);
    assert_eq!(installed["data"]["application"], "unconfirmed");
    let sha = installed["data"]["bundleSha256"].as_str().unwrap();
    assert_eq!(sha.len(), 64);
    selected(profile.path(), &package, sha, true);
    let undone = act(&origin, &card, "undo").await;
    assert_eq!(undone["decision"]["phase"], "removed");
    selected(profile.path(), &package, sha, false);
    let restored = act(&origin, &card, "restore").await;
    assert_eq!(restored["decision"]["phase"], "installed");
    selected(profile.path(), &package, sha, true);
    assert_eq!(restored["decision"]["data"]["bundleSha256"], sha);

    let unsuccessful = offer(&origin, &mut calls, "A page without structured completion").await;
    assert_eq!(
        act(&origin, &unsuccessful, "create").await["decision"]["phase"],
        "creating"
    );
    let unfinished = next(&mut calls).await;
    let (other_package, other_directory) = child_identity(&unfinished, parent.path());
    assert_ne!(other_package, package);
    assert_ne!(other_directory, directory);
    unfinished.answer("I finished writing the page.").await;
    phase(&origin, &unsuccessful, "failed").await;
    selected(profile.path(), &package, sha, true);

    let cancelled = offer(&origin, &mut calls, "A cancelled page").await;
    assert_eq!(
        act(&origin, &cancelled, "create").await["decision"]["phase"],
        "creating"
    );
    let held = next(&mut calls).await;
    child_identity(&held, parent.path());
    assert_eq!(
        act(&origin, &cancelled, "cancel").await["status"],
        "settled"
    );
    phase(&origin, &cancelled, "cancelled").await;
    selected(profile.path(), &package, sha, true);
    assert!(timeout(Duration::from_millis(80), calls.recv())
        .await
        .is_err());
    let actual = json!({"surface":"web","action":"create_personalized_page","slot":"sidebar-left",
        "phases":["creating","installed","removed","installed"],"freshWorkspace":true,"parentContextInherited":false,
        "childFileWrites":4,"structuredReady":true,"shellMcpDelegationAvailable":false,
        "profileCreationRecords":1,"profileApplication":"not-applied","cardApplication":"unconfirmed",
        "undoRestoreSameReviewedRevision":true,"plainTextCompletion":"failed","plainTextInstalled":false,
        "rightSidebar":"refused-before-generation","repeatedCreate":"same-job","cancelled":"never-installed"});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-creator-card.json")).unwrap();
    assert_eq!(actual, expected, "Creator Card transcript mismatch");
    stop(child).await;
}
