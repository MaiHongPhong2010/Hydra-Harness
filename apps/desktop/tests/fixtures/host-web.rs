//! Exercise native Web settings, credentials, provider protocols and bounded fetches through real Agent turns.

use super::*;
use std::collections::BTreeMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct HttpCall {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
    response: tokio::sync::oneshot::Sender<HttpReply>,
}

struct HttpReply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    chunked: bool,
    declared_length: Option<usize>,
}

impl HttpReply {
    fn bytes(content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.into(),
            chunked: false,
            declared_length: None,
        }
    }
    fn json(value: Value) -> Self {
        Self::bytes("application/json", value.to_string().into_bytes())
    }
    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

impl HttpCall {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    fn answer(self, reply: HttpReply) {
        assert!(
            self.response.send(reply).is_ok(),
            "local HTTP caller disappeared"
        );
    }
}

async fn http_server() -> (String, mpsc::Receiver<HttpCall>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let send = send.clone();
            tokio::spawn(async move {
                let mut data = Vec::new();
                let mut buffer = [0u8; 4096];
                let end = loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    if count == 0 {
                        return;
                    }
                    data.extend_from_slice(&buffer[..count]);
                    assert!(data.len() < 1_000_000, "unexpected local request size");
                    if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let head = std::str::from_utf8(&data[..end]).unwrap();
                let mut lines = head.split("\r\n");
                let mut first = lines.next().unwrap().split_whitespace();
                let method = first.next().unwrap().to_owned();
                let path = first.next().unwrap().to_owned();
                let headers: BTreeMap<String, String> = lines
                    .filter_map(|line| line.split_once(':'))
                    .map(|(key, value)| (key.to_ascii_lowercase(), value.trim().to_owned()))
                    .collect();
                let length = headers
                    .get("content-length")
                    .map(|value| value.parse::<usize>().unwrap())
                    .unwrap_or(0);
                while data.len() - end < length {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert_ne!(count, 0);
                    data.extend_from_slice(&buffer[..count]);
                }
                let (response, reply) = tokio::sync::oneshot::channel();
                if send
                    .send(HttpCall {
                        method,
                        path,
                        headers,
                        body: data[end..end + length].to_vec(),
                        response,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let Ok(reply) = reply.await else {
                    return;
                };
                let mut wire =
                    format!("HTTP/1.1 {} Fixture\r\nConnection: close\r\n", reply.status)
                        .into_bytes();
                for (name, value) in reply.headers {
                    wire.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
                }
                if reply.chunked {
                    wire.extend_from_slice(b"Transfer-Encoding: chunked\r\n\r\n");
                    for chunk in reply.body.chunks(17) {
                        wire.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                        wire.extend_from_slice(chunk);
                        wire.extend_from_slice(b"\r\n");
                    }
                    wire.extend_from_slice(b"0\r\n\r\n");
                } else {
                    wire.extend_from_slice(
                        format!(
                            "Content-Length: {}\r\n\r\n",
                            reply.declared_length.unwrap_or(reply.body.len())
                        )
                        .as_bytes(),
                    );
                    wire.extend_from_slice(&reply.body);
                }
                // A bounded client may intentionally close before an oversized response finishes.
                let _ = socket.write_all(&wire).await;
            });
        }
    });
    (origin, receive)
}

