//! Real native media tools against an account-owned, loopback Gemini Web HTTP fixture.

use super::*;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

struct HttpCall {
    method: String,
    uri: String,
    headers: hyper::HeaderMap,
    body: Vec<u8>,
    reply: oneshot::Sender<(u16, Vec<(String, String)>, Vec<u8>)>,
    stalled: Option<oneshot::Sender<(Vec<u8>, oneshot::Sender<()>, oneshot::Sender<()>)>>,
}

struct StalledBody {
    first: Option<Bytes>,
    started: Option<oneshot::Sender<()>>,
    closed: Option<oneshot::Sender<()>>,
}
impl hyper::body::Body for StalledBody {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = self.get_mut();
        match this.first.take() {
            Some(bytes) => {
                if let Some(started) = this.started.take() {
                    let _ = started.send(());
                }
                std::task::Poll::Ready(Some(Ok(Frame::data(bytes))))
            }
            None => std::task::Poll::Pending,
        }
    }
}
impl Drop for StalledBody {
    fn drop(&mut self) {
        if let Some(closed) = self.closed.take() {
            let _ = closed.send(());
        }
    }
}

impl HttpCall {
    fn respond(self, mime: &str, body: Vec<u8>) {
        let _ = self
            .reply
            .send((200, vec![("content-type".into(), mime.into())], body));
    }
    fn frames(self, body: Value) {
        let text = body.to_string();
        let wire = format!(")]}}'\n{}\n{text}\n", text.encode_utf16().count() + 1);
        self.respond("application/json", wire.into_bytes());
    }
    fn form(&self) -> Vec<(String, String)> {
        let url = reqwest::Url::parse(&format!(
            "https://form.invalid/?{}",
            String::from_utf8_lossy(&self.body)
        ))
        .unwrap();
        url.query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }
    fn payload(&self) -> Value {
        serde_json::from_str(
            &self
                .form()
                .into_iter()
                .find(|(key, _)| key == "f.req")
                .unwrap()
                .1,
        )
        .unwrap()
    }
}

struct Server {
    base: String,
    calls: mpsc::Receiver<HttpCall>,
    worker: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.worker.abort();
    }
}
impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let (send, calls) = mpsc::channel(16);
        let worker = tokio::spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                let send = send.clone();
                tasks.spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let send = send.clone();
                        async move {
                            let method = request.method().to_string();
                            let uri = request.uri().to_string();
                            let headers = request.headers().clone();
                            let body = request
                                .into_body()
                                .collect()
                                .await
                                .unwrap()
                                .to_bytes()
                                .to_vec();
                            let (reply, mut response) = oneshot::channel();
                            let (stall,mut stalled) = oneshot::channel();
                            send.send(HttpCall {
                                method,
                                uri,
                                headers,
                                body,
                                reply,
                                    stalled:Some(stall),
                            })
                            .await
                            .unwrap();
                            let (status,headers,body)=tokio::select!{biased;
                                response=&mut response=>{let(status,headers,body)=response.unwrap_or((500,vec![],b"fixture response dropped".to_vec()));(status,headers,http_body_util::Full::new(Bytes::from(body)).boxed_unsync())},
                                stalled=&mut stalled=>match stalled{
                                    Ok((first,started,closed))=>(200,vec![("content-type".into(),"image/png".into())],StalledBody{first:Some(Bytes::from(first)),started:Some(started),closed:Some(closed)}.boxed_unsync()),
                                    Err(_)=>{let(status,headers,body)=response.await.unwrap_or((500,vec![],b"fixture response dropped".to_vec()));(status,headers,http_body_util::Full::new(Bytes::from(body)).boxed_unsync())}
                                }
                            };
                            let mut response = Response::builder().status(status);
                            for (key, value) in headers {
                                response = response.header(key, value);
                            }
                            Ok::<_, Infallible>(
                                response
                                    .body(body)
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self {
            base,
            calls,
            worker,
        }
    }
    async fn next(&mut self) -> HttpCall {
        timeout(WAIT, self.calls.recv()).await.unwrap().unwrap()
    }
}

