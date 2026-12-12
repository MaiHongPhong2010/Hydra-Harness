//! Verify kernel denials, discovery, approvals, cancellation and manifest changes with a real process.

use super::*;
use sha2::{Digest, Sha256};
use std::os::windows::process::CommandExt;

const TOOL: &str = "mcp__external_fixture__probe";

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        key: *mut core::ffi::c_void,
        name: *const u16,
        reserved: u32,
        class: *mut u16,
        options: u32,
        access: u32,
        security: *const core::ffi::c_void,
        result: *mut *mut core::ffi::c_void,
        disposition: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: *mut core::ffi::c_void) -> i32;
    fn RegDeleteKeyW(key: *mut core::ffi::c_void, name: *const u16) -> i32;
}

struct PrivateRegistryKey {
    name: String,
}
impl PrivateRegistryKey {
    fn new() -> Self {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::{
            Foundation::LocalFree,
            Security::{
                Authorization::{
                    ConvertStringSecurityDescriptorToSecurityDescriptorW, SetSecurityInfo,
                    SE_REGISTRY_KEY,
                },
                GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION,
                PROTECTED_DACL_SECURITY_INFORMATION,
            },
        };
        let name = format!(
            r"Software\HydraNativePluginFixture_{}",
            uuid::Uuid::new_v4().simple()
        );
        let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
        let user = 0x8000_0001_u32 as i32 as isize as *mut core::ffi::c_void;
        let mut key = null_mut();
        assert_eq!(
            unsafe {
                RegCreateKeyExW(
                    user,
                    wide.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null(),
                    &mut key,
                    null_mut(),
                )
            },
            0
        );
        let text: Vec<_> = "D:P(A;;KA;;;OW)(A;;KA;;;SY)(A;;KA;;;BA)"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor = null_mut();
        assert_ne!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    text.as_ptr(),
                    1,
                    &mut descriptor,
                    null_mut(),
                )
            },
            0
        );
        let mut present = 0;
        let mut defaulted = 0;
        let mut acl = null_mut();
        assert_ne!(
            unsafe {
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted)
            },
            0
        );
        let result = unsafe {
            SetSecurityInfo(
                key,
                SE_REGISTRY_KEY,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null(),
            )
        };
        unsafe {
            LocalFree(descriptor);
            RegCloseKey(key);
        }
        assert_eq!(result, 0);
        Self { name }
    }
}
impl Drop for PrivateRegistryKey {
    fn drop(&mut self) {
        let wide: Vec<_> = self.name.encode_utf16().chain(Some(0)).collect();
        assert_eq!(
            unsafe { RegDeleteKeyW(0x8000_0001_u32 as i32 as isize as *mut _, wide.as_ptr()) },
            0
        );
    }
}

pub(super) fn fixture(root: &Path) -> PathBuf {
    let source = root.join("server.rs");
    let program = root.join("server.exe");
    fs::write(&source, include_str!("sandbox-mcp-server.rs")).unwrap();
    let result = std::process::Command::new("rustc")
        .arg(&source)
        .args(["--edition=2021", "-O", "-o"])
        .arg(&program)
        .creation_flags(0x0800_0000)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    program
}

