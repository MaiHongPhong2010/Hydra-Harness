//! Exercise the native CLI and its HTTP authority checks through the release entry point.

use super::*;
use std::net::TcpListener;

fn command(base: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .env("PATH", base.join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .env_remove("HYDRA_FRONTEND_DIST")
        .env_remove("HYDRA_HOME")
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .stdin(Stdio::null());
    command
}

#[test]
fn cli_prints_help_and_version_without_booting_an_app() {
    let base = tempfile::tempdir().unwrap();
    let cases: &[(&[&str], &str)] = &[
        (&["--help"], "Run Hydra with the native Rust Host"),
        (&["--version"], concat!("hydra ", env!("CARGO_PKG_VERSION"))),
        (&["--profile", "web", "--help"], "--trusted-host"),
        (
            &["--profile=headless", "--help"],
            "print the final assistant message",
        ),
        (&["desktop", "--help"], "--frontend-dist"),
        (&["acp", "--help"], "Agent Client Protocol"),
        (&["jsonrpc", "--help"], "Hydra SDK protocol"),
        (&["plugins", "--help"], "Manage native Host plugin settings"),
        (
            &["plugins", "external", "policy", "--help"],
            "--bundle-sha256",
        ),
    ];
    for (args, text) in cases {
        let output = command(base.path()).args(*args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(text),
            "{args:?}"
        );
    }
    let no_mode = command(base.path()).output().unwrap();
    assert!(!no_mode.status.success());
    assert!(String::from_utf8_lossy(&no_mode.stderr).contains("hydra --profile headless"));
}

#[test]
fn web_cli_validates_binding_before_claiming_a_profile() {
    let dist = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(dist.path().join("index.html"), "<title>CLI fixture</title>").unwrap();
    for (args, error) in [
        (["--host", "0.0.0.0"], "specific address"),
        (["--host", "::"], "specific address"),
        (["--port", "70000"], "invalid value"),
        (
            ["--trusted-host", "attacker.invalid@localhost"],
            "invalid HTTP authority",
        ),
        (
            ["--trusted-host", "localhost:65536"],
            "invalid HTTP authority",
        ),
    ] {
        let result = command(profile.path())
            .args(["web", "--no-open"])
            .env("HYDRA_HOME", profile.path())
            .env("HYDRA_FRONTEND_DIST", dist.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(error),
            "{args:?}: {:?}",
            result.stderr
        );
        assert!(result.stdout.is_empty());
    }
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let result = command(profile.path())
        .args([
            "web",
            "--no-open",
            "--port",
            &held.local_addr().unwrap().port().to_string(),
        ])
        .env("HYDRA_HOME", profile.path())
        .env("HYDRA_FRONTEND_DIST", dist.path())
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(fs::read_dir(profile.path()).unwrap().count(), 0);
}

#[test]
fn standalone_web_accepts_its_configured_hosts_and_matches_origin_to_each_request() {
    let dist = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        dist.path().join("index.html"),
        "<title>Standalone Hydra</title>",
    )
    .unwrap();
    let mut host = HostProcess(
        command(profile.path())
            .args([
                "--profile",
                "web",
                "--no-open",
                "--host",
                "localhost",
                "--port",
                "0",
                "--trusted-host",
                "fixture.local",
                "proxy.local:41001",
            ])
            .arg("--frontend-dist")
            .arg(dist.path())
            .env("HYDRA_HOME", profile.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = host.0.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let _ = send.send(BufReader::new(stdout).lines().next());
    });
    let line = receive
        .recv_timeout(Duration::from_secs(7))
        .unwrap()
        .expect("Web readiness")
        .unwrap();
    let address: SocketAddrV4 = line
        .strip_prefix("hydra web: http://")
        .unwrap()
        .parse()
        .unwrap();
    let name = format!("fixture.local:{}", address.port());
    let local = format!("localhost:{}", address.port());
    let primary = address.to_string();
    for authority in [&primary, &name, &local, "proxy.local:41001"] {
        let result = request(address, authority, "GET", "/");
        assert!(result.starts_with("HTTP/1.1 200"), "{authority}: {result}");
        assert!(result.contains("<title>Standalone Hydra</title>"));
    }
    assert!(
        request(address, &primary, "GET", "/_hydra/desktop-instance").starts_with("HTTP/1.1 404")
    );
    assert!(request(address, "unconfigured.local", "GET", "/").starts_with("HTTP/1.1 403"));
    assert!(request(address, "proxy.local:41002", "GET", "/").starts_with("HTTP/1.1 403"));
    let payload =
        r#"{"type":"client-request","method":"host.describe","rpcId":"cli","payload":{}}"#;
    let rpc = |target: &str, origin: &str| {
        exchange(address, &format!(
            "POST {target} HTTP/1.1\r\nHost: {name}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        ))
    };
    let description = rpc("/api/host.describe", &format!("http://{name}"));
    assert!(description.starts_with("HTTP/1.1 200"), "{description}");
    assert!(description.contains("\"rpcId\":\"cli\""));
    assert!(rpc("/api/host.describe", &format!("http://{local}")).starts_with("HTTP/1.1 403"));
    assert!(rpc(
        &format!("http://{primary}/api/host.describe"),
        &format!("http://{name}")
    )
    .starts_with("HTTP/1.1 403"));
    let ownership = profile.path().join(".hydra-rust-chat");
    assert!(ownership.is_dir());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(
            &fs::read(ownership.join("descriptor.json")).unwrap()
        )
        .unwrap(),
        serde_json::json!({"formatVersion":1,"runtime":"hydra-native","state":"ready"})
    );
    assert_eq!(
        fs::metadata(ownership.join("writer.lock")).unwrap().len(),
        0
    );
}

#[cfg(feature = "desktop")]
#[test]
fn desktop_cli_reaches_the_native_child_and_applies_the_profile_guard() {
    let dist = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        dist.path().join("index.html"),
        "<title>Profile guard</title>",
    )
    .unwrap();
    fs::write(profile.path().join("existing"), "do not change").unwrap();
    let result = command(profile.path())
        .arg("desktop")
        .env("HYDRA_FRONTEND_DIST", dist.path())
        .env("HYDRA_HOME", profile.path())
        .env(
            "HYDRA_DESKTOP_RUST_BIN",
            env!("CARGO_BIN_EXE_hydra-desktop-rust"),
        )
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("dedicated profile"));
    assert_eq!(
        fs::read(profile.path().join("existing")).unwrap(),
        b"do not change"
    );
    assert!(!profile.path().join(".hydra-rust-chat").exists());
}