const EMAIL: &str = "fixture@example.test";
const COOKIE: &str = "GEMINI_PRIVATE_COOKIE_NOT_FOR_MODEL";
const CSRF: &str = "GEMINI_PRIVATE_CSRF_NOT_FOR_MODEL";

fn grant() -> Value {
    let account = Sha256::digest(EMAIL.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    json!({"kind":"grant","payload":{"version":1,"revision":"00000000-0000-4000-8000-000000000001",
        "accountId":account,"label":EMAIL,"jar":{"version":"tough-cookie@6.0.0","cookies":[
            {"key":"SID","value":COOKIE,"domain":"127.0.0.1","path":"/","secure":false,"hostOnly":true},
            {"key":"off-origin","value":"DO_NOT_FORWARD","domain":"google.com","path":"/","secure":true,"hostOnly":false}]}}})
}

fn normalize(value: &mut Value, identities: &mut Vec<(String, String)>) {
    if let Value::Object(fields) = value {
        for field in ["id", "attachmentId"] {
            if let Some(id) = fields
                .get(field)
                .and_then(Value::as_str)
                .filter(|id| uuid::Uuid::parse_str(id).is_ok())
            {
                if !identities.iter().any(|(known, _)| known == id) {
                    identities.push((id.into(), format!("<allocated-{}>", identities.len() + 1)));
                }
            }
        }
    }
    match value {
        Value::String(text) => {
            for (from, to) in identities.iter() {
                *text = text.replace(from, to);
            }
        }
        Value::Array(values) => {
            for value in values {
                normalize(value, identities);
            }
        }
        Value::Object(values) => {
            for value in values.values_mut() {
                normalize(value, identities);
            }
        }
        _ => {}
    }
}

fn configure(profile: &Path, base: &str) {
    private_document(
        &profile.join(".credentials.yaml"),
        &json!({"version":1,"refs":{},"records":{"llm-account-auth/gemini-web":grant()}})
            .to_string(),
    );
    private_document(&profile.join("settings.yaml"),&json!({"permission":{"defaultPreset":"danger-full-access"},
        "llm-account-auth":{"providers":{"gemini-web":{}},"geminiWeb":{"endpoint":base,"uploadEndpoint":base,"requestTimeoutMs":5000,"pollIntervalMs":1}},
        "tool-media":{"google":{"provider":"gemini-web","model":"gemini-web-image"},"video":{"provider":"gemini-web","model":"gemini-web-video","pollIntervalMs":1}}}).to_string());
}

async fn start(profile: &Path, work: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        work.join("index.html"),
        "<title>Gemini Web native media</title>",
    )
    .unwrap();
    let (child, origin) = start_host(profile, work, endpoint).await;
    let registration = rpc(
        &origin,
        "workspace.create",
        "gemini-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(registration["ok"], true, "{registration}");
    let created=rpc(&origin,"session.create","gemini-session",json!({"sessionId":"gemini-media","workspaceId":registration["value"]["workspace"]["workspaceId"]})).await;
    assert_eq!(created["ok"], true, "{created}");
    (child, origin)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn image_candidate(url: &str) -> Value {
    let mut row = vec![Value::Null; 13];
    row[0] = json!("rc_fixture");
    row[12] = json!([{"8":[[[[null,null,null,[null,null,null,url]],["image-fixture"]]]]}]);
    json!(row)
}

fn poll(candidate: Value) -> Value {
    json!([[[[null, "r_fixture"], null, null, [[candidate]]]]])
}

fn check_rpc(call: &HttpCall, base: &str, rpc: Option<&str>) {
    assert_eq!(call.method, "POST");
    assert_eq!(
        call.headers["cookie"],
        format!("SID={COOKIE}; rotated=ROTATED_PRIVATE_COOKIE")
    );
    assert_eq!(call.headers["origin"], base.trim_end_matches('/'));
    assert_eq!(call.headers["referer"], base);
    assert_eq!(call.headers["x-same-domain"], "1");
    assert_eq!(
        call.form().iter().find(|(key, _)| key == "at").unwrap().1,
        CSRF
    );
    let uri = reqwest::Url::parse(&format!("{}{}", base.trim_end_matches('/'), call.uri)).unwrap();
    let query = uri
        .query_pairs()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(query.get("bl").unwrap(), "fixture-build");
    assert_eq!(query.get("f.sid").unwrap(), "fixture-session");
    if let Some(rpc) = rpc {
        assert_eq!(query.get("rpcids").unwrap(), rpc);
    }
}

async fn bootstrap(server: &mut Server) {
    let call = server.next().await;
    assert_eq!(call.method, "GET");
    assert_eq!(call.uri, "/app");
    assert_eq!(call.headers["cookie"], format!("SID={COOKIE}"));
    let html =
        json!({"SNlM0e":CSRF,"cfb2h":"fixture-build","FdrFJe":"fixture-session","oPEP7c":EMAIL})
            .to_string();
    call.reply
        .send((
            200,
            vec![
                ("content-type".into(), "text/html".into()),
                (
                    "set-cookie".into(),
                    "rotated=ROTATED_PRIVATE_COOKIE; Path=/; HttpOnly".into(),
                ),
            ],
            html.into_bytes(),
        ))
        .unwrap();
}

async fn import_answer(origin: &str, input: &str) -> Value {
    let begun = rpc(
        origin,
        "authorization.begin",
        "gemini-import-begin",
        json!({"key":"llm-account-auth/gemini-web","method":"cookies"}),
    )
    .await;
    assert_eq!(begun["ok"], true, "{begun}");
    let id = begun["value"]["attemptId"].clone();
    let state = rpc(
        origin,
        "authorization.state",
        "gemini-import-state",
        json!({"attemptId":id}),
    )
    .await;
    let answered = rpc(
        origin,
        "authorization.answer",
        "gemini-import-answer",
        json!({"attemptId":id,"promptId":state["value"]["attempt"]["prompt"]["id"],"value":input}),
    )
    .await;
    assert_eq!(answered["ok"], true, "{answered}");
    id
}

async fn settled(origin: &str, id: &Value) -> Value {
    timeout(WAIT, async {
        loop {
            let result = rpc(
                origin,
                "authorization.state",
                "gemini-import-settled",
                json!({"attemptId":id}),
            )
            .await;
            if result["value"]["attempt"]["status"] != "running" {
                break result;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn gemini_web_generation_and_restart_retrieval_preserve_tasks_credentials_and_media() {
    use base64::Engine;
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = Server::start().await;
    configure(profile.path(), &server.base);
    let (model, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &model).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "gemini-human",
            prompt("gemini-media", "Generate one local fixture image")
        )
        .await["ok"],
        true
    );
    let main = next(&mut calls).await;
    assert!(main.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "gemini_web_retrieve"));
    mcp::tool_call(
        &main,
        "gemini-image",
        "image_generate_google",
        json!({"prompt":"Draw exact text: Tiếng Việt 😀"}),
    )
    .await;
    bootstrap(&mut server).await;
    let submit = server.next().await;
    check_rpc(&submit, &server.base, None);
    assert!(submit
        .uri
        .starts_with("/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate?"));
    let payload: Value = serde_json::from_str(submit.payload()[1].as_str().unwrap()).unwrap();
    assert_eq!(payload[0][0], "Draw exact text: Tiếng Việt 😀");
    assert_eq!(payload[49], 14);
    let asset = format!("{}asset.png", server.base);
    let candidate = image_candidate(&asset);
    submit.frames(json!([[
        "wrb.fr",
        null,
        json!([null, ["c_fixture", "r_fixture"], null, null, [candidate]]).to_string()
    ]]));
    let status = server.next().await;
    check_rpc(&status, &server.base, Some("hNvQHb"));
    assert_eq!(
        status.payload()[0][0][1],
        json!(["c_fixture", 5, null, 1, [1], [4], null, 1]).to_string()
    );
    status.frames(json!([["wrb.fr", "hNvQHb", poll(candidate).to_string()]]));
    let original = server.next().await;
    check_rpc(&original, &server.base, Some("c8o8Fe"));
    original.frames(json!([["wrb.fr", "c8o8Fe", json!([asset]).to_string()]]));
    let download = server.next().await;
    assert_eq!(download.uri, "/asset.png");
    assert_eq!(
        download.headers["cookie"],
        format!("SID={COOKIE}; rotated=ROTATED_PRIVATE_COOKIE")
    );
    download.respond(
        "image/png",
        base64::engine::general_purpose::STANDARD
            .decode(PNG)
            .unwrap(),
    );
    let after = next(&mut calls).await;
    let content = after.payload.to_string();
    assert!(
        !content.contains(COOKIE)
            && !content.contains(CSRF)
            && !content.contains("ROTATED_PRIVATE_COOKIE")
    );
    after.answer("Saved the local fixture image.").await;
    title_llm::ended(&mut mux).await;
    let history = title_llm::read(&origin, "gemini-media").await;
    let events = history_events(&history);
    let result = events
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event.pointer("/data/message/content/0/toolCallId")
                    == Some(&json!("gemini-image"))
        })
        .expect("real durable image result");
    let raw = result.to_string();
    assert!(!raw.contains(COOKIE) && !raw.contains(CSRF));
    let attachment = result["data"]["meta"]["images"][0].clone();
    let read = rpc(
        &origin,
        "session.attachment",
        "gemini-media-stored-image",
        json!({"sessionId":"gemini-media","attachmentId":attachment["attachmentId"]}),
    )
    .await;
    super::media::assert_normalized_fixture_image(&read["value"]);
    let jobs = fs::read_dir(profile.path().join("gemini-web/jobs"))
        .unwrap()
        .map(|row| row.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(jobs.len(), 1);
    let job: Value = serde_json::from_slice(&fs::read(&jobs[0]).unwrap()).unwrap();
    assert_eq!(job["status"], "downloaded");
    assert_eq!(job["cid"], "c_fixture");
    assert!(!job.to_string().contains("asset.png"));
    stop(child).await;
    let (child, origin) = start_host(profile.path(), work.path(), &model).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "gemini-retrieve-human",
            prompt("gemini-media", "Retrieve the stored local image again")
        )
        .await["ok"],
        true
    );
    let main = next(&mut calls).await;
    mcp::tool_call(
        &main,
        "gemini-retrieve",
        "gemini_web_retrieve",
        json!({"jobId":job["id"],"kind":"image"}),
    )
    .await;
    let boot = server.next().await;
    assert_eq!(boot.uri, "/app");
    assert!(boot.headers["cookie"]
        .to_str()
        .unwrap()
        .contains("rotated=ROTATED_PRIVATE_COOKIE"));
    boot.respond(
        "text/html",
        json!({"SNlM0e":CSRF,"cfb2h":"fixture-build","FdrFJe":"fixture-session","oPEP7c":EMAIL})
            .to_string()
            .into_bytes(),
    );
    let status = server.next().await;
    check_rpc(&status, &server.base, Some("hNvQHb"));
    status.frames(json!([[
        "wrb.fr",
        "hNvQHb",
        poll(image_candidate(&asset)).to_string()
    ]]));
    let original = server.next().await;
    check_rpc(&original, &server.base, Some("c8o8Fe"));
    original.frames(json!([["wrb.fr", "c8o8Fe", json!([asset]).to_string()]]));
    server.next().await.respond(
        "image/png",
        base64::engine::general_purpose::STANDARD
            .decode(PNG)
            .unwrap(),
    );
    next(&mut calls)
        .await
        .answer("Retrieved the saved image without a new generation prompt.")
        .await;
    title_llm::ended(&mut mux).await;
    let restored = title_llm::read(&origin, "gemini-media").await;
    let rows = history_events(&restored);
    let retrieval = rows
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event.pointer("/data/message/content/0/toolCallId")
                    == Some(&json!("gemini-retrieve"))
        })
        .expect("real durable retrieval result");
    assert_eq!(retrieval["data"]["meta"]["images"][0], attachment);
    let read = rpc(
        &origin,
        "session.attachment",
        "gemini-media-restored-image",
        json!({"sessionId":"gemini-media","attachmentId":attachment["attachmentId"]}),
    )
    .await;
    super::media::assert_normalized_fixture_image(&read["value"]);
    let mut actual =
        json!({"generation":result["data"],"retrieval":retrieval["data"],"savedJob":job});
    let mut identities = vec![(job["id"].as_str().unwrap().into(), "<job-id>".into())];
    normalize(&mut actual, &mut identities);
    normalize(&mut actual, &mut identities);
    assert!(server.calls.try_recv().is_err());
    stop(child).await;
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-gemini-web-media.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual native Gemini Web media transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn gemini_web_cookie_import_is_reachable_cancelled_and_redacted() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = Server::start().await;
    configure(profile.path(), &server.base);
    fs::remove_file(profile.path().join(".credentials.yaml")).unwrap();
    let (model, _calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &model).await;
    let listed = rpc(&origin, "authorization.list", "gemini-auth-list", json!({})).await;
    assert!(listed["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["key"] == "llm-account-auth/gemini-web"
            && row["methods"][0]["id"] == "cookies"));
    let begun = rpc(
        &origin,
        "authorization.begin",
        "gemini-auth-begin",
        json!({"key":"llm-account-auth/gemini-web","method":"cookies"}),
    )
    .await;
    assert_eq!(begun["ok"], true, "{begun}");
    let id = &begun["value"]["attemptId"];
    let state = rpc(
        &origin,
        "authorization.state",
        "gemini-auth-state",
        json!({"attemptId":id}),
    )
    .await;
    let input=json!([{"name":"__Secure-1PSID","value":COOKIE,"domain":".google.com","path":"/","secure":true,"httpOnly":true}]).to_string();
    let answer = rpc(
        &origin,
        "authorization.answer",
        "gemini-auth-answer",
        json!({"attemptId":id,"promptId":state["value"]["attempt"]["prompt"]["id"],"value":input}),
    )
    .await;
    assert_eq!(answer["ok"], true, "{answer}");
    let held = server.next().await;
    assert_eq!(held.uri, "/app");
    assert!(
        held.headers.get("cookie").is_none(),
        "Google cookies must not be sent to a loopback origin"
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.cancel",
            "gemini-auth-cancel",
            json!({"attemptId":id})
        )
        .await["ok"],
        true
    );
    drop(held);
    let state = rpc(
        &origin,
        "authorization.state",
        "gemini-auth-state-after",
        json!({"attemptId":id}),
    )
    .await;
    assert_eq!(state["value"]["attempt"]["status"], "cancelled");
    assert!(!state.to_string().contains(COOKIE));
    let listed = rpc(
        &origin,
        "authorization.list",
        "gemini-auth-list-after",
        json!({}),
    )
    .await;
    assert!(listed["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "llm-account-auth/gemini-web")
        .unwrap()["accounts"]
        .as_array()
        .unwrap()
        .is_empty());
    let id = import_answer(&origin, &input).await;
    let verify = server.next().await;
    assert_eq!(verify.uri, "/app");
    assert!(verify.headers.get("cookie").is_none());
    verify.respond(
        "text/html",
        json!({"SNlM0e":CSRF,"cfb2h":"fixture-build","FdrFJe":"fixture-session","oPEP7c":EMAIL})
            .to_string()
            .into_bytes(),
    );
    let state = settled(&origin, &id).await;
    assert_eq!(state["value"]["attempt"]["status"], "authorized", "{state}");
    assert!(!state.to_string().contains(COOKIE));
    let saved = fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap();
    assert!(saved.contains("__Secure-1PSID") && saved.contains(COOKIE));
    assert!(!saved.contains(CSRF));
    let id = import_answer(&origin, &input).await;
    let verify = server.next().await;
    let mut external = grant();
    external["payload"]["revision"] = json!("00000000-0000-4000-8000-000000000002");
    external["payload"]["jar"]["cookies"][0]["value"] = json!("EXTERNAL_COOKIE_WRITE_MUST_SURVIVE");
    let bytes = json!({"version":1,"refs":{},"records":{"llm-account-auth/gemini-web":external}})
        .to_string();
    private_document(&profile.path().join(".credentials.yaml"), &bytes);
    verify.respond(
        "text/html",
        json!({"SNlM0e":CSRF,"cfb2h":"fixture-build","FdrFJe":"fixture-session","oPEP7c":EMAIL})
            .to_string()
            .into_bytes(),
    );
    let state = settled(&origin, &id).await;
    assert_eq!(state["value"]["attempt"]["status"], "failed");
    assert_eq!(
        fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap(),
        bytes,
        "sign-in must preserve concurrent credential edits exactly"
    );
    assert_eq!(rpc(&origin,"authorization.logout","gemini-import-logout",json!({"key":"llm-account-auth/gemini-web","accountId":external["payload"]["accountId"]})).await["ok"],true);
    assert!(
        !fs::read_to_string(profile.path().join(".credentials.yaml"))
            .unwrap()
            .contains("EXTERNAL_COOKIE_WRITE_MUST_SURVIVE")
    );
    stop(child).await;
}

