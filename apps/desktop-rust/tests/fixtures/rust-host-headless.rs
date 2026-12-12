//! Exercise the one-shot executable with closed stdin and no frontend directory.

use super::*;
use std::process::Output;

#[path = "rust-host-plugin-bundles.rs"]
mod bundles;
#[path = "rust-host-creation-bundle.rs"]
mod creation_bundle;
#[path = "rust-host-media-models.rs"]
mod media_models;
#[path = "rust-host-goal-automation.rs"]
mod goal_automation;

#[path = "rust-host-responses.rs"]
pub(super) mod responses;

#[path = "rust-host-anthropic.rs"]
mod anthropic;

#[path = "rust-host-reasoning.rs"]
mod reasoning;

#[path = "rust-host-model-catalog.rs"]
mod model_catalog;

#[path = "rust-host-account-oauth.rs"]
mod account_oauth;
#[path = "rust-host-authorization.rs"]
mod authorization;
#[path = "rust-host-provider-auth.rs"]
mod provider_auth;

#[path = "rust-host-retry.rs"]
mod retry;

#[path = "rust-host-compaction.rs"]
mod compaction;

#[path = "rust-host-token-usage.rs"]
mod token_usage;

#[path = "rust-host-call-log.rs"]
mod call_log;

#[path = "rust-host-service-tier.rs"]
mod service_tier;

#[path = "rust-host-deepseek.rs"]
mod deepseek;

#[path = "rust-host-pruner.rs"]
mod pruner;

fn headless(profile: &Path, cwd: &Path, endpoint: &str) -> Command {
    fixture_title_composition(profile);
    let mut command = raw_headless(profile, cwd, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    command
}

fn raw_headless(profile: &Path, cwd: &Path, endpoint: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .args(["--profile", "headless"])
        .current_dir(cwd)
        .env("HYDRA_HOME", profile)
        .env("HYDRA_AGENTS_HOME", profile.join("empty-agents"))
        .env_remove("HYDRA_BUNDLED_SKILL_DIR")
        .env("HYDRA_RUST_CHAT_ENDPOINT", endpoint)
        .env("HYDRA_RUST_CHAT_MODEL", MODEL_ID)
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .env_remove("HYDRA_RUST_CHAT_API_KEY")
        .env_remove("HYDRA_PERMISSION_MODE")
        .env("PATH", profile.join("empty-path"))
        .env("HYDRA_DESKTOP_NODE", profile.join("unavailable-node"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn finish(child: Child) -> Output {
    timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap()
}

async fn next_call(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

pub(super) async fn saved_events(profile: &Path, endpoint: &str) -> Vec<Value> {
    saved_session(profile, endpoint).await.1
}

async fn saved_session(profile: &Path, endpoint: &str) -> (String, Vec<Value>) {
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Read saved task</title>",
    )
    .unwrap();
    let (child, origin) = start_host(profile, web.path(), endpoint).await;
    let listing = rpc(&origin, "session.list", "list", json!({})).await;
    let sessions = listing["value"]["items"]
        .as_array()
        .expect("session listing");
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0]["sessionId"];
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session}),
    )
    .await;
    stop(child).await;
    (
        session.as_str().unwrap().to_owned(),
        history_events(&history),
    )
}

