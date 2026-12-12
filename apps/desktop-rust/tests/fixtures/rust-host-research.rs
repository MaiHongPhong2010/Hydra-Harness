//! Exercise durable root research charges through native, Code Mode and child tool dispatch.

use super::*;
use tokio::sync::oneshot;

const SESSION: &str = "research-fixture";
const DENIED: &str = "RESEARCH_BUDGET_EXHAUSTED: Research budget exhausted for this task and its subagents. Use the evidence already collected.";

struct HttpCall {
    method: String,
    path: String,
    headers: hyper::HeaderMap,
    body: Value,
    response: oneshot::Sender<(u16, String, String)>,
}

impl HttpCall {
    fn answer(self, status: u16, kind: &str, body: &str) {
        self.response.send((status, kind.into(), body.into())).ok();
    }

    fn search(self) {
        assert_eq!(self.method, "POST");
        assert_eq!(self.path, "/search");
        assert_eq!(self.headers["x-api-key"], "research-loopback-key");
        self.answer(200, "application/json", &json!({"organic":[{
            "title":"Research evidence","link":"https://example.test/research","snippet":"Collected local search evidence.","position":1
        }]}).to_string());
    }
}

async fn http_server() -> (String, mpsc::Receiver<HttpCall>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let send = send.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let send = send.clone();
                    async move {
                        let method = request.method().to_string();
                        let path = request.uri().path().to_owned();
                        let headers = request.headers().clone();
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let body = if bytes.is_empty() {
                            Value::Null
                        } else {
                            serde_json::from_slice(&bytes).unwrap()
                        };
                        let (response, result) = oneshot::channel();
                        send.send(HttpCall {
                            method,
                            path,
                            headers,
                            body,
                            response,
                        })
                        .await
                        .ok();
                        let (status, kind, body) = result.await.unwrap_or((
                            503,
                            "text/plain".into(),
                            "Fixture response dropped".into(),
                        ));
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", kind)
                                .body(http_body_util::Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await
                    .ok();
            });
        }
    });
    (origin, receive)
}

