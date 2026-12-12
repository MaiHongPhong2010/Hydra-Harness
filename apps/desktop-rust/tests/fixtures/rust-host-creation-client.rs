//! Project installed Creation web clients through the native boot graph and live SSE.

use super::*;
use sha1::{Digest, Sha1};

const HMR: &str = "@hydraharness/harness-client-hmr";
const BASE: &str = "@fixture/creation-static-base";
const VALID: &str = "@dsh-local/creation-web-fixture";
const STAGED: &str = "@dsh-local/creation-staged-fixture";
const TAMPERED: &str = "@dsh-local/creation-tampered-fixture";
const RAW: &str = "@dsh-local/creation-raw-fixture";
const MARKER: &str = "<script>globalThis[\"__HYDRA_BOOT__\"] = ";

fn cli(profile: &Path, args: &[&str]) -> Value {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .arg("plugins")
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
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "creation CLI: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    serde_json::from_slice(&result.stdout).unwrap()
}

fn operation(profile: &Path, operation: &str, name: &str, sha: &str) {
    let result = cli(
        profile,
        &[
            operation,
            "--reserved-package",
            name,
            "--bundle-sha256",
            sha,
        ],
    );
    assert_eq!(result["application"], "not-applied");
    assert_eq!(result["changed"], true);
}

