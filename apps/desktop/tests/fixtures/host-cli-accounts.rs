//! Exercise connector account operations and their logged CLI paths through the native Host.

use super::*;

const PLUGIN: &str = "hydra-native:cli-accounts";
const ACCOUNT: &str = "fixture-vendor";
const PRIVATE_ARGUMENT: &str = "CLI_PRIVATE_ARGUMENT_MUST_NOT_ENTER_PUBLIC_HISTORY";
const AUTHORIZATION: &str = "https://auth.example.test/connect?code=fixture";

fn executable() -> PathBuf {
    #[cfg(windows)]
    let path = super::shell::shell_path();
    #[cfg(not(windows))]
    let path = PathBuf::from("/bin/sh");
    assert!(path.is_file(), "the platform shell must be installed");
    path.canonicalize().unwrap()
}

fn fixture(root: &Path) -> PathBuf {
    let path = root.join(if cfg!(windows) {
        "vendor.ps1"
    } else {
        "vendor.sh"
    });
    let script = if cfg!(windows) {
        r#"param([string]$Mode, [string]$Root, [string]$PrivateArgument)
$ErrorActionPreference = 'Stop'
$state = Join-Path $Root 'connected'
[IO.File]::WriteAllText((Join-Path $Root 'extra-count'), [string]$args.Count)
if ($Mode -eq 'check') {
  if (Test-Path -LiteralPath (Join-Path $Root 'broken')) { exit 7 }
  if (Test-Path -LiteralPath $state) { exit 0 }
  exit 1
}
[IO.File]::WriteAllText((Join-Path $Root 'pid'), [string]$PID)
if ($Mode -eq 'connect') {
  Write-Output '{"authorizationUrl":"https://auth.example.test/connect?code=fixture"}'
  while (-not (Test-Path -LiteralPath (Join-Path $Root 'release'))) { Start-Sleep -Milliseconds 20 }
  [IO.File]::WriteAllText($state, 'connected')
  Write-Output '{"state":"connected"}'
  exit 0
}
if ($Mode -eq 'unsafe') {
  Write-Output 'https://untrusted.example.test/private'
  Write-Output 'http://auth.example.test/private'
  Write-Output 'https://user:password@auth.example.test/private'
}
while ($true) { Start-Sleep -Milliseconds 20 }
"#
    } else {
        r#"mode=$1
root=$2
printf '%s' "$#" > "$root/extra-count"
if [ "$mode" = check ]; then
  if [ -f "$root/broken" ]; then exit 7; fi
  if [ -f "$root/connected" ]; then exit 0; fi
  exit 1
fi
printf '%s' "$$" > "$root/pid"
if [ "$mode" = connect ]; then
  printf '%s\n' '{"authorizationUrl":"https://auth.example.test/connect?code=fixture"}'
  while [ ! -f "$root/release" ]; do /bin/sleep 0.02; done
  printf connected > "$root/connected"
  printf '%s\n' '{"state":"connected"}'
  exit 0
fi
if [ "$mode" = unsafe ]; then
  printf '%s\n' 'https://untrusted.example.test/private' 'http://auth.example.test/private' 'https://user:password@auth.example.test/private'
fi
while :; do /bin/sleep 0.02; done
"#
    };
    private_document(&path, script);
    path
}

