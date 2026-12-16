//! Replay live client graph changes through the native Host's shared plugin inventory.

use super::*;
use sha1::{Digest, Sha1};
use std::collections::BTreeSet;

const HMR: &str = "@hydraharness/harness-client-hmr";
const FEEDBACK: &str = "@hydraharness/harness-client-ui-message-feedback";
const EXPORT: &str = "@hydraharness/harness-session-log-export";
const SUGGESTIONS: &str = "@hydraharness/harness-client-ui-suggested-prompts";
const IMPORT: &str = "@hydraharness/harness-client-ui-deepseek-chat-import";
const DEPENDENT: &str = "@fixture/feedback-dependent";
const TRANSITIVE: &str = "@fixture/feedback-transitive";
const MARKER: &str = "<script>globalThis[\"__HYDRA_BOOT__\"] = ";

fn stage(web: &Path) {
    let entries: Vec<_> = ["@fixture/base", HMR, FEEDBACK, EXPORT, SUGGESTIONS, IMPORT, DEPENDENT, TRANSITIVE]
        .into_iter()
        .map(|id| {
            let directory = web.join("plugins").join(id);
            fs::create_dir_all(&directory).unwrap();
            let bytes = format!("globalThis.__ModuleLoader__.load({{id:{},factory:()=>({{name:{},apply(){{}}}})}});\n", json!(id), json!(id));
            fs::write(directory.join("client.js"), &bytes).unwrap();
            let rev: String = Sha1::digest(bytes.as_bytes()).iter().take(6)
                .map(|byte| format!("{byte:02x}")).collect();
            let inject = match id {
                DEPENDENT => vec![FEEDBACK],
                TRANSITIVE => vec![DEPENDENT],
                _ => Vec::new(),
            };
            json!({"id":id,"url":format!("/plugins/{id}/client.js?rev={rev}"),"rev":rev,"inject":inject})
        })
        .collect();
    let script_url = entries
        .iter()
        .find(|entry| entry["id"] == FEEDBACK)
        .unwrap()["url"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(
        web.join("index.html"),
        format!(
            "<!doctype html><title>Live native graph</title><script src=\"{script_url}\"></script>{MARKER}{}</script>",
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

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn inventory(origin: &str) -> Vec<String> {
    let snapshot = call(
        origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let ids: Vec<_> = snapshot["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["moduleName"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 63);
    assert_eq!(ids.len(), ids.iter().collect::<BTreeSet<_>>().len());
    for module in [
        "hydra-native:mutations",
        "hydra-native:ralph",
        "hydra-native:lsp",
        "hydra-native:browser-decisions",
        "hydra-native:research-policy",
    ] {
        assert_eq!(ids.iter().filter(|id| id.as_str() == module).count(), 1);
    }
    ids
}

async fn toggle(origin: &str, id: &str, enabled: bool, restart: bool) {
    let result = call(
        origin,
        "pluginInventory/setEnabled",
        json!({"args":{"request":{"entryId":id,"enabled":enabled}}}),
    )
    .await;
    assert_eq!(result["restartRequired"], restart, "{result}");
}

fn ids(graph: &Value) -> Vec<String> {
    graph["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_owned())
        .collect()
}

async fn boot(origin: &str) -> Value {
    let response = client().get(origin).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let html = response.text().await.unwrap();
    let start = html.find(MARKER).unwrap() + MARKER.len();
    let end = start + html[start..].find("</script>").unwrap();
    serde_json::from_str(&html[start..end]).unwrap()
}

async fn literal_script(origin: &str, expected_url: &str, previous_url: Option<&str>) {
    let response = client().get(origin).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let html = response.text().await.unwrap();
    assert!(html.contains(&format!("<script src=\"{expected_url}\"></script>")));
    if let Some(previous_url) = previous_url {
        assert!(!html.contains(&format!("<script src=\"{previous_url}\"></script>")));
    }
}

async fn graph_socket(
    origin: &str,
    offered_origin: Option<&str>,
) -> Result<WebSocketStream<TcpStream>, tokio_tungstenite::tungstenite::Error> {
    let authority = origin.strip_prefix("http://").unwrap();
    let mut request = format!("ws://{authority}/plugins/events").into_client_request()?;
    if let Some(origin) = offered_origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
    }
    let stream = TcpStream::connect(authority).await.unwrap();
    timeout(WAIT, client_async(request, stream))
        .await
        .unwrap()
        .map(|(socket, _)| socket)
}

async fn socket_graph(socket: &mut WebSocketStream<TcpStream>) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = socket.next().await.unwrap().unwrap();
            if let tokio_tungstenite::tungstenite::Message::Text(text) = frame {
                let value: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(value["type"], "graph");
                return value["graph"].clone();
            }
        }
    })
    .await
    .unwrap()
}

fn entry<'a>(graph: &'a Value, id: &str) -> &'a Value {
    graph["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap()
}

fn asset_revision(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn replace_asset(path: &Path, bytes: &[u8]) {
    let pending = path.with_file_name(format!("client-{}.pending", uuid::Uuid::new_v4()));
    fs::write(&pending, bytes).unwrap();
    fs::rename(pending, path).unwrap();
}

async fn asset(origin: &str, url: &str, status: u16, bytes: Option<&[u8]>) {
    let response = client().get(format!("{origin}{url}")).send().await.unwrap();
    assert_eq!(response.status().as_u16(), status, "{url}");
    if let Some(expected) = bytes {
        assert_eq!(response.bytes().await.unwrap().as_ref(), expected, "{url}");
    }
}

struct GraphStream {
    response: reqwest::Response,
    buffered: String,
}

impl GraphStream {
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

    async fn frame(&mut self) -> Value {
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
                    return value;
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .unwrap()
                    .expect("open graph stream");
                self.buffered.push_str(std::str::from_utf8(&chunk).unwrap());
                self.buffered = self.buffered.replace("\r\n", "\n");
                assert!(self.buffered.len() <= 1024 * 1024);
            }
        })
        .await
        .unwrap()
    }

    async fn next(&mut self) -> Value {
        let value = self.frame().await;
        assert_eq!(value["type"], "graph");
        assert!(value["graph"]["rev"].is_string());
        let entries = ids(&value["graph"]);
        assert_eq!(entries.len(), entries.iter().collect::<BTreeSet<_>>().len());
        value["graph"].clone()
    }

    async fn until(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        timeout(WAIT, async {
            loop {
                let graph = self.next().await;
                if predicate(&graph) {
                    break graph;
                }
            }
        })
        .await
        .unwrap()
    }
}

