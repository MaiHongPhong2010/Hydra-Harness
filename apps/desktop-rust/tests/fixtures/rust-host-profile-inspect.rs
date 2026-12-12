//! Run the read-only data inspector without native profile admission or an installed CLI package.

use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const CREDENTIAL: &str = "PRIVATE_INSPECTION_CREDENTIAL_VALUE_f7e04";
const CONFIG: &str = "PRIVATE_INSPECTION_CONFIG_VALUE_95b1c";
const BAD_SETTINGS: &str = "PRIVATE_INSPECTION_BAD_SETTINGS_37d6e";
const BAD_WORKSPACE: &str = "PRIVATE_INSPECTION_BAD_WORKSPACE_76e23";
const ARGUMENT: &str = "PRIVATE_INSPECTION_ARG_VALUE_ee8c1";
const HUMAN: &str = "PRIVATE_INSPECTION_SOURCE_HUMAN_8416a";
const TITLE: &str = "PRIVATE_INSPECTION_SOURCE_TITLE_225d8";
const COOKIE: &[u8] = b"PRIVATE_INSPECTION_COOKIE_BYTES_713af";

fn document(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn command(home: &Path, inspect: bool) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command.arg("migrate");
    if inspect {
        command.arg("--inspect-data");
    }
    command
        .arg("--home")
        .arg(home)
        .env_clear()
        .env("TZ", "UTC")
        .env("HYDRA_HOME", home)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home)
        .env("LOCALAPPDATA", home)
        .env("TEMP", home)
        .env("TMP", home)
        .env("PATH", home.join("no-node-or-installation"))
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn run(mut command: Command) -> Output {
    let mut process = Running(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if process.0.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "read-only inspection did not finish"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    process
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    process
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();
    Output {
        status: process.0.wait().unwrap(),
        stdout,
        stderr,
    }
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(root: &Path, path: &Path, result: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            assert!(!metadata.file_type().is_symlink());
            let relative = path.strip_prefix(root).unwrap().to_owned();
            if metadata.is_dir() {
                result.insert(relative, None);
                visit(root, &path, result);
            } else {
                assert!(metadata.is_file());
                result.insert(relative, Some(fs::read(path).unwrap()));
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(root, root, &mut result);
    result
}

fn safe_output(output: &Output) {
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        for sentinel in [
            CREDENTIAL,
            CONFIG,
            BAD_SETTINGS,
            BAD_WORKSPACE,
            ARGUMENT,
            HUMAN,
            TITLE,
            "PRIVATE_INSPECTION_NAMESPACE/hidden",
            "PRIVATE_INSPECTION_BROWSER_DIRECTORY",
            "PRIVATE_INSPECTION_REFERENCE",
        ] {
            assert!(
                !text.contains(sentinel),
                "inspection exposed an input value"
            );
        }
        assert!(!text.contains(std::str::from_utf8(COOKIE).unwrap()));
    }
}

fn inspect(home: &Path, args: &[&str]) -> Value {
    let before = tree(home);
    let mut cmd = command(home, true);
    cmd.args(args);
    let output = run(cmd);
    assert_eq!(
        tree(home),
        before,
        "inspection changed the source tree or bytes"
    );
    safe_output(&output);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(home.to_str().unwrap()));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["formatVersion"], 1);
    assert_eq!(value["readyForCutover"], false);
    assert_eq!(value["sourceUnchanged"], true);
    assert!(!home.join(".hydra-rust-chat").exists());
    value
}

fn transcript(home: &Path, id: &str, valid: bool, compressed: bool) {
    let header = json!({"type":"session","version":0,"id":id,"createdAt":1,"delegationDepth":0,"agentPreset":"code"});
    let human = json!({"type":"user/message","seq":0,"time":1,"surfaceOp":"append","data":{"id":"source-human","role":"user","content":[{"type":"text","text":HUMAN}],"source":{"kind":"user","rpcId":"inspect-human"}}});
    let title = json!({"type":"session/title","seq":1,"time":2,"data":{"title":TITLE,"messageSeqs":[if valid{0}else{999}],"source":{"kind":"fallback"}}});
    let mut bytes = Vec::new();
    for row in [header, human, title] {
        if compressed {
            let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 0).unwrap();
            encoder.include_checksum(true).unwrap();
            writeln!(&mut encoder, "{row}").unwrap();
            bytes.extend(encoder.finish().unwrap());
        } else {
            writeln!(&mut bytes, "{row}").unwrap();
        }
    }
    let file = if compressed {
        "session.jsonl.zstd"
    } else {
        "session.jsonl"
    };
    document(&home.join("sessions/_no-cwd").join(id).join(file), &bytes);
}

