//! Check native Feishu account phases with a local fixed-argv vendor executable.

use super::*;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

const ACCOUNT: &str = "feishu";
const SETUP: &str = "https://accounts.feishu.cn/fixture-setup";
const LOGIN: &str = "https://accounts.feishu.cn/fixture-login";
const PRIVATE_MARKERS: [&str; 4] = [
    "PRIVATE_EXPECTED_OPEN_ID",
    "PRIVATE_OTHER_OPEN_ID",
    "PRIVATE_STALE_OPEN_ID",
    "PRIVATE_VENDOR_FAILURE_MUST_NOT_ENTER_PUBLIC_HISTORY",
];

fn fixture(profile: &Path, vendor: &Path) -> PathBuf {
    let bin = vendor.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let source = vendor.join("feishu-fixture.rs");
    fs::write(&source, include_str!("feishu-cli-fixture.rs")).unwrap();
    let program = bin.join(if cfg!(windows) {
        "lark-cli.exe"
    } else {
        "lark-cli"
    });
    let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let mut command = std::process::Command::new(compiler);
    command
        .arg(&source)
        .args(["--edition=2021", "-o"])
        .arg(&program);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    private_document(
        &profile.join("settings.yaml"),
        &json!({
            "cli-accounts":{"commandTimeoutMs":3000,"feishu":{"binDir":bin}}
        })
        .to_string(),
    );
    program
}

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        web.join("index.html"),
        "<title>Feishu local account fixture</title>",
    )
    .unwrap();
    start_host(profile, web, endpoint).await
}

fn public(value: &Value) {
    let text = value.to_string();
    for marker in PRIVATE_MARKERS {
        assert!(
            !text.contains(marker),
            "private CLI identity escaped: {marker}"
        );
    }
}

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    public(&result);
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn list(origin: &str) -> Value {
    call(origin, "connectorAccounts/list", json!({})).await
}