async fn feedback_status(origin: &str, session: &Value) -> u16 {
    client().post(format!("{origin}/api/messageFeedback/list")).header("Origin", origin)
        .json(&json!({"type":"client-request","method":"messageFeedback/list","rpcId":uuid::Uuid::new_v4(),
            "payload":{"args":{"request":{"sessionId":session}}}})).send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn plugin_graph_changes_live_across_subscribers_and_presets_without_provider_duplication() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    stage(web.path());
    let settings = profile.path().join("settings.yaml");
    private_document(&settings, &json!({"plugins":{"reloadIntervalMs":50,"enabled":{
        "hydra-native:session-title-first-prompt-llm":false,"hydra-native:session-title-all-prompts-llm":false}}}).to_string());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let baseline_registry = inventory(&origin).await;
    let session =
        call(&origin, "session.create", json!({"cwd":web.path()})).await["sessionId"].clone();
    let initial_boot = boot(&origin).await;
    assert_eq!(initial_boot["pluginEventsTransport"], "websocket");
    let mut first = GraphStream::open(&origin).await;
    let initial = first.next().await;
    assert_eq!(initial, initial_boot);
    assert!(ids(&initial).iter().any(|id| id == HMR));
    let mut second = GraphStream::open(&origin).await;
    assert_eq!(second.next().await, initial);
    let mut native = graph_socket(&origin, Some(&origin)).await.unwrap();
    assert_eq!(socket_graph(&mut native).await, initial);
    assert_eq!(feedback_status(&origin, &session).await, 200);

    toggle(&origin, "hydra-native:feedback", false, false).await;
    let without_feedback = first
        .until(|graph| !ids(graph).iter().any(|id| id == FEEDBACK))
        .await;
    assert_eq!(
        second
            .until(|graph| !ids(graph).iter().any(|id| id == FEEDBACK))
            .await,
        without_feedback
    );
    assert_eq!(socket_graph(&mut native).await, without_feedback);
    drop(native);
    assert!(!ids(&without_feedback)
        .iter()
        .any(|id| id == DEPENDENT || id == TRANSITIVE));
    assert_ne!(without_feedback["rev"], initial["rev"]);
    assert_eq!(boot(&origin).await, without_feedback);
    assert_eq!(feedback_status(&origin, &session).await, 501);
    assert_eq!(inventory(&origin).await, baseline_registry);

    toggle(&origin, "hydra-native:session-export", false, false).await;
    let without_export = first
        .until(|graph| !ids(graph).iter().any(|id| id == EXPORT))
        .await;
    assert_eq!(
        second
            .until(|graph| !ids(graph).iter().any(|id| id == EXPORT))
            .await,
        without_export
    );
    assert_eq!(boot(&origin).await, without_export);
    drop(first);
    toggle(&origin, "hydra-native:feedback", true, false).await;
    let feedback_restored = second
        .until(|graph| ids(graph).iter().any(|id| id == FEEDBACK))
        .await;
    assert!(ids(&feedback_restored).iter().any(|id| id == TRANSITIVE));
    assert!(!ids(&feedback_restored).iter().any(|id| id == EXPORT));
    assert_eq!(feedback_status(&origin, &session).await, 200);
    let mut resumed = GraphStream::open(&origin).await;
    assert_eq!(resumed.next().await, feedback_restored);
    toggle(&origin, "hydra-native:session-export", true, false).await;
    let all_restored = resumed
        .until(|graph| ids(graph).iter().any(|id| id == EXPORT))
        .await;
    assert_eq!(
        second
            .until(|graph| ids(graph).iter().any(|id| id == EXPORT))
            .await,
        all_restored
    );
    assert_eq!(all_restored, initial);

    toggle(&origin, "hydra-native:todo", false, true).await;
    assert_eq!(boot(&origin).await, all_restored);
    assert!(timeout(Duration::from_millis(150), resumed.next())
        .await
        .is_err());
    let stored = fs::read_to_string(&settings).unwrap();
    private_document(&settings, "plugins: [invalid namespace\n");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(boot(&origin).await, all_restored);
    private_document(&settings, &stored);
    private_document(&settings, &json!({"plugins":{"reloadIntervalMs":50,"enabled":{
        "hydra-native:session-title-first-prompt-llm":false,"hydra-native:session-title-all-prompts-llm":false,
        "hydra-native:todo":false,"hydra-native:suggested-prompts":false}}}).to_string());
    let file_changed = resumed
        .until(|graph| !ids(graph).iter().any(|id| id == SUGGESTIONS))
        .await;
    assert_eq!(
        second
            .until(|graph| !ids(graph).iter().any(|id| id == SUGGESTIONS))
            .await,
        file_changed
    );
    assert_eq!(boot(&origin).await, file_changed);
    assert!(ids(&file_changed).iter().any(|id| id == FEEDBACK));
    assert!(ids(&file_changed).iter().any(|id| id == EXPORT));
    call(
        &origin,
        "agentPreset.copy",
        json!({"from":"standard","agentPreset":"graph-authored"}),
    )
    .await;
    for preset in [
        "standard",
        "chat",
        "code",
        "minimal",
        "cordis",
        "graph-authored",
    ] {
        call(
            &origin,
            "agentPreset.select",
            json!({"sessionId":session,"agentPreset":preset}),
        )
        .await;
        assert_eq!(inventory(&origin).await, baseline_registry);
        assert_eq!(boot(&origin).await, file_changed);
    }
    let actual = json!({"initial":ids(&initial),"feedbackDisabled":ids(&without_feedback),"exportDisabled":ids(&without_export),
        "feedbackRestored":ids(&feedback_restored),"allRestored":ids(&all_restored),"profileEdit":ids(&file_changed),
        "providerIds":baseline_registry.len(),"feedbackHttpStatuses":[200,501,200],
        "transports":["sse","websocket"],"websocketOriginRequired":true,
        "presets":["standard","chat","code","minimal","cordis","graph-authored"],
        "restartPendingKeepsRunningGraph":true,"invalidEditKeepsRunningGraph":true});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-plugin-graph.json")).unwrap();
    assert_eq!(
        actual,
        expected["liveGraph"],
        "ACTUAL native-plugin-graph.json\n{}\nEND ACTUAL",
        serde_json::to_string_pretty(&actual).unwrap()
    );
    assert!(calls.try_recv().is_err());
    drop(second);
    drop(resumed);
    stop(child).await;
}

