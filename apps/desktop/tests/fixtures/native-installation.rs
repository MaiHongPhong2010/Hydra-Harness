//! Exercise relocated native packages with isolated user data and no Node installation.

use super::*;
use serde_json::{json, Value};
use std::path::PathBuf;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader as AsyncBufReader},
    process::Command as AsyncCommand,
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(15);
const MODEL: &str = "native-package-fixture";

fn assert_native_profile(profile: &Path) {
    let ownership = profile.join(".hydra-rust-chat");
    assert!(ownership.is_dir());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(ownership.join("descriptor.json")).unwrap())
            .unwrap(),
        json!({"formatVersion":1,"runtime":"hydra-native","state":"ready"})
    );
    let writer = ownership.join("writer.lock");
    assert!(writer.is_file());
    assert_eq!(fs::metadata(writer).unwrap().len(), 0);
    assert!(!profile.join("native-host").exists());
    assert!(!profile.join("desktop-rust").exists());
}

struct Package {
    temporary: tempfile::TempDir,
    root: PathBuf,
    user: PathBuf,
    scratch: PathBuf,
    desktop_name: String,
    host_name: String,
}

impl Package {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("Original Native Package");
        let user = temporary.path().join("Isolated User Home");
        let scratch = temporary.path().join("Temporary Files");
        fs::create_dir_all(root.join("web-dist")).unwrap();
        fs::create_dir(&user).unwrap();
        fs::create_dir(&scratch).unwrap();
        fs::write(
            root.join("web-dist/index.html"),
            "<title>Relocated Native Hydra</title>",
        )
        .unwrap();
        let desktop_name = format!("hydra-desktop{}", std::env::consts::EXE_SUFFIX);
        let host_name = format!("hydra-harness{}", std::env::consts::EXE_SUFFIX);
        fs::copy(
            env!("CARGO_BIN_EXE_hydra-desktop"),
            root.join(&desktop_name),
        )
        .unwrap();
        fs::copy(env!("CARGO_BIN_EXE_hydra-harness"), root.join(&host_name)).unwrap();
        let package = Self {
            temporary,
            root,
            user,
            scratch,
            desktop_name,
            host_name,
        };
        package.write_descriptor(&package.descriptor());
        package
    }

    fn descriptor(&self) -> Value {
        json!({"formatVersion":1,"desktop":self.desktop_name,"host":self.host_name,"frontend":"web-dist"})
    }

    fn write_descriptor(&self, descriptor: &Value) {
        fs::write(
            self.root.join("hydra-native.json"),
            serde_json::to_vec(descriptor).unwrap(),
        )
        .unwrap();
    }

    fn default_profile(&self) -> PathBuf {
        self.user.join(".hydra")
    }

    fn command(&self, desktop: bool) -> AsyncCommand {
        let mut command = AsyncCommand::new(self.root.join(if desktop {
            &self.desktop_name
        } else {
            &self.host_name
        }));
        for (name, _) in
            std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("HYDRA_"))
        {
            command.env_remove(name);
        }
        command
            .current_dir(&self.scratch)
            .env("PATH", "")
            .env("USERPROFILE", &self.user)
            .env("HOME", &self.user)
            .env("TEMP", &self.scratch)
            .env("TMP", &self.scratch)
            .env("HYDRA_AGENTS_HOME", self.user.join("empty-agents"))
            .env("HYDRA_DESKTOP_NODE", self.root.join("missing-node"))
            .env("HYDRA_DESKTOP_CLI_ENTRY", self.root.join("missing-cli.js"))
            .env_remove("DEEPSEEK_API_KEY")
            .env_remove("DEEPSEEK_BASE_URL")
            .env_remove("OPENAI_API_KEY")
            .env_remove("ANTHROPIC_API_KEY")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        command
    }
}

