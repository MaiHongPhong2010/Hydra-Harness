//! Exercise native profile refusal before Host writes and plugin management locks.

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const MARKER: &str = ".hydra-rust-chat";
const READY: &[u8] = b"{\"formatVersion\":1,\"runtime\":\"hydra-native\",\"state\":\"ready\"}\n";

fn command(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .env_clear()
        .env("TZ", "UTC")
        .env("HYDRA_HOME", home)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home)
        .env("LOCALAPPDATA", home)
        .env("TEMP", home)
        .env("TMP", home)
        .env("PATH", home.join("missing-bin"))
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
    let mut running = Running(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(7);
    loop {
        if running.0.try_wait().unwrap().is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "profile guard command timed out");
        thread::sleep(Duration::from_millis(10));
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    use std::io::Read;
    running
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    running
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();
    Output {
        status: running.0.wait().unwrap(),
        stdout,
        stderr,
    }
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_owned();
            if entry.file_type().unwrap().is_dir() {
                out.insert(relative, b"directory".to_vec());
                walk(root, &path, out);
            } else if relative == Path::new(".hydra-rust-chat/writer.lock") {
                out.insert(
                    relative,
                    entry.metadata().unwrap().len().to_le_bytes().to_vec(),
                );
            } else {
                out.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn initialize(home: &Path, descriptor: &[u8]) {
    fs::create_dir(home.join(MARKER)).unwrap();
    fs::write(home.join(MARKER).join("descriptor.json"), descriptor).unwrap();
    fs::write(home.join(MARKER).join("writer.lock"), b"").unwrap();
}

#[test]
fn unsupported_profiles_refuse_host_and_plugin_commands_before_any_profile_write() {
    for case in [
        "legacy",
        "unknown",
        "malformed",
        "large",
        "partial",
        "node",
        "descriptor-link",
        "writer-link",
    ] {
        let home = tempfile::tempdir().unwrap();
        match case {
            "legacy" => fs::write(home.path().join(MARKER), b"").unwrap(),
            "unknown" => initialize(
                home.path(),
                br#"{"formatVersion":2,"runtime":"hydra-native","state":"ready"}"#,
            ),
            "malformed" => initialize(home.path(), b"{"),
            "large" => initialize(home.path(), &vec![b' '; 257]),
            "partial" => fs::create_dir(home.path().join(MARKER)).unwrap(),
            "node" => fs::write(home.path().join("cordis.yml"), b"plugins: []\n").unwrap(),
            "descriptor-link" | "writer-link" => {
                initialize(home.path(), READY);
                let name = if case == "descriptor-link" {
                    "descriptor.json"
                } else {
                    "writer.lock"
                };
                fs::hard_link(
                    home.path().join(MARKER).join(name),
                    home.path().join("sentinel"),
                )
                .unwrap();
            }
            _ => unreachable!(),
        }
        // Invalid approved documents must not be reached before format validation.
        fs::write(
            home.path().join("settings.yaml"),
            b"[invalid-settings-sentinel",
        )
        .unwrap();
        fs::write(
            home.path().join(".credentials.yaml"),
            b"[invalid-credentials-sentinel",
        )
        .unwrap();
        let before = tree(home.path());
        for args in [
            vec!["jsonrpc"],
            vec!["plugins", "list"],
            vec!["plugins", "prune"],
            vec!["plugins", "external", "list"],
            vec!["plugins", "external", "revoke", "fixture"],
        ] {
            let mut cmd = command(home.path());
            cmd.args(&args);
            let result = run(cmd);
            assert!(!result.status.success(), "{case}: {args:?}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("dedicated profile"),
                "{case} {args:?}: {:?}",
                result.stderr
            );
            assert_eq!(tree(home.path()), before, "{case}: {args:?}");
            assert!(!home.path().join("native-plugin-bundles.json.lock").exists());
            assert!(!home.path().join("sessions").exists());
        }
    }
}

#[test]
fn a_ready_host_keeps_one_writer_while_plugin_management_remains_available() {
    let home = tempfile::tempdir().unwrap();
    let dist = tempfile::tempdir().unwrap();
    fs::write(
        dist.path().join("index.html"),
        "<title>Profile lease</title>",
    )
    .unwrap();
    let mut bootstrap = command(home.path());
    bootstrap.args(["plugins", "prune"]);
    let initialized = run(bootstrap);
    assert!(initialized.status.success(), "{:?}", initialized.stderr);
    assert!(home.path().join(MARKER).is_dir());
    assert_eq!(
        fs::read(home.path().join(MARKER).join("descriptor.json")).unwrap(),
        READY
    );
    let mut start = command(home.path());
    start
        .args([
            "web",
            "--no-open",
            "--host",
            "127.0.0.1",
            "--port",
            "0",
            "--frontend-dist",
        ])
        .arg(dist.path());
    let mut host = Running(start.spawn().unwrap());
    let stdout = host.0.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = thread::spawn(move || {
        let _ = send.send(BufReader::new(stdout).lines().next());
    });
    let line = receive
        .recv_timeout(Duration::from_secs(7))
        .unwrap()
        .unwrap()
        .unwrap();
    reader.join().unwrap();
    assert!(line.starts_with("hydra web: http://127.0.0.1:"), "{line}");
    let before = tree(home.path());
    let mut duplicate = command(home.path());
    duplicate.arg("jsonrpc");
    let refused = run(duplicate);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("already has a Host writer"),
        "{:?}",
        refused.stderr
    );
    assert_eq!(tree(home.path()), before);
    for args in [["plugins", "list"], ["plugins", "prune"]] {
        let mut cmd = command(home.path());
        cmd.args(args);
        let output = run(cmd);
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(tree(home.path()), before);
    }
    assert!(host.0.try_wait().unwrap().is_none());
    host.0.kill().unwrap();
    host.0.wait().unwrap();
    let mut restart = command(home.path());
    restart.arg("jsonrpc");
    let reopened = run(restart);
    assert!(reopened.status.success(), "{:?}", reopened.stderr);
}