#[tokio::test]
async fn plugin_graph_rebuilds_stable_declared_bundles_and_retains_revision_bytes_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    stage(web.path());
    private_document(&profile.path().join("settings.yaml"), &json!({"plugins":{"clientBundlePollMs":50,
        "enabled":{"hydra-native:session-title-first-prompt-llm":false,"hydra-native:session-title-all-prompts-llm":false}}}).to_string());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut legacy = GraphStream::open(&origin).await;
    let initial = legacy.next().await;
    let mut native = graph_socket(&origin, Some(&origin)).await.unwrap();
    assert_eq!(socket_graph(&mut native).await, initial);
    assert_eq!(boot(&origin).await, initial);
    let source = web.path().join("plugins").join(FEEDBACK).join("client.js");
    let initial_bytes = fs::read(&source).unwrap();
    let initial_url = entry(&initial, FEEDBACK)["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let bare_url = format!("/plugins/{FEEDBACK}/client.js");
    assert_eq!(
        entry(&initial, FEEDBACK)["rev"],
        asset_revision(&initial_bytes)
    );
    asset(&origin, &initial_url, 200, Some(&initial_bytes)).await;
    literal_script(&origin, &initial_url, None).await;

    let parked = source.with_file_name("client.temporarily-absent");
    fs::rename(&source, &parked).unwrap();
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert_eq!(boot(&origin).await, initial);
    asset(&origin, &initial_url, 200, Some(&initial_bytes)).await;
    fs::write(&source, b" \r\n\t").unwrap();
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert_eq!(boot(&origin).await, initial);
    asset(&origin, &bare_url, 200, Some(&initial_bytes)).await;
    replace_asset(&source, &initial_bytes);
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert_eq!(boot(&origin).await, initial);

    let first_bytes = format!("globalThis.__ModuleLoader__.load({{id:{},factory:()=>({{name:{},generation:1,apply(){{}}}})}});\n", json!(FEEDBACK), json!(FEEDBACK)).into_bytes();
    replace_asset(&source, &first_bytes);
    // The previous explicit URL must retain its original content while a replacement stabilizes.
    asset(&origin, &initial_url, 200, Some(&initial_bytes)).await;
    let first = legacy.next().await;
    assert_eq!(entry(&first, FEEDBACK)["rev"], asset_revision(&first_bytes));
    assert_ne!(first["rev"], initial["rev"]);
    assert_eq!(ids(&first), ids(&initial));
    assert_eq!(socket_graph(&mut native).await, first);
    assert_eq!(
        legacy.frame().await,
        json!({"type":"rebuilt","id":FEEDBACK,"rev":asset_revision(&first_bytes)})
    );
    assert_eq!(boot(&origin).await, first);
    let first_url = entry(&first, FEEDBACK)["url"].as_str().unwrap().to_owned();
    assert_ne!(first_url, initial_url);
    literal_script(&origin, &first_url, Some(&initial_url)).await;
    asset(&origin, &first_url, 200, Some(&first_bytes)).await;
    asset(&origin, &initial_url, 200, Some(&initial_bytes)).await;
    asset(&origin, &bare_url, 200, Some(&first_bytes)).await;

    let second_bytes = format!("globalThis.__ModuleLoader__.load({{id:{},factory:()=>({{name:{},generation:2,apply(){{}}}})}});\n", json!(FEEDBACK), json!(FEEDBACK)).into_bytes();
    replace_asset(&source, &second_bytes);
    let second = legacy.next().await;
    assert_eq!(
        entry(&second, FEEDBACK)["rev"],
        asset_revision(&second_bytes)
    );
    assert_ne!(second["rev"], first["rev"]);
    assert_eq!(socket_graph(&mut native).await, second);
    assert_eq!(
        legacy.frame().await,
        json!({"type":"rebuilt","id":FEEDBACK,"rev":asset_revision(&second_bytes)})
    );
    let second_url = entry(&second, FEEDBACK)["url"].as_str().unwrap().to_owned();
    literal_script(&origin, &second_url, Some(&first_url)).await;
    asset(&origin, &second_url, 200, Some(&second_bytes)).await;
    asset(&origin, &first_url, 200, Some(&first_bytes)).await;
    asset(&origin, &initial_url, 404, None).await;
    asset(&origin, &format!("{bare_url}?rev=000000000000"), 404, None).await;
    asset(&origin, &bare_url, 200, Some(&second_bytes)).await;
    let mut reconnected = GraphStream::open(&origin).await;
    assert_eq!(reconnected.next().await, second);
    let mut reconnected_native = graph_socket(&origin, Some(&origin)).await.unwrap();
    assert_eq!(socket_graph(&mut reconnected_native).await, second);
    drop(legacy);
    drop(native);
    drop(reconnected);
    drop(reconnected_native);
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let restarted = boot(&origin).await;
    assert_eq!(restarted, second);
    literal_script(&origin, &second_url, Some(&initial_url)).await;
    let mut restarted_stream = GraphStream::open(&origin).await;
    assert_eq!(restarted_stream.next().await, restarted);
    asset(&origin, &second_url, 200, Some(&second_bytes)).await;
    asset(&origin, &first_url, 404, None).await;
    assert!(calls.try_recv().is_err());
    let actual = json!({"id":FEEDBACK,"revisions":[asset_revision(&initial_bytes),asset_revision(&first_bytes),asset_revision(&second_bytes)],
        "transports":["sse","websocket"],"legacyHintOrder":["graph","rebuilt"],
        "transientAbsentRetainsGraph":true,"whitespaceRetainsGraph":true,"restoreSameBytesIsInert":true,
        "previousRevisionServesExactBytes":true,"olderRevisionStatus":404,"unknownRevisionStatus":404,
        "bareUrlServesCurrentBytes":true,"literalScriptRevisionsTrackBoot":true,"reconnectSeesCurrentGraph":true,"restartSeesCurrentAssetRevision":true,
        "restartDoesNotRestoreEvictedBytes":true});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-plugin-graph.json")).unwrap();
    assert_eq!(
        actual,
        expected["bundleRebuild"],
        "ACTUAL bundleRebuild\n{}\nEND ACTUAL",
        serde_json::to_string_pretty(&actual).unwrap()
    );
    drop(restarted_stream);
    stop(child).await;
}

