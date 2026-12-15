//! Verify the Rust Host executable with the same loopback and pipe conventions as Desktop.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddrV4, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const INSTANCE: &str = "0123456789abcdef0123456789abcdef";

#[path = "fixtures/host-chat.rs"]
mod chat;
#[path = "fixtures/host-cli.rs"]
mod cli;
#[path = "fixtures/host-migration.rs"]
mod migration;
#[cfg(feature = "desktop")]
#[path = "fixtures/native-installation.rs"]
mod native_installation;
#[path = "fixtures/host-profile-format.rs"]
mod profile_format;
#[path = "fixtures/host-profile-inspect.rs"]
mod profile_inspect;
#[path = "fixtures/host-video-attachments.rs"]
mod video_attachments;

#[test]
fn desktop_supervises_rust_host_without_a_node_entrypoint() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(
        directory.path().join("index.html"),
        "<title>Hydra fixture</title>",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hydra-desktop"))
        .args(["--smoke-rust-host", env!("CARGO_BIN_EXE_hydra-harness")])
        .arg(directory.path())
        .env_remove("HYDRA_DESKTOP_CLI_ENTRY")
        .env(
            "HYDRA_DESKTOP_NODE",
            directory.path().join("unavailable-node"),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout)
        .contains("Rust Host served the Web entry and stopped cleanly"));
}

#[cfg(feature = "desktop")]
#[tokio::test]
async fn native_desktop_refuses_an_existing_profile_without_a_writer_marker() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let existing = profile.path().join("existing-data");
    fs::write(&existing, b"existing profile").unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Hydra fixture</title>",
    )
    .unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_hydra-desktop"));
    command
        .args(["--rust-host", env!("CARGO_BIN_EXE_hydra-harness")])
        .arg(frontend.path())
        .env("HYDRA_HOME", profile.path())
        .env("HYDRA_DESKTOP_NODE", profile.path().join("missing-node"))
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let result = tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("dedicated profile"));
    assert_eq!(fs::read(&existing).unwrap(), b"existing profile");
    assert!(!profile.path().join(".hydra-rust-chat").exists());
    assert!(!profile.path().join("desktop").exists());
    assert!(!profile.path().join("desktop-rust").exists());
}

struct HostProcess(Child);

impl Drop for HostProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn request(address: SocketAddrV4, authority: &str, method: &str, path: &str) -> String {
    exchange(
        address,
        &format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"),
    )
}

