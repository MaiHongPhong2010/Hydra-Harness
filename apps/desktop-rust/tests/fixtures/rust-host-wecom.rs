//! Confirm WeCom binding through the assembled account registry and a local vendor executable.

use super::*;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

const ACCOUNT: &str = "wecom";
const AUTHORIZATION: &str = "https://work.weixin.qq.com/fixture-qr";
const PRIVATE_OUTPUT: &str = "PRIVATE_VENDOR_FAILURE_MUST_NOT_ENTER_PUBLIC_HISTORY";

fn fixture(profile: &Path, vendor: &Path) -> PathBuf {
    let bin = vendor.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let source = vendor.join("wecom-fixture.rs");
    fs::write(&source, include_str!("wecom-cli-fixture.rs")).unwrap();
    let program = bin.join(if cfg!(windows) {
        "wecom-cli.exe"
    } else {
        "wecom-cli"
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
    let skill = vendor.join("skills/wecomcli-shared");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: wecomcli-shared\ndescription: Use the local WeCom fixture CLI.\n---\nUse the registered WeCom executable.\n").unwrap();
    private_document(
        &profile.join("settings.yaml"),
        &json!({
            "cli-accounts":{"commandTimeoutMs":3000,"wecom":{"binDir":bin,"skillsDir":vendor}}
        })
        .to_string(),
    );
    program
}

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        web.join("index.html"),
        "<title>WeCom local account fixture</title>",
    )
    .unwrap();
    start_host(profile, web, endpoint).await
}

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn list(origin: &str) -> Value {
    call(origin, "connectorAccounts/list", json!({})).await
}