#[test]
fn inspect_data_replays_bounded_logs_and_never_opens_a_writer_or_exposes_source_values() {
    let home = tempfile::tempdir().unwrap();
    document(
        &home.path().join("settings.yaml"),
        json!({"memory":{"enabled":false},"PRIVATE_INSPECTION_NAMESPACE/hidden":{"value":CONFIG}})
            .to_string()
            .as_bytes(),
    );
    document(
        &home.path().join(".credentials.yaml"),
        json!({"version":1,"refs":{"PRIVATE_INSPECTION_REFERENCE":CREDENTIAL},"records":{}})
            .to_string()
            .as_bytes(),
    );
    document(&home.path().join("storages/workspace.json"),br#"{"unit":{"name":"workspace","version":2},"global":{"initialized":true,"workspaceIds":[],"archivedSessionIds":[]},"tables":{"workspaces":{}}}"#);
    transcript(home.path(), "valid-source", true, true);
    transcript(home.path(), "invalid-source", false, false);
    for folder in [
        "a".repeat(32),
        "b".repeat(64),
        "PRIVATE_INSPECTION_BROWSER_DIRECTORY".into(),
    ] {
        document(
            &home
                .path()
                .join("desktop-rust/browser/agent")
                .join(folder)
                .join("Cookies"),
            COOKIE,
        );
    }
    let value = inspect(home.path(), &[]);
    assert_eq!(value["snapshotGuarantee"], "quiescent-source-required");
    assert_eq!(
        value["fingerprintScope"],
        "settings-credentials-workspace-registry-and-transcripts"
    );
    assert_eq!(value["settings"]["status"], "valid");
    assert_eq!(value["settings"]["namespaceNames"], json!(["memory"]));
    assert_eq!(value["settings"]["invalidNamespaceNames"], 1);
    assert_eq!(value["credentials"]["status"], "valid");
    assert_eq!(value["credentials"]["references"], 1);
    assert_eq!(value["credentials"]["records"], 0);
    assert_eq!(value["workspaceRegistry"]["status"], "valid");
    assert_eq!(value["workspaceRegistry"]["count"], 0);
    assert_eq!(value["sessions"]["inventoryStatus"], "valid");
    assert_eq!(value["sessions"]["discoveredFiles"], 2);
    assert_eq!(value["sessions"]["readReplaySuccess"], 1);
    assert_eq!(value["sessions"]["readReplayFailed"], 1);
    assert_eq!(value["sessions"]["effectivePresets"]["code"], 1);
    assert_eq!(value["sessions"]["effectivePresets"]["chat"], 0);
    assert_eq!(value["findings"]["session-read-replay-failed"], 1);
    for input in value["sessions"]["inputs"].as_array().unwrap() {
        assert_eq!(input["source"], "session-transcript");
        for field in ["sha256", "relativePathSha256"] {
            let digest = input[field].as_str().unwrap();
            assert_eq!(digest.len(), 64);
            assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
        assert!(input["bytes"].as_u64().unwrap() > 0);
    }
    assert_eq!(value["browser"]["status"], "enumerated-only");
    assert_eq!(value["browser"]["legacy32Directories"], 1);
    assert_eq!(value["browser"]["stable64ShapedDirectories"], 1);
    assert_eq!(value["browser"]["otherDirectories"], 1);
    assert_eq!(value["browser"]["ownership"], "unclaimed");
    assert_eq!(value["browser"]["cookieContentsRead"], false);
    for args in [["--max-log-bytes", "1"], ["--max-entries", "1"]] {
        let before = tree(home.path());
        let mut cmd = command(home.path(), true);
        cmd.args(args);
        let output = run(cmd);
        assert!(output.status.success());
        safe_output(&output);
        let limited: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(limited["sessions"]["readReplaySuccess"], 0);
        assert!(limited["findings"]["inspection-budget-exceeded"]
            .as_u64()
            .is_some_and(|count| count > 0));
        assert_eq!(limited["sourceUnchanged"], false);
        assert_eq!(tree(home.path()), before);
    }
}

#[test]
fn inspect_data_rejects_legacy_credentials_and_invalid_cli_budgets_without_migration() {
    let home = tempfile::tempdir().unwrap();
    document(
        &home.path().join(".credentials.yaml"),
        format!("PRIVATE_INSPECTION_REFERENCE: {CREDENTIAL}\n").as_bytes(),
    );
    document(
        &home.path().join("storages/workspace.json"),
        format!("{{{BAD_WORKSPACE}").as_bytes(),
    );
    for settings in [
        format!("memory: [{BAD_SETTINGS}"),
        json!({"memory":{"enabled":CONFIG}}).to_string(),
    ] {
        document(&home.path().join("settings.yaml"), settings.as_bytes());
        let value = inspect(
            home.path(),
            &["--max-log-bytes", "4096", "--max-entries", "16"],
        );
        assert_eq!(value["limits"], json!({"maxLogBytes":4096,"maxEntries":16}));
        assert_eq!(value["settings"]["status"], "invalid");
        assert_eq!(value["credentials"]["status"], "invalid");
        assert_eq!(value["credentials"]["references"], Value::Null);
        assert_eq!(value["workspaceRegistry"]["status"], "invalid");
        assert_eq!(value["findings"]["credentials-validation-failed"], 1);
    }
    for args in [
        vec!["--max-log-bytes", "0"],
        vec!["--max-entries", "0"],
        vec!["--max-log-bytes", "18446744073709551615"],
        vec!["--max-log-bytes", ARGUMENT],
        vec!["--max-entries", ARGUMENT],
        vec!["--installation", ARGUMENT],
        vec!["--profile", ARGUMENT],
        vec!["--patch", ARGUMENT],
        vec!["--agent", ARGUMENT],
        vec!["--dry-run"],
    ] {
        let before = tree(home.path());
        let mut cmd = command(home.path(), true);
        cmd.args(args);
        let output = run(cmd);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        safe_output(&output);
        assert_eq!(tree(home.path()), before);
    }
    for flag in ["--max-log-bytes", "--max-entries"] {
        let before = tree(home.path());
        let mut cmd = command(home.path(), false);
        cmd.args([flag, "1"]);
        let output = run(cmd);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        safe_output(&output);
        assert_eq!(tree(home.path()), before);
    }
    assert!(!home.path().join(".hydra-rust-chat").exists());
    assert!(!home.path().join(".credentials.yaml.lock").exists());
    assert_eq!(
        fs::read_to_string(home.path().join(".credentials.yaml")).unwrap(),
        format!("PRIVATE_INSPECTION_REFERENCE: {CREDENTIAL}\n")
    );
}

#[test]
fn inspect_data_json_snapshot_preserves_complete_redacted_read_only_report() {
    let home = tempfile::tempdir().unwrap();
    document(
        &home.path().join("settings.yaml"),
        br#"{"memory":{"enabled":false}}"#,
    );
    document(
        &home.path().join(".credentials.yaml"),
        json!({"version":1,"refs":{"PRIVATE_INSPECTION_REFERENCE":CREDENTIAL},"records":{}})
            .to_string()
            .as_bytes(),
    );
    document(&home.path().join("storages/workspace.json"), br#"{"unit":{"name":"workspace","version":2},"global":{"initialized":true,"workspaceIds":[],"archivedSessionIds":[]},"tables":{"workspaces":{}}}"#);
    let actual = inspect(home.path(), &[]);
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-profile-inspection.json")).unwrap();
    assert_eq!(
        actual,
        expected,
        "ACTUAL native-profile-inspection.json\n{}\nEND ACTUAL native-profile-inspection.json",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}