fn candidate(profile: &Path, sources: &Path, name: &str, client: &str, install: bool) -> String {
    let root = sources.join(name.strip_prefix("@dsh-local/").unwrap());
    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(
        root.join("dist/runtime.js"),
        "throw new Error('fixture runtime must remain unapplied');\nexport default {};\n",
    )
    .unwrap();
    fs::write(root.join("dist/client.js"), client).unwrap();
    fs::write(
        root.join("package.json"),
        json!({"name":name,"version":"1.0.0","type":"module",
        "exports":{".":"./dist/runtime.js","./client":"./dist/client.js"},
        "dsh":{"bundle":{"patch":"./cordis.patch.yml"},"client":{"platform":"web"}}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("cordis.patch.yml"),
        json!([{"insert":[{"id":format!("{name}:main"),"name":name}]}]).to_string(),
    )
    .unwrap();
    let inspected = cli(
        profile,
        &[
            "inspect-creation",
            root.to_str().unwrap(),
            "--reserved-package",
            name,
        ],
    );
    let sha = inspected["bundleSha256"].as_str().unwrap().to_owned();
    let staged = cli(
        profile,
        &[
            "stage-creation",
            root.to_str().unwrap(),
            "--reserved-package",
            name,
            "--bundle-sha256",
            &sha,
        ],
    );
    assert_eq!(staged["artifact"], inspected);
    if install {
        operation(profile, "install-creation", name, &sha);
    }
    sha
}

fn wrapped(name: &str) -> String {
    format!(
        "window.__ModuleLoader__.load({{id:{},factory:(require)=>{{return {{apply(){{}}}}}}}});\n",
        json!(name)
    )
}

fn stage_web(web: &Path) {
    let entries: Vec<_> = [HMR, BASE].into_iter().map(|id| {
        let root = web.join("plugins").join(id);
        fs::create_dir_all(&root).unwrap();
        let bytes = wrapped(id);
        fs::write(root.join("client.js"), &bytes).unwrap();
        let rev: String = Sha1::digest(bytes.as_bytes()).iter().take(6).map(|byte| format!("{byte:02x}")).collect();
        json!({"id":id,"url":format!("/plugins/{id}/client.js?rev={rev}"),"rev":rev,"inject":[]})
    }).collect();
    fs::write(
        web.join("index.html"),
        format!(
            "<!doctype html><title>Creation clients</title>{MARKER}{}</script>",
            json!({"rev":"fixture","entries":entries})
        ),
    )
    .unwrap();
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
}

async fn boot(origin: &str) -> Value {
    let response = client().get(origin).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let html = response.text().await.unwrap();
    let start = html.find(MARKER).unwrap() + MARKER.len();
    let end = start + html[start..].find("</script>").unwrap();
    serde_json::from_str(&html[start..end]).unwrap()
}

fn has(graph: &Value, id: &str) -> bool {
    graph["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["id"] == id)
}

fn assert_baseline(graph: &Value) {
    assert!(has(graph, HMR) && has(graph, BASE));
    let ids: Vec<_> = graph["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids.len(),
        ids.iter().collect::<std::collections::BTreeSet<_>>().len()
    );
    for hidden in [STAGED, TAMPERED, RAW] {
        assert!(!has(graph, hidden));
    }
}

async fn asset(origin: &str, path: &str, status: u16, expected: Option<&str>) {
    let response = client()
        .get(format!("{origin}{path}"))
        .header("Origin", origin)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), status);
    if let Some(expected) = expected {
        assert_eq!(response.text().await.unwrap(), expected);
    }
}

struct Stream {
    response: reqwest::Response,
    buffered: String,
}

impl Stream {
    async fn open(origin: &str) -> Self {
        let response = client()
            .get(format!("{origin}/plugins/events"))
            .header("Origin", origin)
            .header("Sec-Fetch-Site", "same-origin")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream"));
        assert!(response.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("no-store"));
        Self {
            response,
            buffered: String::new(),
        }
    }

    async fn graph(&mut self) -> Value {
        timeout(WAIT, async {
            loop {
                if let Some(end) = self.buffered.find("\n\n") {
                    let frame: String = self.buffered.drain(..end + 2).collect();
                    let data: Vec<_> = frame
                        .lines()
                        .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
                        .collect();
                    if data.is_empty() {
                        continue;
                    }
                    let value: Value = serde_json::from_str(&data.join("\n")).unwrap();
                    if value["type"] == "graph" {
                        return value["graph"].clone();
                    }
                    continue;
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .unwrap()
                    .expect("live Creation graph stream");
                self.buffered.push_str(std::str::from_utf8(&chunk).unwrap());
                self.buffered = self.buffered.replace("\r\n", "\n");
                assert!(self.buffered.len() <= 1024 * 1024);
            }
        })
        .await
        .unwrap()
    }

    async fn presence(&mut self, visible: bool) -> Value {
        timeout(WAIT, async {
            loop {
                let graph = self.graph().await;
                assert_baseline(&graph);
                if has(&graph, VALID) == visible {
                    return graph;
                }
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn installed_creation_web_client_projects_and_withdraws_without_loading_runtime_javascript() {
    let profile = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    stage_web(web.path());
    let bytes = wrapped(VALID);
    let sha = candidate(profile.path(), sources.path(), VALID, &bytes, true);
    let staged = candidate(
        profile.path(),
        sources.path(),
        STAGED,
        &wrapped(STAGED),
        false,
    );
    let tampered = candidate(
        profile.path(),
        sources.path(),
        TAMPERED,
        &wrapped(TAMPERED),
        true,
    );
    let raw = candidate(
        profile.path(),
        sources.path(),
        RAW,
        "export default {apply(){}};\n",
        true,
    );
    fs::write(
        profile.path().join(format!(
            "plugins/data/creation-candidates/{tampered}/dist/client.js"
        )),
        wrapped("@fixture/unreviewed-client"),
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let initial = boot(&origin).await;
    assert_baseline(&initial);
    assert!(has(&initial, VALID));
    let entry = initial["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == VALID)
        .unwrap();
    let url = format!("/plugins/{VALID}/client.js?rev={sha}");
    assert_eq!(entry["rev"], sha);
    assert_eq!(entry["url"], url);
    asset(&origin, &url, 200, Some(&bytes)).await;
    let head = client()
        .head(format!("{origin}{url}"))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    assert!(head.bytes().await.unwrap().is_empty());
    assert_eq!(
        client()
            .get(format!("{origin}{url}"))
            .header("Origin", "http://foreign.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client()
            .post(format!("{origin}{url}"))
            .header("Origin", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        405
    );
    asset(
        &origin,
        &format!("/plugins/{VALID}/client.js?rev={}", "0".repeat(64)),
        404,
        None,
    )
    .await;
    for (name, digest) in [(STAGED, &staged), (TAMPERED, &tampered), (RAW, &raw)] {
        asset(
            &origin,
            &format!("/plugins/{name}/client.js?rev={digest}"),
            404,
            None,
        )
        .await;
    }
    let mut events = Stream::open(&origin).await;
    assert_eq!(events.graph().await, initial);
    operation(profile.path(), "undo-creation", VALID, &sha);
    let withdrawn = events.presence(false).await;
    assert_ne!(withdrawn["rev"], initial["rev"]);
    assert_eq!(boot(&origin).await, withdrawn);
    asset(&origin, &url, 404, None).await;
    operation(profile.path(), "restore-creation", VALID, &sha);
    let restored = events.presence(true).await;
    assert_eq!(restored, initial);
    assert_eq!(boot(&origin).await, restored);
    asset(&origin, &url, 200, Some(&bytes)).await;
    let mut reconnected = Stream::open(&origin).await;
    assert_eq!(reconnected.graph().await, restored);
    assert!(calls.try_recv().is_err());
    let actual = json!({"initialInstalledClient":true,"revision":"reviewed-tree-sha256",
        "assetBytesMatch":true,"assetHead":200,"foreignAssetOrigin":403,"assetPost":405,"unknownRevision":404,
        "sseMatchesBoot":true,"undoWithdrawsGraphAndAsset":true,
        "restoreSameRevision":true,"reconnectCurrentGraph":true,"staticBaselineSurvives":true,
        "stagedOnlyProjected":false,"tamperedPrelaunchProjected":false,"rawEsmProjected":false,
        "runtimeJavaScriptExecuted":false,"modelCalls":0});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-creation-client.json")).unwrap();
    assert_eq!(
        actual, expected,
        "Creation client graph transcript mismatch"
    );
    drop(events);
    drop(reconnected);
    stop(child).await;

    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .args([
            "web",
            "--authenticate",
            "--no-open",
            "--port",
            "0",
            "--trusted-host",
            "localhost",
            "--frontend-dist",
        ])
        .arg(web.path())
        .env("HYDRA_HOME", profile.path())
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
        .env("HYDRA_RUST_CHAT_ENDPOINT", &endpoint)
        .env("HYDRA_RUST_CHAT_MODEL", MODEL_ID)
        .env("PATH", profile.path().join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .env_remove("HYDRA_FRONTEND_DIST")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut authenticated = command.spawn().unwrap();
    let mut lines = BufReader::new(authenticated.stdout.take().unwrap()).lines();
    let readiness = timeout(WAIT, lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("private authenticated readiness");
    let login = reqwest::Url::parse(
        readiness
            .strip_prefix("hydra web: ")
            .expect("private readiness prefix"),
    )
    .unwrap_or_else(|_| panic!("private startup URL invalid"));
    let authenticated_origin = login.origin().ascii_serialization();
    let private_client = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let protected_asset = format!("{authenticated_origin}{url}");
    assert_eq!(
        private_client
            .get(&protected_asset)
            .header("Origin", &authenticated_origin)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        private_client
            .get(format!("{authenticated_origin}/plugins/events"))
            .header("Origin", &authenticated_origin)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let admitted = private_client
        .get(login)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private startup login transport failed"));
    assert_eq!(admitted.status(), 303);
    let cookie = admitted
        .headers()
        .get("set-cookie")
        .expect("Browser credential issued")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let accepted = private_client
        .get(&protected_asset)
        .header("Origin", &authenticated_origin)
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), 200);
    assert_eq!(accepted.text().await.unwrap(), bytes);
    let owner_graph = private_client
        .get(format!("{authenticated_origin}/plugins/events"))
        .header("Origin", &authenticated_origin)
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(owner_graph.status(), 200);
    drop(owner_graph);
    authenticated.start_kill().unwrap();
    timeout(WAIT, authenticated.wait()).await.unwrap().unwrap();
}