fn exchange(address: SocketAddrV4, request: &str) -> String {
    let mut stream = TcpStream::connect_timeout(&address.into(), Duration::from_secs(4)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn serves_the_frontend_and_exits_when_its_launcher_pipe_closes() {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir_all(directory.path().join("assets/fonts")).unwrap();
    fs::create_dir_all(directory.path().join("assets/langs")).unwrap();
    fs::create_dir_all(directory.path().join("plugins/@hydraharness/fixture")).unwrap();
    fs::write(
        directory.path().join("index.html"),
        "<title>Hydra fixture</title>",
    )
    .unwrap();
    fs::write(
        directory.path().join("assets/app.js"),
        "console.log('Hydra fixture')",
    )
    .unwrap();
    for (path, body) in [
        ("assets/fonts/fixture.woff2", "font data"),
        ("assets/langs/fixture.js", "grammar data"),
        ("plugins/@hydraharness/fixture/client.js", "client bundle"),
        (
            "plugins/@hydraharness/fixture/package.json",
            "inaccessible metadata",
        ),
    ] {
        fs::write(directory.path().join(path), body).unwrap();
    }
    fs::write(directory.path().join(".credentials.yaml"), "fixture-secret").unwrap();
    let storage = directory.path().join("storages");
    fs::create_dir(&storage).unwrap();
    let registry = storage.join("workspace.json");
    let saved = serde_json::json!({
        "unit": {"name": "workspace", "version": 2},
        "global": {"initialized": true, "workspaceIds": ["workspace-b", "workspace-a"], "archivedSessionIds": ["session-archived"]},
        "tables": {"workspaces": {
            "workspace-a": {
                "path": "C:/fixture/a", "title": "A", "sessionIds": [],
                "createdAt": "2026-12-08T00:00:00Z", "updatedAt": "2026-12-08T00:00:00Z"
            },
            "workspace-b": {
                "kind": "project", "path": "C:/fixture/b", "title": "B", "sessionIds": ["session-archived"],
                "createdAt": "2026-12-08T00:00:00Z", "updatedAt": "2026-12-08T00:00:00Z"
            }
        }}
    }).to_string();
    fs::write(&registry, &saved).unwrap();
    let mut child = HostProcess(
        Command::new(env!("CARGO_BIN_EXE_hydra-harness"))
            .arg(directory.path())
            .env("HYDRA_RUST_DESKTOP_INSTANCE", INSTANCE)
            .env("HYDRA_HOME", directory.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let (ready, read) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let _ = ready.send(line);
    });
    let line = read.recv_timeout(Duration::from_secs(8)).unwrap();
    let address: SocketAddrV4 = line
        .trim()
        .strip_prefix("hydra web: http://")
        .unwrap()
        .parse()
        .unwrap();
    assert!(address.ip().is_loopback());
    let host = address.to_string();
    let get = |path| request(address, &host, "GET", path);

    let response = get("/");
    assert!(
        response.starts_with("HTTP/1.1 200") && response.ends_with("<title>Hydra fixture</title>")
    );
    let script = get("/assets/app.js");
    assert!(script.contains("content-type: text/javascript; charset=utf-8"));
    assert!(script.ends_with("console.log('Hydra fixture')"));
    let font = get("/assets/fonts/fixture.woff2");
    assert!(font.contains("content-type: font/woff2") && font.ends_with("font data"));
    assert!(get("/assets/langs/fixture.js").ends_with("grammar data"));
    assert!(get("/plugins/@hydraharness/fixture/client.js?rev=abc").ends_with("client bundle"));
    assert!(get("/plugins/@hydraharness/fixture/package.json").starts_with("HTTP/1.1 404"));
    assert!(get("/plugins/@hydraharness/../client.js").starts_with("HTTP/1.1 404"));
    let head = request(address, &host, "HEAD", "/assets/app.js");
    assert!(head.starts_with("HTTP/1.1 200") && head.ends_with("\r\n\r\n"));
    assert!(head.contains("content-length: 28"));
    let instance = get("/_hydra/desktop-instance");
    assert!(instance.starts_with("HTTP/1.1 204"));
    assert!(instance.contains(&format!("x-hydra-desktop-instance: {INSTANCE}")));
    assert!(get("/.credentials.yaml").starts_with("HTTP/1.1 404"));
    assert!(get("/assets/%2e%2e%2f.credentials.yaml").starts_with("HTTP/1.1 404"));
    assert!(request(address, "fixture.invalid", "GET", "/").starts_with("HTTP/1.1 403"));
    assert!(request(address, &host, "POST", "/api/session.prompt").starts_with("HTTP/1.1 501"));

    let post_describe = |body: &str, content_type: &str, origin: &str| {
        exchange(address, &format!("POST /api/host.describe HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}", body.len()))
    };
    let origin = format!("http://{host}");
    let describe =
        r#"{"type":"client-request","rpcId":"fixture-rpc","method":"host.describe","payload":{}}"#;
    let response = post_describe(describe, "application/json", &origin);
    assert!(response.starts_with("HTTP/1.1 200"));
    let description: serde_json::Value =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(description["type"], "server-response");
    assert_eq!(description["rpcId"], "fixture-rpc");
    assert_eq!(description["result"]["ok"], true);
    assert_eq!(description["result"]["value"]["attachedSessions"], 0);
    assert!(description["result"]["value"]["canOpenPath"].is_boolean());
    assert!(
        post_describe(describe, "application/json", "http://fixture.invalid")
            .starts_with("HTTP/1.1 403")
    );
    assert!(post_describe(describe, "text/plain", &origin).starts_with("HTTP/1.1 415"));
    assert!(post_describe("{", "application/json", &origin).starts_with("HTTP/1.1 400"));
    let wrong_method = describe.replace("host.describe", "session.prompt");
    let response = post_describe(&wrong_method, "application/json", &origin);
    assert!(response.starts_with("HTTP/1.1 200") && response.contains("bad-request"));

    let list = describe.replace("host.describe", "workspace.list");
    let list_workspaces = || {
        let response = exchange(address, &format!("POST /api/workspace.list HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{list}", list.len()));
        assert!(response.starts_with("HTTP/1.1 200"));
        serde_json::from_str::<serde_json::Value>(response.split_once("\r\n\r\n").unwrap().1)
            .unwrap()
    };
    let listing = list_workspaces();
    assert_eq!(listing["result"]["ok"], true);
    let listing = &listing["result"]["value"];
    assert_eq!(listing["items"][0]["workspaceId"], "workspace-b");
    assert_eq!(listing["items"][0]["sessionIds"][0], "session-archived");
    assert_eq!(listing["items"][1]["workspaceId"], "workspace-a");
    assert!(listing["items"][1].get("kind").is_none());
    assert_eq!(listing["archivedSessionIds"][0], "session-archived");
    assert_eq!(fs::read_to_string(&registry).unwrap(), saved);
    let invalid = saved.replacen(r#""version":2"#, r#""version":3"#, 1);
    fs::write(&registry, &invalid).unwrap();
    assert_eq!(list_workspaces()["result"]["error"]["code"], "internal");
    assert_eq!(fs::read_to_string(&registry).unwrap(), invalid);

    check_session_reads(address, directory.path());

    drop(child.0.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Host stayed alive after closing its launcher pipe"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn rpc(address: SocketAddrV4, method: &str, payload: serde_json::Value) -> serde_json::Value {
    let body = serde_json::json!({"type":"client-request","rpcId":"session-fixture","method":method,"payload":payload}).to_string();
    let response = exchange(address, &format!("POST /api/{method} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let envelope: serde_json::Value =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(envelope["rpcId"], "session-fixture");
    envelope["result"].clone()
}

fn append_frame(output: &mut Vec<u8>, data: &str) {
    let mut encoder = zstd::stream::write::Encoder::new(output, 0).unwrap();
    encoder.include_checksum(true).unwrap();
    encoder.write_all(data.as_bytes()).unwrap();
    encoder.finish().unwrap();
}

fn check_session_reads(address: SocketAddrV4, root: &Path) {
    use serde_json::json;

    let compressed = root.join("sessions/--C-repo--/session-packed");
    let raw = root.join("sessions/--repo--/session-raw");
    fs::create_dir_all(&compressed).unwrap();
    fs::create_dir_all(&raw).unwrap();
    let raw_path = raw.join("session.jsonl");
    let header = r#"{"type":"session","version":0,"id":"session-raw","cwd":"/repo","createdAt":30,"delegationDepth":0}"#;
    fs::write(&raw_path, format!("{header}\n")).unwrap();
    let mut bytes = Vec::new();
    append_frame(
        &mut bytes,
        concat!(
            r#"{"type":"session","version":0,"id":"session-packed","cwd":"C:/repo","createdAt":10,"delegationDepth":0}"#,
            "\n"
        ),
    );
    append_frame(
        &mut bytes,
        concat!(
            r#"{"type":"session/title","seq":0,"time":10,"data":{"title":"Saved fixture","messageSeqs":[],"source":{"kind":"user"}}}"#,
            "\n",
            r#"{"type":"turn/start","seq":1,"time":40,"data":{"turn":0}}"#,
            "\n",
            r#"{"type":"user/message","seq":2,"time":40,"surfaceOp":"append","data":{"source":{"kind":"user"}}}"#,
            "\n",
            r#"{"type":"text-chunks","seq0":3,"time0":41,"data":{"turn":0,"step":0,"index":0,"texts":["A","B","C"],"dt":[2,-1]}}"#,
            "\n",
            r#"{"type":"reasoning-chunks","seq0":6,"time0":44,"data":{"turn":0,"step":0,"index":1,"texts":["D","E","F"],"dt":[0,1]}}"#,
            "\n",
            r#"{"type":"tool-call-chunks","seq0":9,"time0":46,"data":{"turn":0,"step":0,"index":2,"id":"call-fixture","name":"probe","args":["{"," ","}"],"dt":[1,1]}}"#,
            "\n",
            r#"{"type":"assistant/message","seq":12,"time":50,"surfaceOp":"append","sourceEventSeqs":[3,6,9],"data":{}}"#,
            "\n",
            r#"{"type":"turn/end","seq":13,"time":50,"data":{"turn":0}}"#,
            "\n",
        ),
    );
    append_frame(
        &mut bytes,
        concat!(
            r#"{"type":"session/version","seq":14,"time":51,"data":{"versionId":"fork","parentVersionId":"original","beforeSeq":3}}"#,
            "\n",
            r#"{"type":"assistant/message","seq":15,"time":52,"surfaceOp":"append","data":{}}"#,
            "\n",
            r#"{"type":"session/version-selected","seq":16,"time":53,"data":{"versionId":"original"}}"#,
            "\n",
        ),
    );
    let path = compressed.join("session.jsonl.zstd");
    fs::write(&path, &bytes).unwrap();
    let cache = json!({"unit":{"name":"session_projcache","version":3},"tables":{"sessions":{
        "session-packed":{"identity":{"createdAt":10,"cwd":"C:/repo"},"rows":{
            "title":{"ver":1,"seq":16,"val":"Saved fixture"},
            "sessionListMetadata":{"ver":2,"seq":16,"val":{"blank":false,"lastPromptAt":40}}
        }},
        "session-raw":{"identity":{"createdAt":2,"cwd":"/repo"},"rows":{
            "title":{"ver":1,"seq":3,"val":"Old lifecycle"}
        }}
    }}})
    .to_string();
    fs::write(root.join("storages/session_projcache.json"), &cache).unwrap();

    let listed = rpc(address, "session.list", json!({}));
    let items = listed["value"]["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["sessionId"], "session-packed");
    assert_eq!(items[0]["updatedAt"], 40);
    assert_eq!(items[0]["projections"]["values"]["title"], "Saved fixture");
    assert_eq!(items[1]["blank"], true);
    assert_eq!(items[1]["projections"]["values"]["title"], json!(null));

    let tail = rpc(
        address,
        "session.history",
        json!({"sessionId":"session-packed","maxMessages":1}),
    );
    assert_eq!(tail["ok"], true, "{tail}");
    let tail = &tail["value"];
    assert_eq!(tail["versionId"], "original");
    assert_eq!(tail["hasMore"], true);
    assert_eq!(tail["projections"]["asOfSeq"], 16);
    let events = tail["events"].as_array().unwrap();
    assert_eq!(events.first().unwrap()["event"]["seq"], 3);
    assert_eq!(events[2]["event"]["time"], 42);
    assert_eq!(
        events[3]["event"]["data"]["chunk"]["type"],
        "reasoning-delta"
    );
    assert_eq!(events[6]["event"]["data"]["chunk"]["name"], "probe");
    assert!(events.iter().all(|row| row["event"]["seq"] != 15));
    let older = rpc(
        address,
        "session.history",
        json!({"sessionId":"session-packed","beforeSeq":3}),
    );
    assert_eq!(older["value"]["events"].as_array().unwrap().len(), 3);
    assert!(older["value"].get("projections").is_none());
    assert_eq!(
        rpc(address, "session.history", json!({"sessionId":"missing"}))["error"]["code"],
        "session-not-found"
    );
    assert_eq!(
        rpc(
            address,
            "session.history",
            json!({"sessionId":"session-packed","maxMessages":0})
        )["error"]["code"],
        "bad-request"
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        fs::read_to_string(root.join("storages/session_projcache.json")).unwrap(),
        cache
    );
    bytes.pop();
    fs::write(&path, &bytes).unwrap();
    assert_eq!(
        rpc(
            address,
            "session.history",
            json!({"sessionId":"session-packed"})
        )["error"]["code"],
        "internal"
    );
    assert_eq!(fs::read(path).unwrap(), bytes);

    let raw_path = root.join("sessions/--repo--/session-raw/session.jsonl");
    let raw_history = |event: &str| {
        fs::write(&raw_path, format!("{header}\n{event}\n")).unwrap();
        rpc(
            address,
            "session.history",
            json!({"sessionId":"session-raw"}),
        )
    };
    assert_eq!(
        raw_history(r#"{"type":"fixture/new-event","seq":0,"time":50,"data":{}}"#)["error"]["code"],
        "internal"
    );
    let optional =
        raw_history(r#"{"type":"fixture/new-event","seq":0,"time":50,"data":{},"ignorable":true}"#);
    assert_eq!(optional["value"]["events"][0]["event"]["ignorable"], true);

    let video = include_bytes!("../../web/tests/snapshots/gemini-web/fixture.mp4");
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    let hash: String = Sha256::digest(video)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let dir = root
        .join("attachments/v1/files")
        .join(&hash[..2])
        .join(&hash);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("fixture.mp4"), video).unwrap();
    let reference = json!({"attachmentId":format!("sha256:{hash}"),"mediaType":"video/mp4","bytes":video.len(),"name":"fixture.mp4"});
    let fetch = || {
        rpc(
            address,
            "session.attachment",
            json!({"sessionId":"session-raw","attachmentId":reference["attachmentId"]}),
        )
    };
    assert_eq!(
        fetch()["error"]["details"]["reason"],
        "ATTACHMENT_NOT_REFERENCED"
    );
    let mut event = json!({"type":"tool/result","seq":0,"time":50,"data":{"meta":{"kind":"tool-videos","videos":[reference]}}});
    assert_eq!(raw_history(&event.to_string())["ok"], true);
    assert_eq!(
        fetch()["value"],
        json!({"attachment":reference,"data":STANDARD.encode(video)})
    );
    event["data"]["meta"]["videos"][0]["name"] = json!("../fixture.mp4");
    assert_eq!(raw_history(&event.to_string())["ok"], true);
    assert_eq!(
        fetch()["error"]["details"]["reason"],
        "INVALID_ATTACHMENT_REF"
    );
}