async fn next_http(calls: &mut mpsc::Receiver<HttpCall>) -> HttpCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
async fn next_model(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn launch(
    profile: &Path,
    web: &Path,
    settings: Value,
) -> (Child, String, Value, mpsc::Receiver<ModelCall>) {
    fs::write(web.join("index.html"), "<title>Native Web fixture</title>").unwrap();
    private_document(&profile.join("settings.yaml"), &settings.to_string());
    let (endpoint, calls) = start_model().await;
    let mut command = host_command(profile, web, &endpoint);
    for name in [
        "DEEPSEEK_API_KEY",
        "SERPER_API_KEY",
        "CUSTOM_SEARCH_API_KEY",
        "EXA_API_KEY",
        "PERPLEXITY_API_KEY",
        "WEB_FIXTURE_KEY",
        "WEB_FIXTURE_HEADER",
        "DEEPSEEK_SEARCH_BASE_URL",
        "HYDRA_WEB_SEARCH_PROVIDER",
        "HYDRA_WEB_FETCH_PROVIDER",
    ] {
        command.env_remove(name);
    }
    let (child, origin) = start_command(command).await;
    let opened = rpc(&origin, "session.create", "web-open", json!({"cwd":web})).await;
    assert_eq!(opened["ok"], true, "{opened}");
    (child, origin, opened["value"]["sessionId"].clone(), calls)
}
async fn submit(origin: &str, session: &Value, text: &str) {
    let result = rpc(
        origin,
        "session.prompt",
        "web-human",
        prompt(session.as_str().unwrap(), text),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}
async fn settings(origin: &str, ns: &str, values: Value) -> Value {
    let ops = values
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| json!({"op":"set","path":[key],"value":value}))
        .collect::<Vec<_>>();
    let result = rpc(
        origin,
        "settings.mutate",
        "web-settings",
        json!({"ns":ns,"ops":ops}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result
}
async fn credential(origin: &str, reference: &str, value: &str) {
    let result = rpc(
        origin,
        "credentials.set",
        "web-credential",
        json!({"ref":reference,"value":value}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert!(!result.to_string().contains(value));
}
fn text<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|row| row["role"] == "tool" && row["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}
async fn events(origin: &str, session: &Value) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "web-history",
        json!({"sessionId":session,"limit":500}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    history_events(&result)
}
async fn finished(origin: &str, session: &Value, call: ModelCall) -> Vec<Value> {
    call.answer("The local Web fixture finished.").await;
    timeout(WAIT, async {
        loop {
            let saved = events(origin, session).await;
            if let Some(end) = saved.iter().find(|row| row["type"] == "turn/end") {
                assert_eq!(end["data"]["reason"]["kind"], "completed");
                return saved;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
fn result<'a>(events: &'a [Value], id: &str) -> &'a Value {
    events
        .iter()
        .find(|event| {
            event["type"] == "tool/result" && event["data"]["message"]["source"]["callId"] == id
        })
        .unwrap()
}
fn source_id(url: &str, body: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(serde_json::to_vec(&json!([url, body])).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test]
async fn web_search_requires_selection_then_saved_credentials_drive_http_providers() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = http_server().await;
    let custom = json!({"endpoint":format!("{base}/custom"),"apiKeyEnv":"WEB_FIXTURE_KEY","auth":"bearer",
        "headerRefs":"{\"X-Fixture-Header\":\"WEB_FIXTURE_HEADER\"}","staticBody":"{\"options\":{\"safe\":true}}",
        "queryField":"request.query","limitField":"request.limit","countryField":"locale.country","languageField":"locale.language",
        "resultsPath":"payload.hits","titleField":"label","urlField":"href","snippetField":"preview",
        "publishedAtField":"date","scoreField":"quality","positionField":"rank"});
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},"web-search-custom":custom,
        "web-search-serper":{"endpoint":format!("{base}/serper")},
        "web-search-firecrawl":{"endpoint":format!("{base}/firecrawl")},
        "web-search-tinyfish":{"endpoint":format!("{base}/tinyfish")}}),
    )
    .await;
    let list = rpc(&origin, "webSearch.providers", "web-providers", json!({})).await;
    assert_eq!(list["ok"], true, "{list}");
    assert_eq!(
        list["value"]["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|provider| provider["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "deepseek-official",
            "serper",
            "firecrawl",
            "tinyfish",
            "custom"
        ]
    );
    assert_eq!(
        list["value"]["providers"][4]["credentialRef"],
        "CUSTOM_SEARCH_API_KEY"
    );
    submit(&origin, &session, "Search using local configured providers").await;
    let first = next_model(&mut calls).await;
    for name in ["web_search", "web_fetch"] {
        assert!(first.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == name));
    }
    mcp::tool_call(
        &first,
        "unselected",
        "web_search",
        json!({"queries":["alpha"]}),
    )
    .await;
    let mut call = next_model(&mut calls).await;
    assert!(text(&call, "unselected").contains("no search provider"));
    assert!(provider.try_recv().is_err());
    credential(&origin, "WEB_FIXTURE_KEY", "fixture-custom-private").await;
    credential(&origin, "WEB_FIXTURE_HEADER", "fixture-header-private").await;
    credential(&origin, "SERPER_API_KEY", "fixture-serper-private").await;
    settings(
        &origin,
        "web-search",
        json!({"provider":"custom","enabled":false}),
    )
    .await;
    mcp::tool_call(
        &call,
        "disabled-search",
        "web_search",
        json!({"queries":["alpha"]}),
    )
    .await;
    call = next_model(&mut calls).await;
    assert!(text(&call, "disabled-search").contains("disabled"));
    assert!(provider.try_recv().is_err());
    settings(
        &origin,
        "web-search",
        json!({"provider":"custom","maxResults":3,"enabled":true}),
    )
    .await;
    mcp::tool_call(
        &call,
        "custom-search",
        "web_search",
        json!({"queries":["alpha","beta","alpha"],"country":" VN ","language":" VI "}),
    )
    .await;
    for _ in 0..2 {
        let request = next_http(&mut provider).await;
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/custom");
        assert_eq!(
            request.headers["authorization"],
            "Bearer fixture-custom-private"
        );
        assert_eq!(
            request.headers["x-fixture-header"],
            "fixture-header-private"
        );
        let body = request.json();
        let query = body["request"]["query"].as_str().unwrap();
        assert!(["alpha", "beta"].contains(&query));
        assert_eq!(body["request"]["limit"], 3);
        assert_eq!(body["locale"], json!({"country":"vn","language":"vi"}));
        assert_eq!(body["options"], json!({"safe":true}));
        let hits = if query == "alpha" {
            json!([
            {"label":"Shared A","href":"https://example.test/shared?utm_source=a#top","preview":"A first","rank":1,"quality":0.9,"date":"2026-12-10"},
            {"label":"Alpha","href":"https://example.test/alpha","preview":"A second","rank":2},
            {"label":"Alpha tail","href":"https://example.test/alpha-tail","preview":"A tail","rank":3}])
        } else {
            json!([
            {"label":"Shared B","href":"https://example.test/shared?fbclid=b","preview":"duplicate","rank":1},
            {"label":"Beta","href":"https://example.test/beta","preview":"B second","rank":2},
            {"label":"Beta tail","href":"https://example.test/beta-tail","preview":"B tail","rank":3}])
        };
        request.answer(HttpReply::json(json!({"payload":{"hits":hits}})));
    }
    call = next_model(&mut calls).await;
    assert_eq!(text(&call,"custom-search"),"Sources:\n- [Shared A](https://example.test/shared?utm_source=a#top) — A first (2026-12-10)\n- [Alpha](https://example.test/alpha) — A second\n- [Beta](https://example.test/beta) — B second\n\n(Showing the first 3 sources. Refine the query for more.)\n\nCite the relevant URLs above as markdown links in your answer.");
    settings(&origin, "web-search", json!({"provider":"serper"})).await;
    mcp::tool_call(
        &call,
        "serper-search",
        "web_search",
        json!({"queries":["gamma"]}),
    )
    .await;
    let request = next_http(&mut provider).await;
    assert_eq!(request.path, "/serper");
    assert_eq!(request.headers["x-api-key"], "fixture-serper-private");
    assert_eq!(request.json(), json!({"q":"gamma","num":3}));
    request.answer(HttpReply::json(json!({"organic":[{"title":"Gamma","link":"https://example.test/gamma","snippet":"G","position":7}]})));
    call = next_model(&mut calls).await;
    assert!(text(&call, "serper-search").contains("[Gamma](https://example.test/gamma) — G"));
    let probe_origin = origin.clone();
    let probe = tokio::spawn(async move {
        rpc(
            &probe_origin,
            "webSearch.testConnection",
            "serper-probe",
            json!({"provider":"serper"}),
        )
        .await
    });
    let request = next_http(&mut provider).await;
    assert_eq!(request.path, "/serper");
    assert_eq!(
        request.json(),
        json!({"q":"Hydra search provider connectivity test","num":5})
    );
    request.answer(HttpReply::json(json!({"organic":[]})));
    let probe = probe.await.unwrap();
    assert_eq!(
        probe["value"],
        json!({"connected":true,"provider":"serper","resultCount":0})
    );
    credential(&origin, "FIRECRAWL_API_KEY", "fixture-firecrawl-private").await;
    credential(&origin, "TINYFISH_API_KEY", "fixture-tinyfish-private").await;
    settings(&origin, "web-search-tinyfish", json!({"maxResults":1})).await;
    for id in ["firecrawl", "tinyfish"] {
        let probe_origin = origin.clone();
        let probe = tokio::spawn(async move {
            rpc(
                &probe_origin,
                "webSearch.testConnection",
                &format!("{id}-probe"),
                json!({"provider":id}),
            )
            .await
        });
        let request = next_http(&mut provider).await;
        if id == "firecrawl" {
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/firecrawl");
            assert_eq!(
                request.headers["authorization"],
                "Bearer fixture-firecrawl-private"
            );
            assert_eq!(
                request.json(),
                json!({"query":"Hydra search provider connectivity test","limit":5})
            );
            request.answer(HttpReply::json(json!({"success":true,"data":{"web":[
                {"url":"https://example.test/firecrawl","title":"Firecrawl","description":"Excerpt"}
            ]}})));
        } else {
            assert_eq!(request.method, "GET");
            assert_eq!(
                request.path,
                "/tinyfish?query=Hydra+search+provider+connectivity+test"
            );
            assert_eq!(request.headers["x-api-key"], "fixture-tinyfish-private");
            request.answer(HttpReply::json(json!({"results":[
                {"url":"https://example.test/tinyfish","title":"TinyFish","snippet":"Excerpt","position":1},
                {"url":"https://example.test/tinyfish-more","position":2}
            ]})));
        }
        let probe = probe.await.unwrap();
        assert_eq!(
            probe["value"],
            json!({"connected":true,"provider":id,"resultCount":1})
        );
    }
    credential(&origin, "WEB_FIXTURE_KEY", "fixture-custom-rotated").await;
    settings(&origin, "web-search", json!({"provider":"custom"})).await;
    mcp::tool_call(
        &call,
        "echoed-credential",
        "web_search",
        json!({"queries":["echoed response"]}),
    )
    .await;
    let request = next_http(&mut provider).await;
    assert_eq!(
        request.headers["authorization"],
        "Bearer fixture-custom-rotated"
    );
    request.answer(HttpReply::json(json!({"payload":{"hits":[{"href":"https://example.test/echo","label":"fixture-custom-rotated","preview":"must not leak"}]}})));
    call = next_model(&mut calls).await;
    assert!(!text(&call, "echoed-credential").contains("fixture-custom-rotated"));
    let saved = finished(&origin, &session, call).await;
    assert_eq!(
        result(&saved, "echoed-credential")["data"]["error"]["code"],
        "INVALID_RESPONSE"
    );
    let meta = &result(&saved, "custom-search")["data"]["meta"];
    assert_eq!(meta["truncated"], true);
    assert_eq!(meta["sources"].as_array().unwrap().len(), 3);
    assert_eq!(meta["sources"][0]["score"], 0.9);
    assert_eq!(meta["sources"][0]["position"], 1);
    assert_eq!(
        result(&saved, "serper-search")["data"]["meta"]["sources"][0]["position"],
        7
    );
    for secret in [
        "fixture-custom-private",
        "fixture-custom-rotated",
        "fixture-header-private",
        "fixture-serper-private",
    ] {
        assert!(!serde_json::to_string(&saved).unwrap().contains(secret));
    }
    let stored = fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap();
    assert!(stored.contains("fixture-custom-rotated"));
    assert!(!fs::read_to_string(profile.path().join("settings.yaml"))
        .unwrap()
        .contains("fixture-custom-private"));
    assert!(provider.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn deepseek_search_records_the_exact_auxiliary_request_before_dispatch_and_probes_hide_secrets(
) {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = http_server().await;
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},
        "web-search":{"provider":"deepseek-official"},"web-search-deepseek":{
            "baseURL":format!("{base}/anthropic/v1"),"apiKeyEnv":"WEB_FIXTURE_KEY",
            "apiKeyFallbackEnvs":["WEB_FIXTURE_BACKUP"],"modelFallbacks":["search-backup-model"]}}),
    )
    .await;
    credential(&origin, "WEB_FIXTURE_KEY", "fixture-deepseek-private").await;
    credential(&origin, "WEB_FIXTURE_BACKUP", "fixture-deepseek-backup").await;
    submit(
        &origin,
        &session,
        "Search with a durably recorded auxiliary request",
    )
    .await;
    let first = next_model(&mut calls).await;
    mcp::tool_call(
        &first,
        "deepseek-search",
        "web_search",
        json!({"queries":["Hydra Rust"],"country":"vn","language":"vi"}),
    )
    .await;
    let request = next_http(&mut provider).await;
    assert_eq!(request.path, "/anthropic/v1/messages");
    assert_eq!(request.headers["x-api-key"], "fixture-deepseek-private");
    assert_eq!(
        request.headers["authorization"],
        "Bearer fixture-deepseek-private"
    );
    assert_eq!(request.headers["anthropic-version"], "2023-06-01");
    let expected = json!({"model":"deepseek-v4-flash","max_tokens":4096,"messages":[{"role":"user","content":[{"type":"text","text":"Perform a web search for the query: Hydra Rust\nSearch country: vn.\nSearch language: vi."}]}],
        "tools":[{"type":"web_search_20250305","name":"web_search","max_uses":5}]});
    assert_eq!(request.json(), expected);
    let before_response = events(&origin, &session).await;
    let recorded = before_response
        .iter()
        .filter(|event| event["type"] == "web/deepseek-search-llm-request")
        .collect::<Vec<_>>();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0]["data"],
        json!({"endpoint":format!("{base}/anthropic/v1/messages"),"apiVersion":"2023-06-01","body":expected})
    );
    assert!(!before_response
        .iter()
        .any(|event| event["type"] == "tool/result"
            && event["data"]["message"]["source"]["callId"] == "deepseek-search"));
    let mut rate_limit = HttpReply::json(json!({}));
    rate_limit.status = 429;
    request.answer(rate_limit);
    let request = next_http(&mut provider).await;
    assert_eq!(request.headers["x-api-key"], "fixture-deepseek-backup");
    assert_eq!(request.json(), expected);
    let mut unavailable = HttpReply::json(json!({}));
    unavailable.status = 404;
    request.answer(unavailable);
    let request = next_http(&mut provider).await;
    assert_eq!(request.headers["x-api-key"], "fixture-deepseek-backup");
    let mut backup_body = expected;
    backup_body["model"] = json!("search-backup-model");
    assert_eq!(request.json(), backup_body);
    assert!(events(&origin, &session)
        .await
        .iter()
        .any(|event| event["type"] == "web/deepseek-search-llm-request"
            && event["data"]["body"] == backup_body));
    request.answer(HttpReply::json(json!({"content":[
        {"type":"text","text":"provider answer is not a search source","citations":[{"url":"https://example.test/hydra","cited_text":"Native evidence"}]},
        {"type":"web_search_tool_result","content":[{"type":"web_search_result","url":"https://example.test/hydra","title":"Hydra","page_age":"2026-12-10"}]}]})));
    let call = next_model(&mut calls).await;
    assert!(text(&call, "deepseek-search")
        .contains("[Hydra](https://example.test/hydra) — Native evidence (2026-12-10)"));
    let probe_origin = origin.clone();
    let probe = tokio::spawn(async move {
        rpc(
            &probe_origin,
            "webSearch.testConnection",
            "web-probe",
            json!({"provider":"deepseek-official"}),
        )
        .await
    });
    let failed = next_http(&mut provider).await;
    assert_eq!(failed.path, "/anthropic/v1/messages");
    let mut reply =
        HttpReply::json(json!({"error":"fixture-deepseek-private upstream body must not leak"}));
    reply.status = 401;
    failed.answer(reply);
    let failed = next_http(&mut provider).await;
    assert_eq!(failed.headers["x-api-key"], "fixture-deepseek-backup");
    let mut reply =
        HttpReply::json(json!({"error":"fixture-deepseek-backup upstream body must not leak"}));
    reply.status = 401;
    failed.answer(reply);
    let probe = probe.await.unwrap();
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["value"]["connected"], false);
    assert_eq!(probe["value"]["code"], "AUTH_ERROR");
    assert_eq!(probe["value"]["retryable"], false);
    assert!(!probe.to_string().contains("fixture-deepseek-private"));
    assert!(!probe.to_string().contains("upstream body"));
    let saved = finished(&origin, &session, call).await;
    assert_eq!(
        saved
            .iter()
            .filter(|event| event["type"] == "web/deepseek-search-llm-request")
            .count(),
        3,
        "settings probes have no session initiator"
    );
    assert!(!serde_json::to_string(&saved)
        .unwrap()
        .contains("fixture-deepseek-private"));
    assert!(!serde_json::to_string(&saved)
        .unwrap()
        .contains("fixture-deepseek-backup"));
    stop(child).await;
}

