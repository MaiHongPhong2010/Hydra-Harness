//! Exercise native bundle publication, revocation, cache ownership and durable Headless turns.

use super::*;
use sha2::{Digest, Sha256};

fn cli(profile: &Path, args: &[&str]) -> Output {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .args(["plugins"])
        .args(args)
        .env("HYDRA_HOME", profile)
        .env("PATH", profile.join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command.output().unwrap()
}

fn checked(profile: &Path, args: &[&str]) -> Value {
    let result = cli(profile, args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
    serde_json::from_slice(&result.stdout).unwrap()
}

fn wasm_source(root: &Path, id: &str, wat: &str, hook: bool) {
    fs::create_dir_all(root).unwrap();
    let component = wat::parse_str(wat).unwrap();
    let digest: String = Sha256::digest(&component)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fs::write(root.join("tool.wasm"), component).unwrap();
    let contribution = if hook {
        r#"[[hooks]]
name = "gate"
point = "before-tool"
tools = ["write"]
"#
    } else {
        r#"[[tools]]
name = "echo"
description = "Echo a fixture input"
input_schema = {type = "object"}
"#
    };
    let capabilities = if hook { "hooks = true" } else { "tools = true" };
    fs::write(
        root.join("plugin.toml"),
        format!(
            r#"[plugin]
id = "{id}"
version = "1.0.0"
api_version = "1"
runtime = "wasm"
enabled = false
artifact = "tool.wasm"
sha256 = "{digest}"
[capabilities]
{capabilities}
[permissions]
filesystem = "none"
network = []
credentials = []
process = false
[limits]
memory_mb = 1
timeout_ms = 5000
fuel = 2000000
{contribution}"#
        ),
    )
    .unwrap();
}

fn inspect(profile: &Path, source: &Path) -> Value {
    checked(profile, &["inspect", source.to_str().unwrap()])
}

#[test]
fn interrupted_installation_releases_its_management_lock_and_prunes_owned_staging() {
    let profile = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    wasm_source(
        source.path(),
        "fixture.recovery",
        include_str!("wasm-echo.wat"),
        false,
    );
    let payload = vec![0x61_u8; 16 * 1024];
    for index in 0..2000 {
        fs::write(
            source.path().join(format!("payload-{index:04}.bin")),
            &payload,
        )
        .unwrap();
    }
    let description = inspect(profile.path(), source.path());
    let digest = description["bundleSha256"].as_str().unwrap();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .args(["plugins", "install"])
        .arg(source.path())
        .args(["--bundle-sha256", digest])
        .env("HYDRA_HOME", profile.path())
        .env("PATH", profile.path().join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().unwrap();
    let cache = profile.path().join("plugins/data/bundles");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let staging = loop {
        let found = fs::read_dir(&cache)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .find_map(|entry| {
                if !entry.file_name().to_string_lossy().starts_with("stage-") {
                    return None;
                }
                let payload = entry.path().join("fixture.recovery");
                fs::read_dir(payload)
                    .ok()
                    .map(|entries| entries.count())
                    .filter(|count| *count > 5)
                    .map(|_| entry.path())
            });
        if let Some(path) = found {
            break path;
        }
        if child.try_wait().unwrap().is_some() {
            let output = child.wait_with_output().unwrap();
            panic!(
                "installer exited before staging: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert!(
            std::time::Instant::now() < deadline,
            "installer did not reach staging"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!profile.path().join("native-plugin-bundles.json").exists());
    assert!(staging.exists());
    assert_eq!(
        checked(profile.path(), &["prune"]),
        json!({"removed":1,"retained":0})
    );
    assert!(!staging.exists());
    assert_eq!(checked(profile.path(), &["list"])["entries"], json!([]));
    assert_eq!(inspect(profile.path(), source.path()), description);
}

fn install(profile: &Path, source: &Path, digest: &str, previous: Option<&str>) -> Value {
    let mut args = vec![
        "install",
        source.to_str().unwrap(),
        "--bundle-sha256",
        digest,
    ];
    if let Some(previous) = previous {
        args.extend(["--replace-sha256", previous]);
    }
    checked(profile, &args)
}

fn change(profile: &Path, operation: &str, id: &str, digest: &str) -> Value {
    checked(profile, &[operation, id, "--bundle-sha256", digest])
}

#[test]
fn wasm_bundle_publication_rejects_stale_or_invalid_inputs_and_prunes_only_unused_revisions() {
    let profile = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    wasm_source(
        source.path(),
        "fixture.echo",
        include_str!("wasm-echo.wat"),
        false,
    );
    let first = inspect(profile.path(), source.path());
    let a = first["bundleSha256"].as_str().unwrap();
    assert!(!profile.path().join("native-plugin-bundles.json").exists());
    let installed = install(profile.path(), source.path(), a, None);
    assert_eq!(installed["installed"], first);
    let registry = profile.path().join("native-plugin-bundles.json");
    let bytes = fs::read(&registry).unwrap();
    assert!(!cli(
        profile.path(),
        &[
            "install",
            source.path().to_str().unwrap(),
            "--bundle-sha256",
            a
        ]
    )
    .status
    .success());
    assert_eq!(fs::read(&registry).unwrap(), bytes);
    let cache = profile.path().join("plugins/data/bundles");
    let retained = profile.path().join("plugins/data/retained.txt");
    fs::write(&retained, "private data").unwrap();
    let manifest = source.path().join("plugin.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        text.replace("version = \"1.0.0\"", "version = \"1.0.1\""),
    )
    .unwrap();
    let second = inspect(profile.path(), source.path());
    let b = second["bundleSha256"].as_str().unwrap();
    assert_ne!(a, b);
    let zeros = "0".repeat(64);
    for args in [
        vec![
            "install",
            source.path().to_str().unwrap(),
            "--bundle-sha256",
            &zeros,
            "--replace-sha256",
            a,
        ],
        vec!["remove", "fixture.echo", "--bundle-sha256", &zeros],
    ] {
        assert!(!cli(profile.path(), &args).status.success());
        assert_eq!(fs::read(&registry).unwrap(), bytes);
    }
    install(profile.path(), source.path(), b, Some(a));
    assert_eq!(
        change(profile.path(), "disable", "fixture.echo", b)["enabled"],
        false
    );
    assert_eq!(
        checked(profile.path(), &["list"])["entries"][0]["enabled"],
        false
    );
    assert_eq!(
        change(profile.path(), "enable", "fixture.echo", b)["enabled"],
        true
    );
    let lease = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(
            profile
                .path()
                .join("plugins/data/bundle-leases")
                .join(format!("{a}.lease")),
        )
        .unwrap();
    lease.try_lock_shared().unwrap();
    change(profile.path(), "remove", "fixture.echo", b);
    assert_eq!(
        checked(profile.path(), &["prune"]),
        json!({"removed":1,"retained":1})
    );
    assert!(cache.join(a).exists());
    assert!(!cache.join(b).exists());
    drop(lease);
    assert_eq!(
        checked(profile.path(), &["prune"]),
        json!({"removed":1,"retained":0})
    );
    assert_eq!(fs::read_to_string(&retained).unwrap(), "private data");
    assert_eq!(checked(profile.path(), &["list"])["entries"], json!([]));

    fs::hard_link(
        source.path().join("tool.wasm"),
        source.path().join("linked.wasm"),
    )
    .unwrap();
    assert!(!cli(
        profile.path(),
        &["inspect", source.path().to_str().unwrap()]
    )
    .status
    .success());
    fs::remove_file(source.path().join("linked.wasm")).unwrap();
    for wat in [
        "(component)",
        r#"(component (type $host (func)) (import "filesystem" (func (type $host))))"#,
    ] {
        wasm_source(source.path(), "fixture.echo", wat, false);
        assert!(!cli(
            profile.path(),
            &["inspect", source.path().to_str().unwrap()]
        )
        .status
        .success());
    }
    let before = fs::read(&registry).unwrap();
    fs::write(
        &registry,
        r#"{"version":2,"cacheLimitMb":512,"plugins":{}}"#,
    )
    .unwrap();
    assert!(!cli(profile.path(), &["list"]).status.success());
    fs::write(&registry, before).unwrap();

    wasm_source(
        source.path(),
        "fixture.budget",
        include_str!("wasm-echo.wat"),
        false,
    );
    let incoming = inspect(profile.path(), source.path());
    let incoming_size = fs::metadata(source.path().join("plugin.toml"))
        .unwrap()
        .len()
        + fs::metadata(source.path().join("tool.wasm")).unwrap().len();
    let filler = cache.join("unowned-filler").join("contents");
    fs::create_dir_all(&filler).unwrap();
    let mut remaining = 128 * 1024 * 1024 - incoming_size;
    for index in 0..4 {
        let size = remaining.min(32 * 1024 * 1024);
        fs::File::create(filler.join(format!("filler-{index}.bin")))
            .unwrap()
            .set_len(size)
            .unwrap();
        remaining -= size;
    }
    assert_eq!(remaining, 0);
    let mut configuration: Value = serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
    configuration["cacheLimitMb"] = json!(128);
    fs::write(&registry, serde_json::to_vec(&configuration).unwrap()).unwrap();
    let before = fs::read(&registry).unwrap();
    let rejected = cli(
        profile.path(),
        &[
            "install",
            source.path().to_str().unwrap(),
            "--bundle-sha256",
            incoming["bundleSha256"].as_str().unwrap(),
        ],
    );
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("cache budget exceeded"),
        "{:?}",
        rejected.stderr
    );
    assert_eq!(fs::read(&registry).unwrap(), before);
    assert!(filler.exists());
}

#[tokio::test]
async fn installed_wasm_hook_is_active_in_headless_and_disappears_after_removal() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    wasm_source(
        source.path(),
        "fixture.gate",
        include_str!("wasm-hook.wat"),
        true,
    );
    let inspected = inspect(profile.path(), source.path());
    let digest = inspected["bundleSha256"].as_str().unwrap();
    install(profile.path(), source.path(), digest, None);
    let (endpoint, mut calls) = start_model().await;
    for (index, answer) in ["denied", "saved"].into_iter().enumerate() {
        if index == 1 {
            change(profile.path(), "remove", "fixture.gate", digest);
        }
        let child = headless(profile.path(), project.path(), &endpoint)
            .arg(answer)
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        mcp::tool_call(
            &call,
            "write",
            "write",
            json!({"file_path":"note.txt","content":"@guarded"}),
        )
        .await;
        let result = next_call(&mut calls).await;
        let content = result.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap();
        if index == 0 {
            assert!(content.contains("fixture denies task changes"), "{content}");
            assert!(!project.path().join("note.txt").exists());
        } else {
            assert_eq!(
                fs::read_to_string(project.path().join("note.txt")).unwrap(),
                "@guarded"
            );
        }
        result
            .event(json!({"choices":[{"delta":{"content":answer}}]}))
            .await;
        result.finish().await;
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        assert_eq!(output.stdout, format!("{answer}\n").as_bytes());
    }
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Installed hook logs</title>",
    )
    .unwrap();
    let (reader, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let listing = rpc(&origin, "session.list", "list", json!({})).await;
    let mut saved = std::collections::BTreeMap::new();
    for session in listing["value"]["items"].as_array().unwrap() {
        let events = history_events(
            &rpc(
                &origin,
                "session.history",
                "history",
                json!({"sessionId":session["sessionId"],"limit":256}),
            )
            .await,
        );
        let answer = events
            .iter()
            .filter(|event| event["type"] == "assistant/message")
            .next_back()
            .unwrap()["data"]["message"]["content"][0]["text"]
            .as_str()
            .unwrap();
        let outcomes: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "wasm/hook")
            .map(|event| event["data"]["outcome"].clone())
            .collect();
        let result = events
            .iter()
            .find(|event| event["type"] == "tool/result")
            .unwrap();
        saved.insert(answer.to_owned(),json!({"hookOutcomes":outcomes,"toolResultIsError":result["data"]["message"]["content"][0]["isError"]}));
    }
    assert_eq!(
        json!(saved),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-installed-wasm-hook.json"))
            .unwrap()
    );
    stop(reader).await;
}

#[cfg(windows)]
#[tokio::test]
async fn installed_mcp_bundle_upgrade_and_removal_revoke_loaded_tools_and_preserve_private_data() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let source_profile = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "private fixture data").unwrap();
    let program = external::fixture(outside.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (manifest, source_data) = external::install(
        source_profile.path(),
        &program,
        outside.path(),
        &listener.local_addr().unwrap().to_string(),
    );
    let source = manifest.parent().unwrap();
    let a = inspect(profile.path(), source)["bundleSha256"]
        .as_str()
        .unwrap()
        .to_owned();
    install(profile.path(), source, &a, None);
    assert!(external_cli(
        profile.path(),
        &["policy", "fixture", "probe", "allow", "--bundle-sha256", &a]
    )
    .status
    .success());
    let data = profile
        .path()
        .join(source_data.strip_prefix(source_profile.path()).unwrap());
    fs::write(
        data.join("retained.txt"),
        "private data retained through upgrade",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut b = String::new();
    let tool = "mcp__external_fixture__probe";
    for mode in [
        "installed",
        "upgrade-race",
        "unapproved",
        "approved",
        "removed",
    ] {
        if mode == "approved" {
            assert!(external_cli(
                profile.path(),
                &["policy", "fixture", "probe", "allow", "--bundle-sha256", &b]
            )
            .status
            .success());
        }
        let child = headless(profile.path(), project.path(), &endpoint)
            .env("HYDRA_SENTINEL_SECRET", "must not enter the plugin")
            .arg(mode)
            .spawn()
            .unwrap();
        let first = next_call(&mut calls).await;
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
        if mode == "upgrade-race" {
            let text = fs::read_to_string(&manifest).unwrap();
            fs::write(
                &manifest,
                text.replace("version = \"1.0.0\"", "version = \"1.1.0\""),
            )
            .unwrap();
            b = inspect(profile.path(), source)["bundleSha256"]
                .as_str()
                .unwrap()
                .to_owned();
            install(profile.path(), source, &b, Some(&a));
        } else if mode == "removed" {
            change(profile.path(), "remove", "fixture", &b);
            assert_eq!(
                checked(profile.path(), &["prune"]),
                json!({"removed":1,"retained":1})
            );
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
            "installed" | "approved" => {
                let report: Value = serde_json::from_str(text).unwrap();
                assert!(
                    report
                        .as_object()
                        .unwrap()
                        .values()
                        .all(|value| value == true),
                    "{report}"
                );
            }
            "unapproved" => assert_eq!(text, "Tool approval unavailable"),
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
        assert_eq!(
            fs::read_to_string(data.join("retained.txt")).unwrap(),
            "private data retained through upgrade"
        );
    }
    assert_eq!(
        fs::read_to_string(data.join("invocations.txt")).unwrap(),
        "2"
    );
    assert_eq!(
        checked(profile.path(), &["prune"]),
        json!({"removed":1,"retained":0})
    );
    assert_eq!(checked(profile.path(), &["list"])["entries"], json!([]));
    let grants: Value = serde_json::from_slice(
        &fs::read(profile.path().join("external-tool-policy.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(grants["plugins"], json!({}));
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());
    assert!(!data.join("child.txt").exists());
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Installed MCP logs</title>",
    )
    .unwrap();
    let (reader, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let listing = rpc(&origin, "session.list", "list", json!({})).await;
    let mut saved = std::collections::BTreeMap::new();
    assert_eq!(listing["value"]["items"].as_array().unwrap().len(), 5);
    for session in listing["value"]["items"].as_array().unwrap() {
        let events = history_events(
            &rpc(
                &origin,
                "session.history",
                "history",
                json!({"sessionId":session["sessionId"],"limit":256}),
            )
            .await,
        );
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
        let result = events
            .iter()
            .find(|event| {
                event["type"] == "tool/result"
                    && event["data"]["message"]["source"]["callId"] == "probe"
            })
            .unwrap();
        saved.insert(answer.to_owned(),json!({"approvalOutcomes":outcomes,"toolResultIsError":result["data"]["message"]["content"][0]["isError"]}));
    }
    assert_eq!(
        json!(saved),
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-installed-mcp-lifecycle.json"
        ))
        .unwrap()
    );
    stop(reader).await;
}