async fn next_http(calls: &mut mpsc::Receiver<HttpCall>) -> HttpCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn start(
    profile: &Path,
    web: &Path,
    endpoint: &str,
    base: &str,
    policy: Value,
    preset: &str,
) -> (Child, String) {
    fs::write(
        web.join("index.html"),
        "<title>Research admission fixture</title>",
    )
    .unwrap();
    private_document(
        &profile.join("settings.yaml"),
        &json!({
            "research-policy":policy,"web-search":{"provider":"serper"},
            "web-search-serper":{"endpoint":format!("{base}/search")},
            "web-fetch-http":{"allowedOrigins":[base]}
        })
        .to_string(),
    );
    private_document(
        &profile.join(".env"),
        "SERPER_API_KEY=research-loopback-key\n",
    );
    let mut command = host_command(profile, web, endpoint);
    for name in [
        "SERPER_API_KEY",
        "HYDRA_WEB_SEARCH_PROVIDER",
        "HYDRA_WEB_FETCH_PROVIDER",
    ] {
        command.env_remove(name);
    }
    let (child, origin) = start_command(command).await;
    let workspace = rpc(
        &origin,
        "workspace.create",
        "research-workspace",
        json!({"path":web}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let created = rpc(&origin, "session.create", "research-session", json!({
        "sessionId":SESSION,"workspaceId":workspace["value"]["workspace"]["workspaceId"],"agentPreset":preset
    })).await;
    assert_eq!(created["ok"], true, "{created}");
    (child, origin)
}

async fn submit(origin: &str, text: &str) {
    let response = rpc(
        origin,
        "session.prompt",
        &uuid::Uuid::new_v4().to_string(),
        prompt(SESSION, text),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn history(origin: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "research-history",
        json!({"sessionId":SESSION,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    history_events(&response)
}

fn charges(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| event["type"] == "research/charge")
        .map(|event| event["data"].clone())
        .collect()
}

fn text<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap()
}

async fn finish(origin: &str, call: ModelCall, ends: usize) -> Vec<Value> {
    call.answer("Research used the admitted local evidence.")
        .await;
    timeout(WAIT, async {
        loop {
            let events = history(origin).await;
            let completed: Vec<_> = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect();
            if completed.len() == ends {
                assert_eq!(
                    completed.last().unwrap()["data"]["reason"]["kind"],
                    "completed"
                );
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn research_search_query_and_fetch_caps_charge_before_dispatch_and_survive_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut http) = http_server().await;
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(
        profile.path(),
        web.path(),
        &endpoint,
        &base,
        json!({"maxSearchCalls":2,"maxQueries":2,"maxFetches":1}),
        "standard",
    )
    .await;
    submit(
        &origin,
        "Collect evidence within the configured research budget.",
    )
    .await;
    let parent = next(&mut calls).await;
    mcp::tool_call(
        &parent,
        "research-search",
        "web_search",
        json!({"queries":["alpha","beta","alpha"]}),
    )
    .await;
    let first = next_http(&mut http).await;
    assert_eq!(
        charges(&history(&origin).await),
        vec![json!({"owner":SESSION,"kind":"search","queries":2})]
    );
    let first_query = first.body["q"].as_str().unwrap().to_owned();
    first.search();
    let second = next_http(&mut http).await;
    assert_ne!(second.body["q"], first_query);
    second.search();
    let parent = next(&mut calls).await;
    let search_output = text(&parent, "research-search").to_owned();
    assert!(search_output.contains("Collected local search evidence."));
    mcp::tool_call(
        &parent,
        "research-query-denied",
        "web_search",
        json!({"queries":["gamma"]}),
    )
    .await;
    let parent = next(&mut calls).await;
    let query_denial = text(&parent, "research-query-denied").to_owned();
    assert!(query_denial.starts_with(DENIED), "{query_denial}");
    assert!(http.try_recv().is_err());
    mcp::tool_call(
        &parent,
        "research-fetch",
        "web_fetch",
        json!({"url":format!("{base}/article")}),
    )
    .await;
    let fetch = next_http(&mut http).await;
    assert_eq!(fetch.method, "GET");
    assert_eq!(fetch.path, "/article");
    assert_eq!(charges(&history(&origin).await).len(), 2);
    fetch.answer(200, "text/plain", "Admitted local fetch evidence.");
    let parent = next(&mut calls).await;
    assert!(text(&parent, "research-fetch").contains("Admitted local fetch evidence."));
    mcp::tool_call(
        &parent,
        "research-fetch-denied",
        "web_fetch",
        json!({"url":format!("{base}/never")}),
    )
    .await;
    let parent = next(&mut calls).await;
    let fetch_denial = text(&parent, "research-fetch-denied").to_owned();
    assert!(fetch_denial.starts_with(DENIED), "{fetch_denial}");
    assert!(http.try_recv().is_err());
    let saved = finish(&origin, parent, 1).await;
    let expected =
        serde_json::from_str::<Value>(include_str!("../snapshots/native-research-policy.json"))
            .unwrap();
    let actual = json!({"searchOutput":search_output,"queryDenial":query_denial,"fetchDenial":fetch_denial,"charges":charges(&saved)});
    assert_eq!(
        actual,
        expected,
        "{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin).await, saved);
    submit(
        &origin,
        "Continue using the existing evidence without resetting research limits.",
    )
    .await;
    let parent = next(&mut calls).await;
    mcp::tool_call(
        &parent,
        "research-resumed-denied",
        "web_fetch",
        json!({"url":format!("{base}/still-denied")}),
    )
    .await;
    let parent = next(&mut calls).await;
    assert!(text(&parent, "research-resumed-denied").starts_with(DENIED));
    assert!(http.try_recv().is_err());
    assert_eq!(charges(&finish(&origin, parent, 2).await), charges(&saved));
    stop(child).await;
}

#[tokio::test]
async fn research_code_mode_enforces_the_same_fetch_cap() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut http) = http_server().await;
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(
        profile.path(),
        web.path(),
        &endpoint,
        &base,
        json!({"maxFetches":1}),
        "code",
    )
    .await;
    submit(
        &origin,
        "Use Code Mode for research while retaining the shared fetch cap.",
    )
    .await;
    let parent = next(&mut calls).await;
    let code = format!("await tools.web_fetch({});try{{await tools.web_fetch({});console.log('UNEXPECTED_ADMISSION');}}catch(error){{console.log(String(error));}}",
        json!({"url":format!("{base}/code-first")}), json!({"url":format!("{base}/code-denied")}));
    mcp::tool_call(
        &parent,
        "research-program",
        "run_code",
        json!({"code":code,"description":"Enforce the same research budget inside Code Mode."}),
    )
    .await;
    let request = next_http(&mut http).await;
    assert_eq!(request.path, "/code-first");
    request.answer(200, "text/plain", "Code Mode local evidence.");
    let parent = next(&mut calls).await;
    let output = text(&parent, "research-program");
    assert!(output.contains(DENIED), "{output}");
    assert!(!output.contains("UNEXPECTED_ADMISSION"));
    assert!(http.try_recv().is_err());
    assert_eq!(
        charges(&finish(&origin, parent, 1).await),
        vec![json!({"owner":SESSION,"kind":"fetch","queries":0})]
    );
    stop(child).await;
}

#[tokio::test]
async fn research_descendant_admission_uses_the_parent_root_budget() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut http) = http_server().await;
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(
        profile.path(),
        web.path(),
        &endpoint,
        &base,
        json!({"maxSearchCalls":1}),
        "standard",
    )
    .await;
    submit(
        &origin,
        "Delegate one research query and then respect its shared root charge.",
    )
    .await;
    let parent = next(&mut calls).await;
    mcp::tool_call(&parent, "research-child-workflow", "workflow", json!({
        "script":"return await agent('CHILD_RESEARCH: search once and return the collected evidence.', {label:'research-child'});",
        "meta":{"name":"research-budget-child","description":"Share one research admission budget with a fresh child."}
    })).await;
    let worker = next(&mut calls).await;
    assert!(worker.payload["messages"]
        .to_string()
        .contains("CHILD_RESEARCH"));
    mcp::tool_call(
        &worker,
        "research-child-query",
        "web_search",
        json!({"queries":["child-shared"]}),
    )
    .await;
    next_http(&mut http).await.search();
    let worker = next(&mut calls).await;
    assert!(text(&worker, "research-child-query").contains("Collected local search evidence."));
    worker.answer("Child research evidence is ready.").await;
    let parent = next(&mut calls).await;
    let output = text(&parent, "research-child-workflow");
    assert!(
        output.contains("Child research evidence is ready."),
        "{output}"
    );
    let saved = history(&origin).await;
    let charged = charges(&saved);
    assert_eq!(charged.len(), 1);
    assert_eq!(charged[0]["kind"], "search");
    assert_eq!(charged[0]["queries"], 1);
    let child_id = saved
        .iter()
        .find(|event| event["type"] == "tool-workflow/agent-start")
        .unwrap()["data"]["childId"]
        .clone();
    assert_eq!(charged[0]["owner"], child_id);
    assert_ne!(charged[0]["owner"], SESSION);
    mcp::tool_call(
        &parent,
        "research-parent-denied",
        "web_search",
        json!({"queries":["parent-after-child"]}),
    )
    .await;
    let parent = next(&mut calls).await;
    assert!(text(&parent, "research-parent-denied").starts_with(DENIED));
    assert!(http.try_recv().is_err());
    assert_eq!(charges(&finish(&origin, parent, 1).await), charged);
    stop(child).await;
}

#[tokio::test]
async fn research_without_configured_caps_keeps_failed_and_successful_attempts() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut http) = http_server().await;
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(
        profile.path(),
        web.path(),
        &endpoint,
        &base,
        json!({}),
        "standard",
    )
    .await;
    submit(
        &origin,
        "Research has no implicit call cap and failed admissions remain charged.",
    )
    .await;
    let mut parent = next(&mut calls).await;
    mcp::tool_call(
        &parent,
        "research-failed-attempt",
        "web_fetch",
        json!({"url":"file:///research-denied"}),
    )
    .await;
    parent = next(&mut calls).await;
    assert!(!text(&parent, "research-failed-attempt").contains("RESEARCH_BUDGET_EXHAUSTED"));
    let saved = history(&origin).await;
    let failed = saved
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == "research-failed-attempt"
        })
        .unwrap();
    assert_eq!(failed["data"]["message"]["content"][0]["isError"], true);
    assert_eq!(charges(&saved).len(), 1);
    assert!(http.try_recv().is_err());
    for index in 0..2 {
        let id = format!("research-unbounded-{index}");
        mcp::tool_call(
            &parent,
            &id,
            "web_fetch",
            json!({"url":format!("{base}/unbounded-{index}")}),
        )
        .await;
        let request = next_http(&mut http).await;
        assert_eq!(charges(&history(&origin).await).len(), index + 2);
        request.answer(
            200,
            "text/plain",
            "Local response including an admitted failed fetch.",
        );
        parent = next(&mut calls).await;
        assert!(!text(&parent, &id).contains("RESEARCH_BUDGET_EXHAUSTED"));
    }
    let charged = charges(&finish(&origin, parent, 1).await);
    assert_eq!(
        charged,
        vec![json!({"owner":SESSION,"kind":"fetch","queries":0}); 3]
    );
    assert!(http.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn research_duration_caps_a_running_fetch_and_keeps_its_charge() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut http) = http_server().await;
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(
        profile.path(),
        web.path(),
        &endpoint,
        &base,
        json!({"maxDurationMs":500}),
        "standard",
    )
    .await;
    submit(
        &origin,
        "Bound research time even when the local fetch is stalled.",
    )
    .await;
    let parent = next(&mut calls).await;
    mcp::tool_call(
        &parent,
        "research-slow-fetch",
        "web_fetch",
        json!({"url":format!("{base}/slow")}),
    )
    .await;
    let held = next_http(&mut http).await;
    assert_eq!(held.path, "/slow");
    let parent = next(&mut calls).await;
    assert!(text(&parent, "research-slow-fetch").contains("RESEARCH_BUDGET_EXHAUSTED"));
    held.answer(200, "text/plain", "Late reply after the research deadline.");
    mcp::tool_call(
        &parent,
        "research-expired-fetch",
        "web_fetch",
        json!({"url":format!("{base}/expired")}),
    )
    .await;
    let parent = next(&mut calls).await;
    assert!(text(&parent, "research-expired-fetch").starts_with(DENIED));
    assert!(http.try_recv().is_err());
    assert_eq!(
        charges(&finish(&origin, parent, 1).await),
        vec![json!({"owner":SESSION,"kind":"fetch","queries":0})]
    );
    stop(child).await;
}