#[tokio::test]
async fn relocated_desktop_automatically_smokes_the_native_pair_with_explicit_and_default_profiles()
{
    let mut package = Package::new();
    let moved = package.temporary.path().join("Moved Native Package");
    fs::rename(&package.root, &moved).unwrap();
    assert!(!package.root.exists());
    package.root = moved;
    #[cfg(windows)]
    for (name, expected) in [
        (
            &package.desktop_name,
            if cfg!(debug_assertions) { 3 } else { 2 },
        ),
        (&package.host_name, 3),
    ] {
        let image = fs::read(package.root.join(name)).unwrap();
        assert_eq!(&image[..2], b"MZ", "{name}");
        let pe = u32::from_le_bytes(image[0x3c..0x40].try_into().unwrap()) as usize;
        assert_eq!(&image[pe..pe + 4], b"PE\0\0", "{name}");
        let subsystem = u16::from_le_bytes(image[pe + 92..pe + 94].try_into().unwrap());
        assert_eq!(subsystem, expected, "{name} Windows executable subsystem");
    }
    let selected = package.temporary.path().join("Selected Native Data");
    let mut transcript = String::new();
    for explicit in [true, false] {
        let mut command = package.command(true);
        command.arg("--smoke");
        if explicit {
            command.env("HYDRA_HOME", &selected);
        } else {
            command
                .env_remove("HYDRA_DESKTOP_NODE")
                .env_remove("HYDRA_DESKTOP_CLI_ENTRY");
        }
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty(), "{:?}", output.stderr);
        let stdout = String::from_utf8(output.stdout)
            .unwrap()
            .replace("\r\n", "\n");
        assert!(stdout.contains("native Host HTTP 200 and clean shutdown"));
        transcript.push_str(if explicit {
            "[explicit profile]\n"
        } else {
            "[default profile]\n"
        });
        transcript.push_str(&stdout);
        let profile = if explicit {
            selected.clone()
        } else {
            package.default_profile()
        };
        assert_native_profile(&profile);
        assert!(profile.join("sessions").is_dir());
        if explicit {
            assert!(!package.default_profile().exists());
        }
    }
    assert!(!package.user.join(".hydra/desktop-host").exists());
    let snapshot =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-installation.txt");
    assert_eq!(transcript, fs::read_to_string(snapshot).unwrap());
}

#[tokio::test]
async fn packaged_default_desktop_preserves_an_unowned_profile_without_creating_a_nested_home() {
    let package = Package::new();
    let profile = package.default_profile();
    let session = profile.join("sessions/existing/session.jsonl");
    fs::create_dir_all(session.parent().unwrap()).unwrap();
    let history = b"existing session data\n";
    fs::write(&session, history).unwrap();
    let output = timeout(WAIT, package.command(true).arg("--smoke").output())
        .await
        .unwrap()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("dedicated profile"),
        "{:?}",
        output.stderr
    );
    assert_eq!(fs::read(session).unwrap(), history);
    assert!(!profile.join(".hydra-rust-chat").exists());
    assert!(!profile.join("native-host").exists());
    assert!(!profile.join("desktop").exists());
    assert!(!profile.join("desktop-rust").exists());
}