#[tokio::test]
async fn gemini_web_timeout_saves_uncertain_task_without_resubmission_or_secret_leakage() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = Server::start().await;
    configure(profile.path(), &server.base);
    let mut settings: Value =
        serde_json::from_str(&fs::read_to_string(profile.path().join("settings.yaml")).unwrap())
            .unwrap();
    settings["llm-account-auth"]["geminiWeb"]["requestTimeoutMs"] = json!(1000);
    private_document(&profile.path().join("settings.yaml"), &settings.to_string());
    let (model, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &model).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "gemini-timeout-human",
            prompt(
                "gemini-media",
                "Generate a fixture image, preserve its recovery identifier if interrupted"
            )
        )
        .await["ok"],
        true
    );
    let main = next(&mut calls).await;
    mcp::tool_call(
        &main,
        "timed-out-image",
        "image_generate_google",
        json!({"prompt":"local fixture image"}),
    )
    .await;
    bootstrap(&mut server).await;
    let held = server.next().await;
    assert!(held.uri.contains("StreamGenerate"));
    check_rpc(&held, &server.base, None);
    let after = next(&mut calls).await;
    drop(held);
    let result = after.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["role"] == "tool" && row["tool_call_id"] == "timed-out-image")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        result.contains("TIMEOUT")
            && result.contains("jobId=")
            && result.contains("gemini_web_retrieve"),
        "{result}"
    );
    assert!(!result.contains(COOKIE) && !result.contains(CSRF));
    let jobs = fs::read_dir(profile.path().join("gemini-web/jobs"))
        .unwrap()
        .map(|row| row.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(jobs.len(), 1);
    let job: Value = serde_json::from_slice(&fs::read(&jobs[0]).unwrap()).unwrap();
    assert_eq!(job["status"], "uncertain");
    assert_eq!(job["cid"], "");
    mcp::tool_call(
        &after,
        "recover-uncertain",
        "gemini_web_retrieve",
        json!({"jobId":job["id"],"kind":"image"}),
    )
    .await;
    let boot = server.next().await;
    assert_eq!(boot.uri, "/app");
    boot.respond(
        "text/html",
        json!({"SNlM0e":CSRF,"cfb2h":"fixture-build","FdrFJe":"fixture-session","oPEP7c":EMAIL})
            .to_string()
            .into_bytes(),
    );
    let after = next(&mut calls).await;
    assert!(after.payload.to_string().contains("NO_RECOVERABLE_JOB"));
    assert!(
        server.calls.try_recv().is_err(),
        "recovery must never send a generation prompt"
    );
    after
        .answer("The interrupted local task has no provider reply identifiers to retrieve.")
        .await;
    title_llm::ended(&mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn gemini_web_logout_cancels_and_joins_a_rotated_account_download_before_acknowledgement() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = Server::start().await;
    configure(profile.path(), &server.base);
    let (model, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &model).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "gemini-logout-human",
            prompt("gemini-media", "Generate a local fixture image")
        )
        .await["ok"],
        true
    );
    let main = next(&mut calls).await;
    mcp::tool_call(
        &main,
        "logout-image",
        "image_generate_google",
        json!({"prompt":"local fixture image"}),
    )
    .await;
    bootstrap(&mut server).await;
    let submit = server.next().await;
    check_rpc(&submit, &server.base, None);
    let asset = format!("{}held.png", server.base);
    let candidate = image_candidate(&asset);
    submit.frames(json!([[
        "wrb.fr",
        null,
        json!([null, ["c_fixture", "r_fixture"], null, null, [candidate]]).to_string()
    ]]));
    let status = server.next().await;
    status.frames(json!([["wrb.fr", "hNvQHb", poll(candidate).to_string()]]));
    let original = server.next().await;
    original.frames(json!([["wrb.fr", "c8o8Fe", json!([asset]).to_string()]]));
    let mut download = server.next().await;
    assert_eq!(download.uri, "/held.png");
    assert!(download.headers["cookie"]
        .to_str()
        .unwrap()
        .contains("rotated=ROTATED_PRIVATE_COOKIE"));
    let (started, ready) = oneshot::channel();
    let (closed, mut ended) = oneshot::channel();
    download
        .stalled
        .take()
        .unwrap()
        .send((b"\x89PNG\r\n\x1a\npartial".to_vec(), started, closed))
        .unwrap();
    timeout(WAIT, ready).await.unwrap().unwrap();
    let owned_origin = origin.clone();
    let account = grant()["payload"]["accountId"].clone();
    let mut logout = tokio::spawn(async move {
        rpc(
            &owned_origin,
            "authorization.logout",
            "gemini-download-logout",
            json!({"key":"llm-account-auth/gemini-web","accountId":account}),
        )
        .await
    });
    timeout(WAIT,async {tokio::select!{biased;
        closed=&mut ended=>closed.expect("the actual stalled HTTP response body must be disposed"),
        result=&mut logout=>panic!("logout acknowledged before the held download connection settled: {result:?}"),
    }}).await.unwrap();
    let result = timeout(WAIT, logout).await.unwrap().unwrap();
    assert_eq!(result["ok"], true, "{result}");
    drop(download);
    let jobs = fs::read_dir(profile.path().join("gemini-web/jobs"))
        .unwrap()
        .map(|row| row.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(jobs.len(), 1);
    let job: Value = serde_json::from_slice(&fs::read(&jobs[0]).unwrap()).unwrap();
    assert_eq!(
        job["status"], "uncertain",
        "logout must join the actual operation before acknowledging"
    );
    assert_eq!(job["cid"], "c_fixture");
    let after = next(&mut calls).await;
    assert!(after.payload.to_string().contains("ABORTED"));
    assert!(!after.payload.to_string().contains(COOKIE));
    assert!(server.calls.try_recv().is_err());
    after
        .answer(
            "The account was disconnected and the accepted task was preserved for later retrieval.",
        )
        .await;
    title_llm::ended(&mut mux).await;
    stop(child).await;
}