pub(super) fn install(
    profile: &Path,
    program: &Path,
    outside: &Path,
    address: &str,
) -> (PathBuf, PathBuf) {
    let bundle = profile.join("plugins/external/fixture");
    fs::create_dir_all(&bundle).unwrap();
    fs::copy(program, bundle.join("server.exe")).unwrap();
    fs::write(bundle.join("fixture.txt"), "allowed bundle").unwrap();
    let sha256: String = Sha256::digest(fs::read(program).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let args = [
        outside.join("secret.txt").display().to_string(),
        outside.join("must-not-exist.txt").display().to_string(),
        address.to_owned(),
        "xin chào \"quoted\" trailing\\".to_owned(),
    ];
    let args = args
        .iter()
        .map(|arg| serde_json::to_string(arg).unwrap())
        .collect::<Vec<_>>()
        .join(",");
    let manifest = format!(
        r#"args = [{args}]
[plugin]
id = "fixture"
version = "1.0.0"
api_version = "1"
runtime = "mcp"
enabled = true
artifact = "server.exe"
sha256 = "{sha256}"
[capabilities]
tools = true
[permissions]
filesystem = "private"
network = []
credentials = []
process = false
[limits]
memory_mb = 128
timeout_ms = 1000
"#
    );
    let path = bundle.join("plugin.toml");
    private_document(&path, &manifest);
    let data_key: String = Sha256::digest(b"fixture")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    (path, profile.join("plugins/data/external").join(data_key))
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn load(
    origin: &str,
    session: &str,
    calls: &mut mpsc::Receiver<ModelCall>,
    tool: &str,
    turn: &str,
) -> ModelCall {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            turn,
            prompt(session, "check the confined fixture")
        )
        .await["ok"],
        true
    );
    let first = next(calls).await;
    mcp::tool_call(
        &first,
        &format!("{turn}-search"),
        "capability_search",
        json!({"query":"fixture"}),
    )
    .await;
    let found = next(calls).await;
    let result: Value = serde_json::from_str(
        found.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert!(
        result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == TOOL),
        "{result}"
    );
    mcp::tool_call(
        &found,
        &format!("{turn}-load"),
        "capability_load",
        json!({"names":[tool]}),
    )
    .await;
    next(calls).await
}

#[tokio::test]
async fn managed_external_mcp_enforces_os_access_and_manifest_lifetime() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "not a plugin credential").unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Confined fixture</title>",
    )
    .unwrap();
    let program = fixture(outside.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (manifest, data) = install(
        profile.path(),
        &program,
        outside.path(),
        &listener.local_addr().unwrap().to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    command.env("HYDRA_SENTINEL_SECRET", "must not enter the plugin");
    let (mut host, origin) = start_command(command).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let session_value = &opened["value"]["sessionId"];
    let session = session_value.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    let loaded = load(&origin, session, &mut calls, TOOL, "probe").await;
    let report: Value =
        serde_json::from_slice(&fs::read(data.join("report.json")).unwrap()).unwrap();
    assert!(
        report
            .as_object()
            .unwrap()
            .values()
            .all(|value| value == true),
        "{report}"
    );
    assert!(!outside.path().join("must-not-exist.txt").exists());
    assert!(!data.join("child.txt").exists());
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());
    mcp::tool_call(&loaded, "confined-probe", TOOL, json!({})).await;
    let approval = mcp::pending(&mut mux).await;
    assert!(approval["payload"]["reason"]
        .as_str()
        .unwrap()
        .contains("fixture@1.0.0 with bundle SHA-256"));
    assert_eq!(
        mcp::approval(&origin, &approval, "allowed-once", session_value).await,
        json!({"accepted":true})
    );
    let answer = next(&mut calls).await;
    let result: Value = serde_json::from_str(
        answer.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result, report);
    answer.finish().await;
    while next_event(&mut mux).await["type"] != "turn/end" {}
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    let events = history_events(&history);
    let result = events
        .iter()
        .find_map(|event| {
            let message = &event["data"]["message"];
            (message["source"]["callId"] == "confined-probe").then_some(&message["content"][0])
        })
        .unwrap();
    let saved: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    let saved_report = saved;
    assert_eq!(
        json!({"tool":TOOL,"isError":result["isError"],"report":saved_report}),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-external-plugin.json"))
            .unwrap()
    );
    let text = fs::read_to_string(&manifest).unwrap();
    let offered = load(&origin, session, &mut calls, TOOL, "revoked").await;
    mcp::tool_call(&offered, "revoked", TOOL, json!({})).await;
    let pending = mcp::pending(&mut mux).await;
    fs::write(&manifest, text.replace("enabled = true", "enabled = false")).unwrap();
    assert_eq!(
        mcp::approval(&origin, &pending, "allowed-once", session_value).await,
        json!({"accepted":true})
    );
    let refused = next(&mut calls).await;
    assert_eq!(
        refused.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"],
        "MCP server settings changed. Search for the tool again."
    );
    refused.finish().await;
    ended(&mut mux).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "changed",
            prompt(session, "find the fixture again")
        )
        .await["ok"],
        true
    );
    let turn = next(&mut calls).await;
    assert!(!turn.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| {
            matches!(
                tool["function"]["name"].as_str(),
                Some("capability_search" | TOOL)
            )
        }));
    turn.finish().await;
    ended(&mut mux).await;
    drop(host.stdin.take());
    assert!(timeout(WAIT, host.wait()).await.unwrap().unwrap().success());
    assert_eq!(
        fs::read_to_string(data.join("state.txt")).unwrap(),
        "persistent private data"
    );
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) -> Value {
    timeout(WAIT, async {
        loop {
            let event = next_event(mux).await;
            if event["type"] == "turn/end" {
                return event;
            }
        }
    })
    .await
    .unwrap()
}