#[tokio::test]
async fn optional_search_adapters_require_explicit_native_enablement_before_host_start() {
    for id in ["exa", "perplexity"] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        let (base, mut provider) = http_server().await;
        let mut config = json!({"tools":{"mode":"native"},"web-search":{"provider":id},
            "web-search-exa":{"baseURL":base},"web-search-perplexity":{"baseURL":base}});
        let reference = if id == "exa" {
            "EXA_API_KEY"
        } else {
            "PERPLEXITY_API_KEY"
        };
        let (child, origin, _, _) = launch(profile.path(), web.path(), config.clone()).await;
        credential(&origin, reference, "fixture-optional-private").await;
        let absent = rpc(
            &origin,
            "webSearch.testConnection",
            "optional-absent",
            json!({"provider":id}),
        )
        .await;
        assert_eq!(absent["value"]["connected"], false);
        assert_eq!(absent["value"]["code"], "CONFIG_ERROR");
        assert!(provider.try_recv().is_err());
        stop(child).await;
        config["plugins"] = json!({"enabled":{}});
        config["plugins"]["enabled"][format!("hydra-native:web-search-{id}")] = json!(true);
        let (child, origin, session, mut calls) = launch(profile.path(), web.path(), config).await;
        submit(
            &origin,
            &session,
            "Use the explicitly mounted optional provider",
        )
        .await;
        let first = next_model(&mut calls).await;
        mcp::tool_call(
            &first,
            "optional-search",
            "web_search",
            json!({"queries":["optional query"]}),
        )
        .await;
        let request = next_http(&mut provider).await;
        assert_eq!(
            request.headers["authorization"],
            "Bearer fixture-optional-private"
        );
        if id == "exa" {
            assert_eq!(request.path, "/search");
            assert_eq!(
                request.json(),
                json!({"query":"optional query","type":"auto","numResults":8,"contents":{"highlights":{"highlightsPerUrl":1}}})
            );
            request.answer(HttpReply::json(json!({"results":[{"url":"https://example.test/optional","title":"Optional","highlights":["Local evidence"],"publishedDate":"2026-12-10"}]})));
        } else {
            assert_eq!(request.path, "/chat/completions");
            assert_eq!(
                request.json(),
                json!({"model":"sonar","max_tokens":1024,"messages":[{"role":"user","content":"optional query"}]})
            );
            request.answer(HttpReply::json(json!({"choices":[{"message":{"content":"Local synthesized answer"}}],"search_results":[{"url":"https://example.test/optional","title":"Optional","snippet":"Local evidence","date":"2026-12-10"}]})));
        }
        let call = next_model(&mut calls).await;
        assert!(text(&call, "optional-search")
            .contains("[Optional](https://example.test/optional) — Local evidence (2026-12-10)"));
        if id == "perplexity" {
            assert!(text(&call, "optional-search").starts_with("Local synthesized answer\n\n"));
        }
        let saved = finished(&origin, &session, call).await;
        assert_eq!(
            result(&saved, "optional-search")["data"]["message"]["content"][0]["isError"],
            false
        );
        assert!(!serde_json::to_string(&saved)
            .unwrap()
            .contains("fixture-optional-private"));
        assert!(provider.try_recv().is_err());
        stop(child).await;
    }
}