fn arguments(script: &Path, root: &Path, mode: &str) -> Vec<String> {
    let mut args = if cfg!(windows) {
        ["-NoLogo", "-NoProfile", "-NonInteractive", "-File"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    args.extend([
        script.to_str().unwrap().to_owned(),
        mode.to_owned(),
        root.to_str().unwrap().to_owned(),
        PRIVATE_ARGUMENT.to_owned(),
    ]);
    args
}

fn registration(root: &Path) -> Value {
    let script = fixture(root);
    let operation = |mode: &str, wait: bool, result: Value| {
        json!({"label":mode,"args":arguments(&script,root,mode),
            "waitForUser":wait,"cancellable":true,"result":result})
    };
    json!({"id":ACCOUNT,"packageName":"@fixture/vendor","title":"Fixture vendor account",
    "hint":"Vendor-managed credentials.","program":"fixture-vendor","executable":executable(),
    "authorizationHosts":["auth.example.test"],"operations":{
        "check":operation("check",false,json!({"type":"exit-codes","connected":0,"disconnected":1})),
        "connect":operation("connect",true,json!({"type":"json"})),
        "unsafe":operation("unsafe",true,json!({"type":"json"})),
        "timeout":operation("timeout",false,json!({"type":"json"}))
    }})
}

fn configure(profile: &Path, accounts: Value) {
    private_document(
        &profile.join("settings.yaml"),
        &json!({"cli-accounts":{"commandTimeoutMs":3000,"accounts":accounts}}).to_string(),
    );
}

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    fs::write(web.join("index.html"), "<title>Connector accounts</title>").unwrap();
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
    let accounts = snapshot["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1, "{snapshot}");
    let row = &accounts[0];
    assert_eq!(row["id"], ACCOUNT);
    assert_eq!(row["packageName"], "@fixture/vendor");
    assert!(!snapshot.to_string().contains(PRIVATE_ARGUMENT));
    row
}

async fn settled(origin: &str, operation: &str, status: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let snapshot = list(origin).await;
            let row = account(&snapshot);
            if row["active"].is_null() {
                let outcome = &row["lastOutcome"];
                assert_eq!(outcome["operation"], operation);
                assert_eq!(
                    outcome["status"], status,
                    "{operation} settled with error {} and exit code {}",
                    outcome["error"]["code"], outcome["error"]["exitCode"]
                );
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("connector {operation} remained active while waiting for {status}"))
}

async fn begin(origin: &str, operation: &str) -> Value {
    call(
        origin,
        "connectorAccounts/start",
        json!({"id":ACCOUNT,"operation":operation}),
    )
    .await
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

#[cfg(windows)]
fn running(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            assert_eq!(GetLastError(), 87, "query owned process {pid}");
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

async fn pid(root: &Path) -> u32 {
    timeout(WAIT, async {
        loop {
            if let Ok(value) = fs::read_to_string(root.join("pid")) {
                if let Ok(pid) = value.trim().parse::<u32>() {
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
async fn empty_connector_registry_and_duplicate_account_admission_are_explicit() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    assert_eq!(list(&origin).await, json!({"accounts":[]}));
    let inventory = call(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    assert_eq!(
        inventory["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["moduleName"] == PLUGIN)
            .count(),
        1
    );
    let blocked = reqwest::Client::builder().no_proxy().build().unwrap()
        .post(format!("{origin}/api/connectorAccounts/list"))
        .header("Origin", "https://remote.example.test")
        .json(&json!({"type":"client-request","method":"connectorAccounts/list","rpcId":"remote","payload":{}}))
        .send().await.unwrap();
    assert_eq!(blocked.status(), reqwest::StatusCode::FORBIDDEN);
    assert!(calls.try_recv().is_err());
    stop(child).await;

    let root = tempfile::tempdir().unwrap();
    let row = registration(root.path());
    configure(profile.path(), json!([row.clone(), row]));
    let output = timeout(
        WAIT,
        host_command(profile.path(), web.path(), &endpoint).output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("hydra web:"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(PRIVATE_ARGUMENT));
}

#[tokio::test]
async fn connector_operations_serialize_cancel_recheck_and_restrict_authorization_links() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    configure(profile.path(), json!([registration(root.path())]));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    begin(&origin, "check").await;
    let checked = settled(&origin, "check", "succeeded").await;
    assert_eq!(account(&checked)["state"], "disconnected");
    begin(&origin, "connect").await;
    let first_offer = offered(&origin).await;
    let active = &account(&first_offer)["active"];
    let first = active["id"].as_str().unwrap().to_owned();
    assert_eq!(active["operation"], "connect");
    assert_eq!(active["cancellable"], true);
    let child_pid = pid(root.path()).await;
    assert!(running(child_pid));
    let busy = rpc(
        &origin,
        "connectorAccounts/start",
        "busy",
        json!({"id":ACCOUNT,"operation":"check"}),
    )
    .await;
    assert_eq!(busy["ok"], false);
    assert_eq!(account(&list(&origin).await)["active"]["id"], first);
    let stale = rpc(
        &origin,
        "connectorAccounts/cancel",
        "stale",
        json!({"id":ACCOUNT,"operationId":uuid::Uuid::new_v4()}),
    )
    .await;
    assert_eq!(stale["ok"], false);
    assert_eq!(account(&list(&origin).await)["active"]["id"], first);
    call(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":first}),
    )
    .await;
    let cancelled = settled(&origin, "connect", "cancelled").await;
    assert_eq!(account(&cancelled)["state"], "disconnected");
    stopped(child_pid).await;

    begin(&origin, "connect").await;
    let second = offered(&origin).await;
    assert_ne!(account(&second)["active"]["id"], first);
    fs::write(root.path().join("release"), "release local fixture").unwrap();
    let connected = settled(&origin, "connect", "succeeded").await;
    assert_eq!(account(&connected)["state"], "connected");
    fs::write(root.path().join("broken"), "fixture check failure").unwrap();
    begin(&origin, "check").await;
    let failed = settled(&origin, "check", "failed").await;
    assert_eq!(account(&failed)["state"], "connected");
    assert_eq!(account(&failed)["lastOutcome"]["error"]["exitCode"], 7);
    fs::remove_file(root.path().join("broken")).unwrap();
    begin(&origin, "check").await;
    assert_eq!(
        account(&settled(&origin, "check", "succeeded").await)["state"],
        "connected"
    );

    fs::remove_file(root.path().join("pid")).unwrap();
    begin(&origin, "unsafe").await;
    let unsafe_pid = pid(root.path()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let unsafe_view = list(&origin).await;
    assert!(account(&unsafe_view)["active"]["authorizationUrl"].is_null());
    let operation = account(&unsafe_view)["active"]["id"].clone();
    call(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":operation}),
    )
    .await;
    settled(&origin, "unsafe", "cancelled").await;
    stopped(unsafe_pid).await;
    fs::remove_file(root.path().join("pid")).unwrap();
    begin(&origin, "timeout").await;
    let timed_out_pid = pid(root.path()).await;
    let timed_out = settled(&origin, "timeout", "failed").await;
    assert_eq!(
        account(&timed_out)["lastOutcome"]["error"]["code"],
        "timed-out"
    );
    stopped(timed_out_pid).await;
    assert!(calls.try_recv().is_err());

    let extra = rpc(
        &origin,
        "connectorAccounts/start",
        "extra-client-args",
        json!({"id":ACCOUNT,"operation":"check","args":["UNTRUSTED_CLIENT_ARGUMENT"]}),
    )
    .await;
    if extra["ok"] == true {
        let safe = settled(&origin, "check", "succeeded").await;
        assert_eq!(account(&safe)["state"], "connected");
        assert_eq!(
            fs::read_to_string(root.path().join("extra-count")).unwrap(),
            if cfg!(windows) { "0" } else { "3" }
        );
    }
    fs::remove_file(root.path().join("pid")).unwrap();
    begin(&origin, "unsafe").await;
    let owned = pid(root.path()).await;
    assert!(running(owned));
    stop(child).await;
    stopped(owned).await;
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "cli-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    history_events(&result)
}

fn snapshots(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "plugin"
                && event["data"]["source"]["plugin"] == PLUGIN
        })
        .cloned()
        .collect()
}

async fn completed(origin: &str, session: &str, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, session).await;
            let ends = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect::<Vec<_>>();
            if ends.len() == turns {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn registered_cli_paths_are_logged_once_and_replayed_after_a_cold_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    configure(profile.path(), json!([registration(root.path())]));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let session = "cli-context";
    call(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":web.path(),"agentPreset":"chat"}),
    )
    .await;
    call(
        &origin,
        "session.prompt",
        prompt(session, "Locate the registered vendor CLI."),
    )
    .await;
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let active = history(&origin, session).await;
    let cli = snapshots(&active);
    assert_eq!(cli.len(), 1, "{active:#?}");
    let source = &cli[0]["data"]["source"];
    assert_eq!(source["form"], "snapshot");
    assert_eq!(source["sections"][0]["name"], format!("{ACCOUNT}:cli"));
    let text = source["sections"][0]["text"].as_str().unwrap();
    assert!(text.contains("fixture-vendor"));
    assert!(text.contains(executable().to_str().unwrap()));
    assert!(!first.payload.to_string().contains(PRIVATE_ARGUMENT));
    assert!(first.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .any(|message| message["content"]
            .as_str()
            .is_some_and(|content| content.contains(text))));
    first.answer("The registered CLI path is available.").await;
    let before = completed(&origin, session, 1).await;
    assert!(!serde_json::to_string(&before)
        .unwrap()
        .contains(PRIVATE_ARGUMENT));
    stop(child).await;

    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, before);
    call(
        &origin,
        "session.prompt",
        prompt(session, "Keep using the same registered CLI."),
    )
    .await;
    let resumed = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(!resumed.payload.to_string().contains(PRIVATE_ARGUMENT));
    assert_eq!(snapshots(&history(&origin, session).await), cli);
    resumed.answer("The stored CLI context is retained.").await;
    let after = completed(&origin, session, 2).await;
    assert_eq!(snapshots(&after), cli);
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-cli-accounts.json")).unwrap();
    assert_eq!(
        json!({"plugin":PLUGIN,"sections":[format!("{ACCOUNT}:cli")],
        "snapshotsBeforeRestart":snapshots(&before).len(),"snapshotsAfterRestart":snapshots(&after).len(),
        "turns":after.iter().filter(|event| event["type"] == "turn/end").count(),
        "privateArgumentsVisible":false}),
        expected
    );
    stop(child).await;
}