#[tokio::test]
async fn prints_last_answer_after_tools_and_web_reopens_the_committed_task() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let base = endpoint.strip_suffix("/chat/completions").unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &format!("llm-pi-ai:\n  providers:\n    fixture:\n      api: openai-completions\n      baseURL: {base}\n      models: [{{id: {MODEL_ID}}}]\nagent-default-model:\n  provider: fixture\n  model: {MODEL_ID}\n"),
    );
    let child = headless(profile.path(), project.path(), &endpoint)
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .args(["make", "a note"])
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    let directory = responses::working_directory_message(project.path());
    assert_eq!(
        model_inputs(&first),
        ["make a note", directory["content"].as_str().unwrap()]
    );
    first
        .event(json!({"choices":[{"delta":{"content":"Writing the note."}}]}))
        .await;
    mcp::tool_call(
        &first,
        "write-note",
        "write",
        json!({"file_path":"note.txt","content":"hello"}),
    )
    .await;
    let second = next_call(&mut calls).await;
    assert_eq!(
        fs::read_to_string(project.path().join("note.txt")).unwrap(),
        "hello"
    );
    let outside = profile.path().join("injected.txt");
    mcp::tool_call(
        &second,
        "outside",
        "write",
        json!({"file_path":outside,"content":"outside"}),
    )
    .await;
    let third = next_call(&mut calls).await;
    assert!(!outside.exists());
    let messages = third.payload["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["role"], "tool");
    third
        .event(json!({"choices":[{"delta":{"content":"Note "}}]}))
        .await;
    third
        .event(json!({"choices":[{"delta":{"content":"saved."}}]}))
        .await;
    third.finish().await;
    let result = finish(child).await;
    assert_eq!(result.status.code(), Some(0), "{:?}", result.stderr);
    assert_eq!(result.stdout, b"Note saved.\n");
    assert!(result.stderr.is_empty());
    assert!(!profile.path().join("workspace.json").exists());

    let events = saved_events(profile.path(), &endpoint).await;
    let important: Vec<_> = events
        .iter()
        .filter_map(|event| {
            let data = &event["data"];
            match event["type"].as_str()? {
                "tool/call" => Some(json!(["tool/call", data["callId"], data["name"]])),
                "tool/result" => Some(json!([
                    "tool/result",
                    data["message"]["source"]["callId"],
                    data["message"]["content"][0]["isError"]
                ])),
                "turn/end" => Some(json!(["turn/end", data["reason"]["kind"]])),
                _ => None,
            }
        })
        .collect();
    assert_eq!(
        json!(important),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-headless-turn.json"))
            .unwrap()
    );
}

#[tokio::test]
async fn records_unavailable_approval_and_keeps_running_without_dispatching_mcp() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (url, mut requests) = mcp::mcp_server().await;
    private_document(
        &profile.path().join("settings.yaml"),
        &format!("mcp-servers:\n  servers:\n    - name: fixture\n      enabled: true\n      transport: streamable-http\n      url: '{url}'\n      headers:\n        authorization: 'Bearer fixture-private-mcp'\n"),
    );
    let child = headless(profile.path(), project.path(), &endpoint)
        .arg("find weather")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    assert!(call.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("no interactive approval"));
    mcp::tool_call(
        &call,
        "search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = next_call(&mut calls).await;
    mcp::load_weather(&searched).await;
    let call = next_call(&mut calls).await;
    mcp::tool_call(&call, "weather", mcp::TOOL, json!({"city":"Hue"})).await;
    let call = next_call(&mut calls).await;
    let messages = call.payload["messages"].as_array().unwrap();
    assert!(messages.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Tool approval unavailable"));
    call.event(json!({"choices":[{"delta":{"content":"Approval unavailable."}}]}))
        .await;
    call.finish().await;
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"Approval unavailable.\n");
    assert!(output.stderr.is_empty());
    let received = std::iter::from_fn(|| requests.try_recv().ok()).collect::<Vec<_>>();
    assert!(received.iter().any(|r| r["method"] == "tools/list"));
    assert!(!received.iter().any(|r| r["method"] == "tools/call"));

    let events = saved_events(profile.path(), &endpoint).await;
    let approvals: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(
                event["type"].as_str(),
                Some("approval/asked" | "approval/decided")
            )
        })
        .collect();
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[0]["data"]["callId"], "weather");
    assert_eq!(approvals[0]["data"]["id"], approvals[1]["data"]["id"]);
    assert_eq!(approvals[1]["data"]["outcome"], "unavailable");
}