#[tokio::test]
async fn plugin_graph_stream_admits_only_local_gets_and_head_has_no_stream_body() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    stage(web.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let route = format!("{origin}/plugins/events");
    for offered_origin in [None, Some("https://foreign.invalid")] {
        let rejected = graph_socket(&origin, offered_origin).await;
        match rejected {
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                assert_eq!(response.status(), 403)
            }
            result => panic!("invalid graph socket origin must be refused: {result:?}"),
        }
    }
    for request in [
        client()
            .get(&route)
            .header("Origin", "https://foreign.invalid"),
        client()
            .get(&route)
            .header("Origin", &origin)
            .header("Sec-Fetch-Site", "cross-site"),
        client()
            .get(&route)
            .header("Origin", &origin)
            .header("Sec-Fetch-Site", "same-site"),
    ] {
        assert_eq!(request.send().await.unwrap().status(), 403);
    }
    assert_eq!(
        client()
            .post(&route)
            .header("Origin", &origin)
            .send()
            .await
            .unwrap()
            .status(),
        405
    );
    let head = client()
        .head(&route)
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    assert!(head.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    assert!(head.headers()["cache-control"]
        .to_str()
        .unwrap()
        .contains("no-store"));
    assert!(head.bytes().await.unwrap().is_empty());
    let mut stream = GraphStream::open(&origin).await;
    assert_eq!(stream.next().await, boot(&origin).await);
    drop(stream);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