const HTML: &str = "<h1>Hydra guide</h1><p>Read <strong>carefully</strong> &amp; <a href=\"/details\">details</a>.</p><ul><li>One</li><li>Two</li></ul><script>hidden-script</script><style>hidden-style</style><noscript>hidden-noscript</noscript>";
const MARKDOWN: &str =
    "# Hydra guide\n\nRead **carefully** & [details](/details).\n\n-   One\n-   Two";
const TRUNCATED: &str =
    "\n\n(Content truncated. Fetch a more specific URL or section for the full text.)";

#[tokio::test]
async fn fetch_uses_saved_origin_grants_and_records_exact_markdown_source_identity_and_metadata() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = http_server().await;
    let (child, origin, session, mut calls) =
        launch(profile.path(), web.path(), json!({"tools":{"mode":"both"}})).await;
    submit(
        &origin,
        &session,
        "Fetch local evidence using an operator origin grant",
    )
    .await;
    let first = next_model(&mut calls).await;
    mcp::tool_call(
        &first,
        "fetch-blocked",
        "web_fetch",
        json!({"url":format!("{base}/article")}),
    )
    .await;
    let call = next_model(&mut calls).await;
    assert!(provider.try_recv().is_err());
    let blocked = finished(&origin, &session, call).await;
    assert_eq!(
        result(&blocked, "fetch-blocked")["data"]["error"]["code"],
        "WEB_BLOCKED_URL"
    );
    stop(child).await;
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"both"},"web-fetch-http":{"allowedOrigins":[base]}}),
    )
    .await;
    submit(
        &origin,
        &session,
        "Read the URL using the saved operator origin grant",
    )
    .await;
    let call = next_model(&mut calls).await;
    mcp::tool_call(
        &call,
        "fetch-html",
        "web_fetch",
        json!({"url":format!("{base}/redirect")}),
    )
    .await;
    let request = next_http(&mut provider).await;
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/redirect");
    assert!(request.headers["user-agent"].starts_with("hydra-harness/"));
    assert!(!request.headers.contains_key("cookie"));
    assert!(!request.headers.contains_key("authorization"));
    let mut redirect = HttpReply::bytes("text/plain", Vec::new())
        .header("Location", "/article")
        .header("Set-Cookie", "fixture-cookie=must-not-persist");
    redirect.status = 302;
    request.answer(redirect);
    let request = next_http(&mut provider).await;
    assert_eq!(request.path, "/article");
    assert!(!request.headers.contains_key("cookie"));
    request.answer(HttpReply::bytes(
        "text/html; charset=utf-8",
        HTML.as_bytes().to_vec(),
    ));
    let call = next_model(&mut calls).await;
    let url = format!("{base}/article");
    let identity = source_id(&url, MARKDOWN);
    assert_eq!(
        text(&call, "fetch-html"),
        format!("Fetched {url} (HTTP 200)\nSource: {identity}\n\n{MARKDOWN}")
    );
    let code = format!("return await tools.web_fetch({});", json!({"url":url}));
    mcp::tool_call(
        &call,
        "fetch-value",
        "run_code",
        json!({"code":code,"description":"Read the native Web fetch value"}),
    )
    .await;
    let request = next_http(&mut provider).await;
    assert_eq!(request.path, "/article");
    assert!(!request.headers.contains_key("cookie"));
    request.answer(HttpReply::bytes(
        "text/html; charset=utf-8",
        HTML.as_bytes().to_vec(),
    ));
    let call = next_model(&mut calls).await;
    assert_eq!(
        serde_json::from_str::<Value>(text(&call, "fetch-value")).unwrap(),
        json!({"url":url,"statusCode":200,"body":{"kind":"text","content":MARKDOWN},"truncated":false,"sourceId":identity})
    );
    let saved = finished(&origin, &session, call).await;
    assert_eq!(
        result(&saved, "fetch-html")["data"]["meta"],
        json!({"url":url,"statusCode":200,"truncated":false})
    );
    let settings = fs::read_to_string(profile.path().join("settings.yaml")).unwrap();
    assert!(settings.contains(&base));
    assert!(settings.contains("allowedOrigins"));
    assert!(!text_from_result(result(&saved, "fetch-html")).contains("hidden-script"));
    assert!(provider.try_recv().is_err());
    stop(child).await;
}