#[tokio::test]
async fn invalid_present_descriptors_and_missing_members_fail_before_native_or_legacy_launch() {
    let package = Package::new();
    let selected = package.temporary.path().join("Must Not Be Created");
    for bytes in [
        b"{".to_vec(),
        b"{}".to_vec(),
        {
            let mut descriptor = package.descriptor();
            descriptor["formatVersion"] = json!(2);
            serde_json::to_vec(&descriptor).unwrap()
        },
        {
            let mut descriptor = package.descriptor();
            descriptor["unexpected"] = json!(true);
            serde_json::to_vec(&descriptor).unwrap()
        },
    ] {
        fs::write(package.root.join("hydra-native.json"), &bytes).unwrap();
        let output = timeout(
            WAIT,
            package
                .command(true)
                .arg("--smoke")
                .env("HYDRA_HOME", &selected)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("native installation descriptor"),
            "{:?}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
        assert!(!selected.exists());
        assert_eq!(
            fs::read(package.root.join("hydra-native.json")).unwrap(),
            bytes
        );
    }
    let mut missing = package.descriptor();
    missing["host"] = json!(format!("missing-host{}", std::env::consts::EXE_SUFFIX));
    package.write_descriptor(&missing);
    let output = timeout(
        WAIT,
        package
            .command(true)
            .arg("--smoke")
            .env("HYDRA_HOME", &selected)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("HYDRA_DESKTOP_CLI_ENTRY"));
    assert!(!selected.exists() && !package.default_profile().exists());
}

#[tokio::test]
async fn packaged_web_resolves_its_frontend_and_default_profile_without_cli_or_node() {
    let package = Package::new();
    let mut child = package
        .command(false)
        .args(["web", "--no-open", "--port", "0"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = AsyncBufReader::new(child.stdout.take().unwrap()).lines();
    let ready = timeout(WAIT, lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let origin = ready.strip_prefix("hydra web: ").unwrap();
    let reply = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(origin)
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    assert!(reply
        .text()
        .await
        .unwrap()
        .contains("Relocated Native Hydra"));
    assert_native_profile(&package.default_profile());
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    assert!(!package.user.join(".hydra/desktop-host").exists());
}

async fn model() -> (
    String,
    tokio::sync::oneshot::Receiver<Value>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let (send, observed) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = AsyncBufReader::new(socket);
        let mut line = String::new();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        assert!(line.starts_with("POST /v1/chat/completions "));
        let mut length = None;
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
        }
        let mut body = vec![0; length.unwrap()];
        reader.read_exact(&mut body).await.unwrap();
        send.send(serde_json::from_slice(&body).unwrap()).unwrap();
        let event = json!({"choices":[{"delta":{"content":"Packaged headless ready."},"finish_reason":"stop"}]});
        let body = format!("data: {event}\n\ndata: [DONE]\n\n");
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        reader
            .into_inner()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    });
    (endpoint, observed, task)
}

#[tokio::test]
async fn packaged_headless_stdio_and_plugin_entrypoints_share_the_native_default_profile() {
    let package = Package::new();
    let profile = package.default_profile();
    fs::create_dir_all(&profile).unwrap();
    fs::write(
        profile.join("settings.yaml"),
        json!({"plugins":{"enabled":{
            "hydra-native:session-title-first-prompt-llm":false,
            "hydra-native:session-title-all-prompts-llm":false
        }}})
        .to_string(),
    )
    .unwrap();
    let (endpoint, observed, server) = model().await;
    let output = timeout(
        WAIT,
        package
            .command(false)
            .args([
                "--profile",
                "headless",
                "Run from a relocated native package.",
            ])
            .env("HYDRA_RUST_CHAT_ENDPOINT", &endpoint)
            .env("HYDRA_RUST_CHAT_MODEL", MODEL)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"Packaged headless ready.\n");
    let call = timeout(WAIT, observed).await.unwrap().unwrap();
    assert_eq!(call["model"], MODEL);
    assert!(call["messages"]
        .to_string()
        .contains("Run from a relocated native package."));
    server.await.unwrap();
    for mode in ["jsonrpc", "acp"] {
        let mut child = package
            .command(false)
            .arg(mode)
            .env("HYDRA_RUST_CHAT_ENDPOINT", &endpoint)
            .env("HYDRA_RUST_CHAT_MODEL", MODEL)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = AsyncBufReader::new(child.stdout.take().unwrap()).lines();
        let params = if mode == "acp" {
            json!({"protocolVersion":1,"clientCapabilities":{}})
        } else {
            json!({"cwd":package.scratch})
        };
        input
            .write_all(
                format!(
                    "{}\n",
                    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":params})
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let line = timeout(WAIT, lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], 1);
        assert!(reply.get("error").is_none(), "{reply}");
        let name = if mode == "acp" {
            &reply["result"]["agentInfo"]["name"]
        } else {
            &reply["result"]["serverInfo"]["name"]
        };
        assert_eq!(
            name,
            if mode == "acp" {
                "hydra-harness-acp"
            } else {
                "hydra-harness-sdk-runtime"
            }
        );
        drop(input);
        let output = timeout(WAIT, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success(), "{mode}: {:?}", output.stderr);
    }
    let registry = profile.join("native-plugin-bundles.json");
    fs::write(
        &registry,
        json!({"version":1,"cacheLimitMb":256,"plugins":{}}).to_string(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&registry, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let plugins = timeout(
        WAIT,
        package.command(false).args(["plugins", "list"]).output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(plugins.status.success(), "{:?}", plugins.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&plugins.stdout).unwrap(),
        json!({"entries":[],"cacheLimitMb":256,"creationBundles":[]})
    );
    assert_native_profile(&profile);
    assert!(profile.join("sessions").is_dir());
    assert!(!package.user.join(".hydra/desktop-host").exists());
}