fn account(snapshot: &Value) -> &Value {
    let rows = snapshot["accounts"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{snapshot}");
    assert_eq!(rows[0]["id"], ACCOUNT);
    assert_eq!(rows[0]["packageName"], "@deepseek-ai/dsh-feishu");
    public(snapshot);
    &rows[0]
}

async fn begin(origin: &str, operation: &str, confirmed: bool) -> Value {
    let mut payload = json!({"id":ACCOUNT,"operation":operation});
    if confirmed {
        payload["confirmed"] = json!(true);
    }
    call(origin, "connectorAccounts/start", payload).await
}

async fn settled(origin: &str, operation: &str, status: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let snapshot = list(origin).await;
            let account = account(&snapshot);
            if account["active"].is_null()
                && account["lastOutcome"]["operation"] == operation
                && account["lastOutcome"]["status"] == status
            {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn offered(origin: &str, expected: &str, stage: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let snapshot = list(origin).await;
            let active = &account(&snapshot)["active"];
            if active["authorizationUrl"] == expected {
                assert_eq!(active["stage"], stage);
                assert_eq!(active["cancellable"], true);
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

fn commands(profile: &Path) -> Vec<String> {
    fs::read_to_string(profile.join("feishu-fixture-calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn mode(profile: &Path, value: &str) {
    fs::write(profile.join("feishu-fixture-mode"), value).unwrap();
}

async fn denied(origin: &str, operation: &str) {
    let result = rpc(
        origin,
        "connectorAccounts/start",
        "requires-confirmation",
        json!({"id":ACCOUNT,"operation":operation}),
    )
    .await;
    public(&result);
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["code"], "confirmation-required");
}

#[cfg(windows)]
fn running(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            assert_eq!(GetLastError(), 87);
            return false;
        }
        let mut exit = 0;
        let observed = GetExitCodeProcess(handle, &mut exit);
        CloseHandle(handle);
        assert_ne!(observed, 0);
        exit == 259
    }
}

#[cfg(target_os = "linux")]
fn running(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, fields)| !fields.trim_start().starts_with('Z'))
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn running(pid: u32) -> bool {
    let output = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .unwrap();
    let state = String::from_utf8(output.stdout).unwrap();
    !state.trim().is_empty() && !state.trim_start().starts_with('Z')
}

async fn pid(profile: &Path) -> u32 {
    timeout(WAIT, async {
        loop {
            if let Ok(value) = fs::read_to_string(profile.join("feishu-fixture-pid")) {
                if let Ok(pid) = value.trim().parse() {
                    return pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn stopped(pid: u32) {
    timeout(WAIT, async {
        while running(pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn feishu_links_an_app_verifies_login_and_confirms_changes_before_commands() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let vendor = tempfile::tempdir().unwrap();
    fixture(profile.path(), vendor.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    assert_eq!(account(&list(&origin).await)["state"], "unchecked");
    begin(&origin, "check", false).await;
    let empty = settled(&origin, "check", "succeeded").await;
    assert_eq!(account(&empty)["state"], "unconfigured");
    assert!(account(&empty)["appId"].is_null());
    mode(profile.path(), "hold-config");
    begin(&origin, "link-app", false).await;
    offered(&origin, SETUP, "configuring").await;
    fs::write(
        profile.path().join("feishu-fixture-release"),
        "release setup",
    )
    .unwrap();
    let linked = settled(&origin, "link-app", "succeeded").await;
    assert_eq!(account(&linked)["state"], "signed-out");
    assert_eq!(account(&linked)["appId"], "cli_fixture_app");
    assert_eq!(
        commands(profile.path()),
        [
            "auth status --verify --json",
            "config init --new",
            "auth status --verify --json"
        ]
    );
    let replacement = account(&linked)["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|operation| operation["id"] == "link-app")
        .unwrap();
    assert_eq!(replacement["confirmation"], "replace-app");
    let before = commands(profile.path());
    denied(&origin, "link-app").await;
    assert_eq!(commands(profile.path()), before);
    fs::remove_file(profile.path().join("feishu-fixture-release")).unwrap();
    mode(profile.path(), "hold-login");
    begin(&origin, "sign-in", false).await;
    offered(&origin, LOGIN, "authorizing").await;
    fs::write(
        profile.path().join("feishu-fixture-release"),
        "release login",
    )
    .unwrap();
    let connected = settled(&origin, "sign-in", "succeeded").await;
    assert_eq!(account(&connected)["state"], "connected");
    assert_eq!(account(&connected)["userName"], "Fixture User");
    assert_eq!(account(&connected)["appId"], "cli_fixture_app");
    let before = commands(profile.path());
    denied(&origin, "sign-out").await;
    assert_eq!(commands(profile.path()), before);
    begin(&origin, "sign-out", true).await;
    let signed_out = settled(&origin, "sign-out", "succeeded").await;
    assert_eq!(account(&signed_out)["state"], "signed-out");
    assert!(account(&signed_out)["userName"].is_null());
    assert_eq!(
        &commands(profile.path())[before.len()..],
        ["auth logout --json", "auth status --verify --json"]
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn feishu_accepts_partial_permission_login_and_publishes_actual_mismatched_identity() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let vendor = tempfile::tempdir().unwrap();
    fixture(profile.path(), vendor.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    fs::write(profile.path().join("feishu-fixture-state"), "signed-out").unwrap();
    begin(&origin, "check", false).await;
    settled(&origin, "check", "succeeded").await;
    mode(profile.path(), "exit3");
    begin(&origin, "sign-in", false).await;
    let partial = settled(&origin, "sign-in", "succeeded").await;
    assert_eq!(account(&partial)["state"], "connected");
    begin(&origin, "sign-out", true).await;
    settled(&origin, "sign-out", "succeeded").await;
    mode(profile.path(), "mismatch");
    begin(&origin, "sign-in", false).await;
    let mismatch = settled(&origin, "sign-in", "failed").await;
    assert_eq!(account(&mismatch)["state"], "connected");
    assert_eq!(account(&mismatch)["userName"], "Actual Other User");
    assert_eq!(account(&mismatch)["appId"], "cli_fixture_app");
    assert_eq!(
        commands(profile.path()).last().unwrap(),
        "auth status --verify --json"
    );
    fs::write(profile.path().join("feishu-fixture-state"), "unverified").unwrap();
    begin(&origin, "check", false).await;
    let unverified = settled(&origin, "check", "succeeded").await;
    assert_eq!(account(&unverified)["state"], "unverified");
    assert!(account(&unverified)["userName"].is_null());
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn feishu_cancelled_login_releases_its_process_without_publishing_a_user() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let vendor = tempfile::tempdir().unwrap();
    fixture(profile.path(), vendor.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    fs::write(profile.path().join("feishu-fixture-state"), "signed-out").unwrap();
    begin(&origin, "check", false).await;
    settled(&origin, "check", "succeeded").await;
    mode(profile.path(), "hold-login");
    begin(&origin, "sign-in", false).await;
    let active = offered(&origin, LOGIN, "authorizing").await;
    let owned = pid(profile.path()).await;
    assert!(running(owned));
    call(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":account(&active)["active"]["id"]}),
    )
    .await;
    let cancelled = settled(&origin, "sign-in", "cancelled").await;
    assert_eq!(account(&cancelled)["state"], "signed-out");
    assert!(account(&cancelled)["userName"].is_null());
    assert_eq!(
        commands(profile.path()),
        ["auth status --verify --json", "auth login --json"]
    );
    stopped(owned).await;
    assert_eq!(
        fs::read_to_string(profile.path().join("feishu-fixture-state")).unwrap(),
        "signed-out"
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn feishu_registration_is_shared_across_presets_and_its_skill_uses_logged_cli_context() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let vendor = tempfile::tempdir().unwrap();
    let executable = fixture(profile.path(), vendor.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let before = call(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let modules = before["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["moduleName"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        modules
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        modules.len()
    );
    assert_eq!(
        modules
            .iter()
            .filter(|module| **module == "hydra-native:cli-accounts")
            .count(),
        1
    );
    for preset in ["standard", "chat", "code", "minimal", "cordis"] {
        call(
            &origin,
            "session.create",
            json!({"sessionId":format!("feishu-{preset}"),"cwd":web.path(),"agentPreset":preset}),
        )
        .await;
        assert_eq!(
            call(
                &origin,
                "pluginInventory/list",
                json!({"args":{"request":{}}})
            )
            .await,
            before
        );
        assert_eq!(account(&list(&origin).await)["state"], "unchecked");
    }
    assert!(commands(profile.path()).is_empty());
    let session = "feishu-standard";
    let skill = call(&origin, "skill.list", json!({"sessionId":session})).await;
    assert_eq!(
        skill["skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["name"] == "feishu")
            .count(),
        1
    );
    call(
        &origin,
        "session.prompt",
        prompt(session, "/feishu Locate the installed CLI before using it."),
    )
    .await;
    let model = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    public(&model.payload);
    let response = rpc(
        &origin,
        "session.history",
        "feishu-model-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    let rows = history_events(&response);
    let context = rows
        .iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["source"]["plugin"] == "hydra-native:cli-accounts"
        })
        .unwrap();
    let sections = context["data"]["source"]["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0]["name"], "feishu:cli");
    assert!(sections[0]["text"]
        .as_str()
        .unwrap()
        .contains(executable.to_str().unwrap()));
    let wire = model.payload.to_string();
    assert!(wire.contains("lark-cli"));
    assert!(
        model.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("<skill_content name=\"feishu\">"))
            }),
        "{wire}"
    );
    model
        .answer("The Feishu skill uses the registered CLI path.")
        .await;
    timeout(WAIT, async {
        loop {
            let response = rpc(
                &origin,
                "session.history",
                "feishu-ended",
                json!({"sessionId":session,"maxMessages":1000}),
            )
            .await;
            let events = history_events(&response);
            if events.iter().any(|event| event["type"] == "turn/end") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-feishu.json")).unwrap();
    assert_eq!(
        json!({"account":"feishu","packageName":account(&list(&origin).await)["packageName"],
        "plugin":context["data"]["source"]["plugin"],"sections":["feishu:cli"],"skill":"feishu",
        "presets":5,"registryShared":true,"privateIdentityVisible":false,"modelRequests":1}),
        expected
    );
    assert!(commands(profile.path()).is_empty());
    stop(child).await;
}