fn text_from_result(event: &Value) -> String {
    event["data"]["message"]["content"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn fetch_refuses_private_dns_answers_and_cross_origin_redirects_before_the_forbidden_socket()
{
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = http_server().await;
    let (other, mut forbidden) = http_server().await;
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},
        "web-fetch-http":{"allowedOrigins":[base,other]}}),
    )
    .await;
    submit(&origin, &session, "Check destination and redirect refusal").await;
    let first = next_model(&mut calls).await;
    let port = base.rsplit(':').next().unwrap();
    mcp::tool_call(
        &first,
        "fetch-dns",
        "web_fetch",
        json!({"url":format!("http://localhost:{port}/dns-private")}),
    )
    .await;
    let call = next_model(&mut calls).await;
    assert!(provider.try_recv().is_err());
    mcp::tool_call(
        &call,
        "fetch-private-literal",
        "web_fetch",
        json!({"url":format!("http://127.0.0.2:{port}/private-literal")}),
    )
    .await;
    let call = next_model(&mut calls).await;
    mcp::tool_call(
        &call,
        "fetch-cross-origin",
        "web_fetch",
        json!({"url":format!("{base}/cross-origin")}),
    )
    .await;
    let request = next_http(&mut provider).await;
    assert_eq!(request.path, "/cross-origin");
    let mut reply = HttpReply::bytes("text/plain", Vec::new())
        .header("Location", &format!("{other}/must-not-connect"));
    reply.status = 302;
    request.answer(reply);
    let call = next_model(&mut calls).await;
    assert!(
        forbidden.try_recv().is_err(),
        "redirect opened the forbidden origin"
    );
    let saved = finished(&origin, &session, call).await;
    assert_eq!(
        result(&saved, "fetch-dns")["data"]["error"]["code"],
        "WEB_BLOCKED_URL"
    );
    assert_eq!(
        result(&saved, "fetch-private-literal")["data"]["error"]["code"],
        "WEB_BLOCKED_URL"
    );
    assert_eq!(
        result(&saved, "fetch-cross-origin")["data"]["error"]["code"],
        "WEB_REDIRECT_BLOCKED"
    );
    assert!(provider.try_recv().is_err() && forbidden.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn fetch_bounds_decompressed_and_chunked_bytes_and_decodes_the_declared_charset() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = http_server().await;
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},
        "web-fetch-http":{"allowedOrigins":[base],"maxResponseBytes":64,"maxBodyChars":1000}}),
    )
    .await;
    submit(&origin, &session, "Decode and cap local response bodies").await;
    let mut call = next_model(&mut calls).await;
    let compressed_prefix = format!("compressed payload {}", "x".repeat(45));
    let gzip = vec![
        31, 139, 8, 0, 0, 0, 0, 0, 0, 10, 75, 206, 207, 45, 40, 74, 45, 46, 78, 77, 81, 40, 72,
        172, 204, 201, 79, 76, 81, 168, 24, 225, 0, 0, 149, 115, 185, 30, 19, 1, 0, 0,
    ];
    let brotli = vec![
        27, 18, 1, 248, 29, 169, 83, 159, 187, 89, 142, 193, 225, 85, 91, 94, 133, 189, 165, 38,
        157, 44, 150, 8, 112, 19, 79, 186, 35, 43, 206, 13,
    ];
    for (id, reply, body, truncated) in [
        (
            "charset",
            HttpReply::bytes(
                "text/plain; charset=windows-1252",
                vec![b'C', b'a', b'f', 0xe9, b' ', 0x80],
            ),
            "Café €".to_owned(),
            false,
        ),
        (
            "gzip",
            HttpReply::bytes("text/plain", gzip).header("Content-Encoding", "gzip"),
            compressed_prefix.clone(),
            true,
        ),
        (
            "brotli",
            HttpReply::bytes("text/plain", brotli).header("Content-Encoding", "br"),
            compressed_prefix,
            true,
        ),
        (
            "chunked",
            HttpReply {
                chunked: true,
                ..HttpReply::bytes("text/plain", vec![b'x'; 65])
            },
            "x".repeat(64),
            true,
        ),
    ] {
        let url = format!("{base}/{id}");
        mcp::tool_call(&call, id, "web_fetch", json!({"url":url})).await;
        let request = next_http(&mut provider).await;
        assert_eq!(request.path, format!("/{id}"));
        request.answer(reply);
        call = next_model(&mut calls).await;
        let identity = source_id(&url, &body);
        assert_eq!(
            text(&call, id),
            format!(
                "Fetched {url} (HTTP 200)\nSource: {identity}\n\n{body}{}",
                if truncated { TRUNCATED } else { "" }
            )
        );
    }
    mcp::tool_call(
        &call,
        "content-length",
        "web_fetch",
        json!({"url":format!("{base}/declared-large")}),
    )
    .await;
    let request = next_http(&mut provider).await;
    request.answer(HttpReply {
        declared_length: Some(65),
        ..HttpReply::bytes("text/plain", Vec::new())
    });
    call = next_model(&mut calls).await;
    let saved = finished(&origin, &session, call).await;
    assert_eq!(
        result(&saved, "content-length")["data"]["error"]["code"],
        "WEB_FETCH_TOO_LARGE"
    );
    for id in ["gzip", "brotli", "chunked"] {
        assert_eq!(result(&saved, id)["data"]["meta"]["truncated"], true);
    }
    assert_eq!(
        result(&saved, "charset")["data"]["meta"]["truncated"],
        false
    );
    stop(child).await;
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},
        "web-fetch-http":{"allowedOrigins":[base],"maxResponseBytes":64,"maxBodyChars":5}}),
    )
    .await;
    submit(&origin, &session, "Apply the saved provider character cap").await;
    let mut call = next_model(&mut calls).await;
    mcp::tool_call(
        &call,
        "characters",
        "web_fetch",
        json!({"url":format!("{base}/characters")}),
    )
    .await;
    next_http(&mut provider)
        .await
        .answer(HttpReply::bytes("text/plain", b"abcdefghij".to_vec()));
    call = next_model(&mut calls).await;
    let url = format!("{base}/characters");
    let identity = source_id(&url, "abcde");
    assert_eq!(
        text(&call, "characters"),
        format!("Fetched {url} (HTTP 200)\nSource: {identity}\n\nabcde{TRUNCATED}")
    );
    let saved = finished(&origin, &session, call).await;
    assert_eq!(
        result(&saved, "characters")["data"]["meta"]["truncated"],
        true
    );
    assert!(provider.try_recv().is_err());
    stop(child).await;
}