fn account(snapshot: &Value) -> &Value {
    let rows = snapshot["accounts"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{snapshot}");
    let account = &rows[0];
    assert_eq!(account["id"], ACCOUNT);
    assert_eq!(account["packageName"], "@deepseek-ai/dsh-wecom");
    assert!(!snapshot.to_string().contains(PRIVATE_OUTPUT));
    account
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

async fn begin(origin: &str, operation: &str, confirmed: bool) -> Value {
    let mut payload = json!({"id":ACCOUNT,"operation":operation});
    if confirmed {
        payload["confirmed"] = json!(true);
    }
    call(origin, "connectorAccounts/start", payload).await
}

async fn offered(origin: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let snapshot = list(origin).await;
            if account(&snapshot)["active"]["authorizationUrl"] == AUTHORIZATION {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn file(profile: &Path, name: &str) -> String {
    timeout(WAIT, async {
        loop {
            if let Ok(value) = fs::read_to_string(profile.join(name)) {
                if !value.is_empty() {
                    return value;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

fn commands(profile: &Path) -> Vec<String> {
    fs::read_to_string(profile.join("wecom-fixture-calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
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
            assert_eq!(GetLastError(), 87, "query owned vendor process {pid}");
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
async fn wecom_checks_status_and_confirms_replacement_before_any_binding_command() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let vendor = tempfile::tempdir().unwrap();
    fixture(profile.path(), vendor.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let unchecked = list(&origin).await;
    assert_eq!(account(&unchecked)["state"], "unchecked");
    assert_eq!(
        account(&unchecked)["operations"].as_array().unwrap().len(),
        1
    );
    let unchecked_connect = rpc(
        &origin,
        "connectorAccounts/start",
        "check-before-binding",
        json!({"id":ACCOUNT,"operation":"connect"}),
    )
    .await;
    assert_eq!(unchecked_connect["ok"], false);
    assert_eq!(unchecked_connect["error"]["code"], "check-required");
    assert!(commands(profile.path()).is_empty());
    begin(&origin, "check", false).await;
    assert_eq!(
        account(&settled(&origin, "check", "succeeded").await)["state"],
        "disconnected"
    );
    assert_eq!(commands(profile.path()), ["auth show"]);
    begin(&origin, "connect", false).await;
    let connected = settled(&origin, "connect", "succeeded").await;
    assert_eq!(account(&connected)["state"], "connected");
    assert_eq!(account(&connected)["botId"], "fixture-bot-123");
    let connect = account(&connected)["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|operation| operation["id"] == "connect")
        .unwrap();
    assert_eq!(connect["confirmation"], "replace-bot");
    let before = commands(profile.path());
    let refused = rpc(
        &origin,
        "connectorAccounts/start",
        "replace-needs-confirmation",
        json!({"id":ACCOUNT,"operation":"connect"}),
    )
    .await;
    assert_eq!(refused["ok"], false);
    assert_eq!(refused["error"]["code"], "confirmation-required");
    assert_eq!(commands(profile.path()), before);
    assert!(account(&list(&origin).await)["active"].is_null());

    fs::write(profile.path().join("wecom-fixture-mode"), "no-confirm").unwrap();
    begin(&origin, "connect", true).await;
    let unconfirmed = settled(&origin, "connect", "failed").await;
    assert_eq!(
        account(&unconfirmed)["lastOutcome"]["error"]["code"],
        "authorization-not-confirmed"
    );
    assert_eq!(account(&unconfirmed)["state"], "disconnected");
    assert!(account(&unconfirmed)["botId"].is_null());
    assert_eq!(
        &commands(profile.path())[before.len()..],
        ["auth init --noninteractive --no-browser", "auth show"]
    );
    fs::write(profile.path().join("wecom-fixture-mode"), "fail").unwrap();
    let before_failure = commands(profile.path()).len();
    begin(&origin, "connect", false).await;
    let failed = settled(&origin, "connect", "failed").await;
    assert_eq!(
        account(&failed)["lastOutcome"]["error"]["code"],
        "command-failed"
    );
    assert_eq!(account(&failed)["lastOutcome"]["error"]["exitCode"], 7);
    assert_eq!(commands(profile.path()).len(), before_failure + 1);
    assert_eq!(account(&failed)["state"], "disconnected");
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn wecom_binding_links_are_restricted_and_cancellation_joins_the_vendor_process() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let vendor = tempfile::tempdir().unwrap();
    fixture(profile.path(), vendor.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    fs::write(profile.path().join("wecom-fixture-mode"), "hold").unwrap();
    begin(&origin, "check", false).await;
    settled(&origin, "check", "succeeded").await;
    begin(&origin, "connect", false).await;
    let offered = offered(&origin).await;
    let active = &account(&offered)["active"];
    assert_eq!(active["stage"], "authorizing");
    assert_eq!(active["cancellable"], true);
    let pid = file(profile.path(), "wecom-fixture-pid")
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    assert!(running(pid));
    call(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":active["id"]}),
    )
    .await;
    let cancelled = settled(&origin, "connect", "cancelled").await;
    assert!(account(&cancelled)["active"].is_null());
    assert_eq!(
        commands(profile.path()),
        ["auth show", "auth init --noninteractive --no-browser"]
    );
    stopped(pid).await;

    fs::remove_file(profile.path().join("wecom-fixture-pid")).unwrap();
    fs::remove_file(profile.path().join("wecom-fixture-link-emitted")).unwrap();
    fs::write(profile.path().join("wecom-fixture-mode"), "unsafe").unwrap();
    begin(&origin, "connect", false).await;
    let unsafe_pid = file(profile.path(), "wecom-fixture-pid")
        .await
        .trim()
        .parse::<u32>()
        .unwrap();
    file(profile.path(), "wecom-fixture-link-emitted").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rejected = list(&origin).await;
    assert_eq!(account(&rejected)["active"]["stage"], "authorizing");
    assert!(account(&rejected)["active"]["authorizationUrl"].is_null());
    call(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":account(&rejected)["active"]["id"]}),
    )
    .await;
    settled(&origin, "connect", "cancelled").await;
    stopped(unsafe_pid).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "wecom-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    history_events(&result)
}

#[tokio::test]
async fn prepared_wecom_has_one_account_and_a_durable_model_visible_cli_reference() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let vendor = tempfile::tempdir().unwrap();
    let executable = fixture(profile.path(), vendor.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    begin(&origin, "check", false).await;
    settled(&origin, "check", "succeeded").await;
    let session = "wecom-context";
    call(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":web.path(),"agentPreset":"chat"}),
    )
    .await;
    call(
        &origin,
        "session.prompt",
        prompt(session, "Locate the prepared WeCom CLI."),
    )
    .await;
    let model = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let rows = history(&origin, session).await;
    let reference = rows
        .iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["source"]["plugin"] == "hydra-native:cli-accounts"
        })
        .unwrap();
    let sections = reference["data"]["source"]["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0]["name"], "wecom:cli");
    assert!(sections[0]["text"]
        .as_str()
        .unwrap()
        .contains(executable.to_str().unwrap()));
    assert!(model.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["content"]
                .as_str()
                .is_some_and(|text| text.contains("wecom-cli") && text.contains("WeCom"))
        }));
    assert!(!model.payload.to_string().contains(PRIVATE_OUTPUT));
    model
        .answer("The prepared WeCom CLI has a registered path.")
        .await;
    timeout(WAIT, async {
        loop {
            if history(&origin, session)
                .await
                .iter()
                .any(|row| row["type"] == "turn/end")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-wecom.json")).unwrap();
    assert_eq!(
        json!({"account":"wecom","packageName":account(&list(&origin).await)["packageName"],
        "plugin":reference["data"]["source"]["plugin"],"sections":[sections[0]["name"].clone()],
        "registeredAccounts":1,"modelRequests":1,"privateVendorOutputVisible":false}),
        expected
    );
    stop(child).await;
}