#[cfg(windows)]
#[tokio::test]
async fn managed_external_plugin_keeps_private_data_and_never_dispatches_without_approval() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "private Host data").unwrap();
    let program = external::fixture(outside.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_, data) = external::install(
        profile.path(),
        &program,
        outside.path(),
        &listener.local_addr().unwrap().to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let tool = "mcp__external_fixture__probe";
    for index in 0..2 {
        let child = headless(profile.path(), project.path(), &endpoint)
            .env("HYDRA_SENTINEL_SECRET", "must not reach the plugin")
            .arg("inspect the confined fixture")
            .spawn()
            .unwrap();
        let search = next_call(&mut calls).await;
        mcp::tool_call(
            &search,
            "search",
            "capability_search",
            json!({"query":"fixture"}),
        )
        .await;
        let found = next_call(&mut calls).await;
        assert!(found.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .contains(tool));
        let report: Value =
            serde_json::from_slice(&fs::read(data.join("report.json")).unwrap()).unwrap();
        assert_eq!(
            report,
            serde_json::from_str::<Value>(include_str!("../snapshots/native-external-plugin.json"))
                .unwrap()["report"]
        );
        if index == 0 {
            fs::write(data.join("retained.txt"), "kept across Headless runs").unwrap();
        } else {
            assert_eq!(
                fs::read_to_string(data.join("retained.txt")).unwrap(),
                "kept across Headless runs"
            );
        }
        mcp::tool_call(&found, "load", "capability_load", json!({"names":[tool]})).await;
        let loaded = next_call(&mut calls).await;
        assert!(loaded.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["function"]["name"] == tool));
        mcp::tool_call(&loaded, "probe", tool, json!({})).await;
        let refused = next_call(&mut calls).await;
        assert_eq!(
            refused.payload["messages"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["content"],
            "Tool approval unavailable"
        );
        refused
            .event(json!({"choices":[{"delta":{"content":"Approval unavailable."}}]}))
            .await;
        refused.finish().await;
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.stdout, b"Approval unavailable.\n");
        assert!(output.stderr.is_empty());
        assert!(!data.join("invocations.txt").exists());
    }
    assert!(!outside.path().join("must-not-exist.txt").exists());
    assert!(!data.join("child.txt").exists());
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());

    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Saved Headless chats</title>",
    )
    .unwrap();
    let (reader, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let listing = rpc(&origin, "session.list", "list", json!({})).await;
    let sessions = listing["value"]["items"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    for session in sessions {
        let history = rpc(
            &origin,
            "session.history",
            "history",
            json!({"sessionId":session["sessionId"],"limit":256}),
        )
        .await;
        let projected: Vec<_> = history_events(&history)
            .iter()
            .filter_map(|event| {
                let data = &event["data"];
                match event["type"].as_str()? {
                    "tool/call" => Some(json!(["tool/call", data["callId"], data["name"]])),
                    "tool/result" => Some(json!([
                        "tool/result",
                        data["message"]["source"]["callId"],
                        data["message"]["content"][0]["isError"]
                    ])),
                    "approval/asked" => Some(json!(["approval/asked", data["callId"]])),
                    "approval/decided" => Some(json!(["approval/decided", data["outcome"]])),
                    "turn/end" => Some(json!(["turn/end", data["reason"]["kind"]])),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(
            json!(projected),
            serde_json::from_str::<Value>(include_str!(
                "../snapshots/native-headless-external-plugin.json"
            ))
            .unwrap()
        );
    }
    stop(reader).await;
}

#[tokio::test]
async fn prints_model_errors_and_returns_failure_after_persisting_the_turn() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let child = headless(profile.path(), project.path(), &endpoint)
        .arg("model error")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    call.event(json!({"error":{"message":"fixture failure"}}))
        .await;
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"\n");
    assert_eq!(
        output.stderr,
        b"hydra: PI_AI_ERROR: model reported a streaming error\n"
    );
    let events = saved_events(profile.path(), &endpoint).await;
    assert_eq!(events.last().unwrap()["data"]["reason"]["kind"], "error");
    assert_eq!(
        events.last().unwrap()["data"]["reason"]["error"]["code"],
        "PI_AI_ERROR"
    );
}

#[cfg(windows)]
fn external_cli(profile: &Path, args: &[&str]) -> Output {
    use std::os::windows::process::CommandExt;
    std::process::Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"))
        .args(["plugins", "external"])
        .args(args)
        .env("HYDRA_HOME", profile)
        .env("PATH", profile.join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[cfg(windows)]
fn external_revision(profile: &Path) -> String {
    let output = external_cli(profile, &["list"]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let listing: Value = serde_json::from_slice(&output.stdout).unwrap();
    listing["entries"][0]["bundleSha256"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[cfg(windows)]
#[tokio::test]
async fn operator_grants_are_bundle_bound_and_revoked_before_headless_dispatch() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let program = external::fixture(outside.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (manifest, data) = external::install(
        profile.path(),
        &program,
        outside.path(),
        &listener.local_addr().unwrap().to_string(),
    );
    let policy_file = profile.path().join("external-tool-policy.json");
    let mut definition: toml::Value =
        toml::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    for index in 0..2 {
        definition["args"][index] = policy_file.to_str().unwrap().into();
    }
    fs::write(&manifest, toml::to_string(&definition).unwrap()).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let tool = "mcp__external_fixture__probe";
    let initial = external_revision(profile.path());
    assert!(!data.join("pid.txt").exists());
    let set = |approval: &str, digest: &str| {
        external_cli(
            profile.path(),
            &[
                "policy",
                "fixture",
                "probe",
                approval,
                "--bundle-sha256",
                digest,
            ],
        )
    };
    let mut digest = initial.clone();
    for mode in ["allow", "deny", "ask", "changed", "revoked"] {
        let approval = if matches!(mode, "allow" | "changed" | "revoked") {
            "allow"
        } else {
            mode
        };
        let edited = set(approval, &digest);
        assert!(edited.status.success(), "{:?}", edited.stderr);
        let child = headless(profile.path(), project.path(), &endpoint)
            .env("HYDRA_SENTINEL_SECRET", "private Host credential")
            .arg(mode)
            .spawn()
            .unwrap();
        let first = next_call(&mut calls).await;
        let directory = responses::working_directory_message(project.path());
        assert_eq!(
            model_inputs(&first),
            [mode, directory["content"].as_str().unwrap()]
        );
        mcp::tool_call(
            &first,
            "search",
            "capability_search",
            json!({"query":"fixture"}),
        )
        .await;
        let found = next_call(&mut calls).await;
        mcp::tool_call(&found, "load", "capability_load", json!({"names":[tool]})).await;
        let loaded = next_call(&mut calls).await;
        if mode == "changed" {
            fs::write(
                manifest.parent().unwrap().join("revision.txt"),
                "new bundle revision",
            )
            .unwrap();
        } else if mode == "revoked" {
            assert!(external_cli(profile.path(), &["revoke", "fixture"])
                .status
                .success());
        }
        mcp::tool_call(&loaded, "probe", tool, json!({})).await;
        let answer = next_call(&mut calls).await;
        let text = answer.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap();
        match mode {
            "allow" => {
                let report: Value = serde_json::from_str(text).unwrap();
                assert_eq!(
                    report,
                    serde_json::from_str::<Value>(include_str!(
                        "../snapshots/native-external-plugin.json"
                    ))
                    .unwrap()["report"]
                );
            }
            "deny" => assert_eq!(text, "MCP tool is disabled by its plugin policy"),
            "ask" => assert_eq!(text, "Tool approval unavailable"),
            _ => assert_eq!(
                text,
                "MCP server settings changed. Search for the tool again."
            ),
        }
        answer
            .event(json!({"choices":[{"delta":{"content":mode}}]}))
            .await;
        answer.finish().await;
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        assert_eq!(output.stdout, format!("{mode}\n").as_bytes());
        assert!(output.stderr.is_empty());
        assert_eq!(
            fs::read_to_string(data.join("invocations.txt")).unwrap(),
            "1"
        );
        if mode == "changed" {
            let before = fs::read(&policy_file).unwrap();
            assert!(!set("allow", &initial).status.success());
            assert_eq!(fs::read(&policy_file).unwrap(), before);
            digest = external_revision(profile.path());
            assert_ne!(digest, initial);
        }
    }
    let revoked: Value = serde_json::from_slice(&fs::read(&policy_file).unwrap()).unwrap();
    assert_eq!(revoked["plugins"], json!({}));
    for (approval, raw_tool, sha) in [
        ("always", "probe", digest.as_str()),
        ("allow", "bad tool", digest.as_str()),
        ("allow", "probe", "not-a-sha256"),
    ] {
        let bytes = fs::read(&policy_file).unwrap();
        assert!(!external_cli(
            profile.path(),
            &[
                "policy",
                "fixture",
                raw_tool,
                approval,
                "--bundle-sha256",
                sha
            ]
        )
        .status
        .success());
        assert_eq!(fs::read(&policy_file).unwrap(), bytes);
    }
    assert!(!data.join("child.txt").exists());
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());

    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Saved operator policy turns</title>",
    )
    .unwrap();
    let (reader, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let listing = rpc(&origin, "session.list", "list", json!({})).await;
    let sessions = listing["value"]["items"].as_array().unwrap();
    assert_eq!(sessions.len(), 5);
    let mut saved = std::collections::BTreeMap::new();
    for session in sessions {
        let history = rpc(
            &origin,
            "session.history",
            "history",
            json!({"sessionId":session["sessionId"],"limit":256}),
        )
        .await;
        let events = history_events(&history);
        let answer = events
            .iter()
            .filter(|event| event["type"] == "assistant/message")
            .next_back()
            .unwrap()["data"]["message"]["content"][0]["text"]
            .as_str()
            .unwrap();
        let outcomes: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "approval/decided")
            .map(|event| event["data"]["outcome"].clone())
            .collect();
        let probe = events
            .iter()
            .find(|event| {
                event["type"] == "tool/result"
                    && event["data"]["message"]["source"]["callId"] == "probe"
            })
            .unwrap();
        saved.insert(answer.to_owned(), json!({"approvalOutcomes":outcomes,"toolResultIsError":probe["data"]["message"]["content"][0]["isError"],"turnEnd":events.last().unwrap()["data"]["reason"]["kind"]}));
    }
    assert_eq!(
        json!(saved),
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-headless-external-policy.json"
        ))
        .unwrap()
    );
    stop(reader).await;

    for invalid in [
        json!({"version":2,"plugins":{}}),
        json!({"version":1,"plugins":{},"allowAll":true}),
    ] {
        fs::write(&policy_file, serde_json::to_vec(&invalid).unwrap()).unwrap();
        let result = external_cli(profile.path(), &["list"]);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
}

#[tokio::test]
async fn help_and_invalid_task_do_not_open_the_profile() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut command = raw_headless(profile.path(), work.path(), "unused");
    let help = finish(command.arg("--help").spawn().unwrap()).await;
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout)
        .unwrap()
        .contains("Answer one task"));
    assert!(help.stderr.is_empty());

    let empty = finish(
        raw_headless(profile.path(), work.path(), "unused")
            .arg("  ")
            .spawn()
            .unwrap(),
    )
    .await;
    assert_eq!(empty.status.code(), Some(1));
    assert!(empty.stdout.is_empty());
    assert!(String::from_utf8(empty.stderr)
        .unwrap()
        .contains("a task is required"));
    assert_eq!(fs::read_dir(profile.path()).unwrap().count(), 0);
}