fn process(data: &Path) -> std::os::windows::io::OwnedHandle {
    use std::os::windows::io::FromRawHandle;
    let pid = fs::read_to_string(data.join("pid.txt"))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let handle = unsafe { windows_sys::Win32::System::Threading::OpenProcess(0x0010_0000, 0, pid) };
    assert!(
        !handle.is_null(),
        "could not observe confined process {pid}"
    );
    unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) }
}

async fn stopped(process: &std::os::windows::io::OwnedHandle) {
    use std::os::windows::io::AsRawHandle;
    timeout(WAIT, async {
        while unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(process.as_raw_handle(), 0)
        } != 0
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("confined process outlived its supervisor");
}

async fn waiting(data: &Path) {
    timeout(WAIT, async {
        while !data.join("waiting.txt").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn managed_external_mcp_enforces_memory_deadline_cancellation_and_host_death() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "outside fixture").unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Confined lifecycle</title>",
    )
    .unwrap();
    let program = fixture(outside.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (manifest, data) = install(
        profile.path(),
        &program,
        outside.path(),
        &listener.local_addr().unwrap().to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (mut host, origin) = start_command(command).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session_value = &opened["value"]["sessionId"];
    let session = session_value.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    for (turn, raw_tool) in [
        ("memory", "memory"),
        ("deadline", "wait"),
        ("cancel", "wait"),
        ("host-death", "wait"),
    ] {
        let tool = format!("mcp__external_fixture__{raw_tool}");
        let loaded = load(&origin, session, &mut calls, &tool, turn).await;
        let observed = process(&data);
        if raw_tool == "wait" {
            let _ = fs::remove_file(data.join("waiting.txt"));
        }
        mcp::tool_call(&loaded, turn, &tool, json!({})).await;
        let approval = mcp::pending(&mut mux).await;
        assert_eq!(
            mcp::approval(&origin, &approval, "allowed-once", session_value).await,
            json!({"accepted":true})
        );
        match turn {
            "memory" => {
                let answer = next(&mut calls).await;
                assert!(answer.payload["messages"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()["content"]
                    .as_str()
                    .unwrap()
                    .contains("memory refused: true"));
                answer.finish().await;
                ended(&mut mux).await;
            }
            "deadline" => {
                waiting(&data).await;
                let answer = next(&mut calls).await;
                assert_eq!(
                    answer.payload["messages"]
                        .as_array()
                        .unwrap()
                        .last()
                        .unwrap()["content"],
                    "MCP tool failed, timed out or was canceled"
                );
                stopped(&observed).await;
                answer.finish().await;
                ended(&mut mux).await;
                fs::write(
                    &manifest,
                    fs::read_to_string(&manifest)
                        .unwrap()
                        .replace("timeout_ms = 1000", "timeout_ms = 120000"),
                )
                .unwrap();
            }
            "cancel" => {
                waiting(&data).await;
                assert_eq!(
                    rpc(
                        &origin,
                        "session.cancel",
                        "cancel",
                        json!({"sessionId":session})
                    )
                    .await["ok"],
                    true
                );
                assert_eq!(ended(&mut mux).await["data"]["reason"]["kind"], "aborted");
                stopped(&observed).await;
            }
            "host-death" => {
                waiting(&data).await;
                host.start_kill().unwrap();
                timeout(WAIT, host.wait()).await.unwrap().unwrap();
                stopped(&observed).await;
            }
            _ => unreachable!(),
        }
    }
    fs::write(data.join("retained.txt"), "survives Host death").unwrap();
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let mut mux = socket(&origin, "events.mux").await;
    let loaded = load(&origin, session, &mut calls, TOOL, "restart").await;
    let observed = process(&data);
    assert_eq!(
        fs::read_to_string(data.join("retained.txt")).unwrap(),
        "survives Host death"
    );
    loaded.finish().await;
    ended(&mut mux).await;
    stop(child).await;
    stopped(&observed).await;
}

#[tokio::test]
async fn managed_external_windows_capabilities_require_a_declared_grant_and_revoke_the_live_token()
{
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let private = PrivateRegistryKey::new();
    fs::write(outside.path().join("secret.txt"), "outside fixture").unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Declared Windows capability</title>",
    )
    .unwrap();
    let program = fixture(outside.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (manifest, data) = install(
        profile.path(),
        &program,
        outside.path(),
        &listener.local_addr().unwrap().to_string(),
    );
    let mut document: toml::Value =
        toml::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    document["args"]
        .as_array_mut()
        .unwrap()
        .push(toml::Value::String(private.name.clone()));
    document["permissions"].as_table_mut().unwrap().insert(
        "windows_capabilities".into(),
        toml::Value::Array(vec![toml::Value::String("registryRead".into())]),
    );
    fs::write(&manifest, toml::to_string(&document).unwrap()).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session_value = &opened["value"]["sessionId"];
    let session = session_value.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    for turn in ["registry-read", "registry-revoked", "registry-none"] {
        let loaded = load(&origin, session, &mut calls, TOOL, turn).await;
        mcp::tool_call(&loaded, turn, TOOL, json!({})).await;
        let approval = mcp::pending(&mut mux).await;
        assert_eq!(
            approval["payload"]["reason"]
                .as_str()
                .unwrap()
                .contains("Windows registry access"),
            turn != "registry-none"
        );
        if turn == "registry-revoked" {
            document["permissions"]["windows_capabilities"] = toml::Value::Array(Vec::new());
            fs::write(&manifest, toml::to_string(&document).unwrap()).unwrap();
        }
        assert_eq!(
            mcp::approval(&origin, &approval, "allowed-once", session_value).await,
            json!({"accepted":true})
        );
        let answer = next(&mut calls).await;
        let text = answer.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap();
        if turn == "registry-revoked" {
            assert_eq!(
                text,
                "MCP server settings changed. Search for the tool again."
            );
        } else {
            let report: Value = serde_json::from_str(text).unwrap();
            assert_eq!(report["systemRegistryRead"], turn == "registry-read");
            assert_eq!(report["privateRegistryDenied"], true);
            assert_eq!(report["networkDenied"], true);
        }
        assert_eq!(
            fs::read_to_string(data.join("invocations.txt")).unwrap(),
            if turn == "registry-none" { "2" } else { "1" }
        );
        answer.finish().await;
        ended(&mut mux).await;
    }
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    let saved: Vec<_> = history_events(&history)
        .iter()
        .filter_map(|event| {
            let message = &event["data"]["message"];
            let call = message["source"]["callId"].as_str()?;
            if !matches!(call, "registry-read" | "registry-revoked" | "registry-none") {
                return None;
            }
            let result = &message["content"][0];
            let text = result["content"][0]["text"].as_str().unwrap();
            let payload = if call == "registry-revoked" {
                json!(text)
            } else {
                serde_json::from_str(text).unwrap()
            };
            Some(json!([call, result["isError"], payload]))
        })
        .collect();
    assert_eq!(
        json!(saved),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-external-registry.json"))
            .unwrap()
    );
    for (index, invalid) in [
        vec!["internetClient"],
        vec!["S-1-15-3-1"],
        vec!["registryRead", "registryRead"],
    ]
    .into_iter()
    .enumerate()
    {
        let mut rejected = document.clone();
        rejected["permissions"]["windows_capabilities"] = toml::Value::Array(
            invalid
                .iter()
                .map(|name| toml::Value::String((*name).into()))
                .collect(),
        );
        fs::write(&manifest, toml::to_string(&rejected).unwrap()).unwrap();
        assert_eq!(
            rpc(
                &origin,
                "session.prompt",
                &format!("invalid-{index}"),
                prompt(session, "reject unsupported platform authority")
            )
            .await["ok"],
            true
        );
        let end = ended(&mut mux).await;
        assert_eq!(end["data"]["reason"]["kind"], "error");
        assert!(calls.try_recv().is_err());
        assert_eq!(
            fs::read_to_string(data.join("invocations.txt")).unwrap(),
            "2"
        );
    }
    stop(child).await;
}
