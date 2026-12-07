//! Run the native chat RPCs, WebSockets, and persisted restart against a local model.

use futures_util::StreamExt;
use http_body_util::{BodyExt, StreamBody};
use hyper::{
    body::{Bytes, Frame, Incoming},
    server::conn::http1,
    service::service_fn,
    Request, Response,
};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{convert::Infallible, fs, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{client_async, tungstenite::client::IntoClientRequest, WebSocketStream};

const WAIT: Duration = Duration::from_secs(10);
const MODEL_ID: &str = "fixture-text";

struct ModelCall {
    payload: Value,
    response: mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
}

impl ModelCall {
    async fn send(&self, sse: &'static str) {
        self.response
            .send(Ok(Frame::data(Bytes::from_static(sse.as_bytes()))))
            .await
            .unwrap();
    }

    async fn finish(self) {
        self.send("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n").await;
    }

    async fn event(&self, value: Value) {
        self.response
            .send(Ok(Frame::data(Bytes::from(format!("data: {value}\n\n")))))
            .await
            .unwrap();
    }
}

async fn start_model() -> (String, mpsc::Receiver<ModelCall>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let (calls, receive) = mpsc::channel(4);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let calls = calls.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let calls = calls.clone();
                    async move {
                        assert_eq!(request.uri().path(), "/v1/chat/completions");
                        let incoming = request.into_body().collect().await.unwrap().to_bytes();
                        let payload: Value = serde_json::from_slice(&incoming).unwrap();
                        assert_eq!(payload["model"], MODEL_ID);
                        assert_eq!(payload["stream"], true);
                        let (response, fragments) = mpsc::channel(16);
                        calls.send(ModelCall { payload, response }).await.ok();
                        let body = StreamBody::new(futures_util::stream::unfold(
                            fragments,
                            |mut fragments| async {
                                fragments.recv().await.map(|frame| (frame, fragments))
                            },
                        ));
                        Ok::<_, Infallible>(
                            Response::builder()
                                .header("content-type", "text/event-stream")
                                .body(body)
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    (endpoint, receive)
}

fn host_command(profile: &Path, web: &Path, endpoint: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .arg(web)
        .env("HYDRA_HOME", profile)
        .env("HYDRA_RUST_CHAT_ENDPOINT", endpoint)
        .env("HYDRA_RUST_CHAT_MODEL", MODEL_ID)
        .env("HYDRA_RUST_DESKTOP_INSTANCE", super::INSTANCE)
        .env_remove("HYDRA_RUST_CHAT_API_KEY")
        .env("PATH", profile.join("empty-path"))
        .env("HYDRA_DESKTOP_NODE", profile.join("unavailable-node"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn start_host(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    let mut child = host_command(profile, web, endpoint).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let line = timeout(WAIT, lines.next_line()).await.unwrap().unwrap();
    let Some(line) = line else {
        let output = child.wait_with_output().await.unwrap();
        panic!(
            "Host failed to open: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    (child, line.strip_prefix("hydra web: ").unwrap().to_owned())
}

async fn stop(mut child: Child) {
    drop(child.stdin.take().unwrap());
    let output = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn rpc(origin: &str, method: &str, id: &str, payload: Value) -> Value {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .post(format!("{origin}/api/{method}"))
        .header("origin", origin)
        .json(&json!({"type":"client-request","method":method,"rpcId":id,"payload":payload}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["rpcId"], id);
    response["result"].clone()
}

async fn socket(origin: &str, path: &str) -> WebSocketStream<TcpStream> {
    let authority = origin.strip_prefix("http://").unwrap();
    let mut request = format!("ws://{authority}/api/{path}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", origin.parse().unwrap());
    let stream = TcpStream::connect(authority).await.unwrap();
    let (stream, _) = timeout(WAIT, client_async(request, stream))
        .await
        .unwrap()
        .unwrap();
    stream
}

async fn next_frame(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let message = timeout(WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(value["type"], "server-request");
    assert_eq!(value["method"], value["payload"]["type"]);
    value["payload"].clone()
}

async fn next_event(socket: &mut WebSocketStream<TcpStream>) -> Value {
    loop {
        let frame = next_frame(socket).await;
        if frame["type"] == "session/event" {
            return frame["event"].clone();
        }
    }
}

fn prompt(session: &str, text: &str) -> Value {
    json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":text}],"clientTimeZone":"Asia/Saigon"})
}

fn history_events(response: &Value) -> Vec<Value> {
    response["value"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["event"].clone())
        .collect()
}

#[tokio::test]
async fn native_model_streams_durable_turns_and_replays_after_restart() {
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Native chat</title>").unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let mut host = socket(&origin, "events.host").await;
    let result = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    let session = result["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        next_frame(&mut mux).await,
        json!({"type":"session/subscribed","sessionId":session,"lastSeq":-1})
    );
    assert_eq!(next_frame(&mut host).await["type"], "host/session-added");
    assert_eq!(
        rpc(
            &origin,
            "session.models",
            "model",
            json!({"sessionId":session})
        )
        .await["value"]["current"]["model"],
        MODEL_ID
    );
    let first = prompt(session, "Xin chào");
    assert_eq!(
        rpc(&origin, "session.prompt", "first", first.clone()).await["value"]["accepted"],
        true
    );
    assert_eq!(next_frame(&mut host).await["running"], true);
    assert_eq!(
        rpc(&origin, "session.prompt", "first", first.clone()).await["value"]["accepted"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "racing",
            prompt(session, "extra input")
        )
        .await["error"]["code"],
        "agent-busy"
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        call.payload["messages"],
        json!([{"role":"user","content":"Xin chào"}])
    );
    call.send("data: {\"choices\":[{\"delta\":{\"content\":\"Chào")
        .await;
    call.send(" bạn\"}}]}\n\n").await;
    let mut streamed = Vec::new();
    loop {
        let event = next_event(&mut mux).await;
        let delta = event["data"]["chunk"]["type"] == "text-delta";
        streamed.push(event);
        if delta {
            break;
        }
    }
    let during = rpc(
        &origin,
        "session.history",
        "during",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(history_events(&during), streamed);
    call.finish().await;
    loop {
        let event = next_event(&mut mux).await;
        let done = event["type"] == "turn/end";
        streamed.push(event);
        if done {
            break;
        }
    }
    assert_eq!(next_frame(&mut host).await["running"], false);
    assert_eq!(
        streamed.last().unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let history = rpc(
        &origin,
        "session.history",
        "reopen",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(history_events(&history), streamed);
    assert_eq!(
        rpc(&origin, "session.prompt", "first", first).await["value"]["accepted"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "first",
            prompt(session, "changed")
        )
        .await["error"]["code"],
        "bad-request"
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "second",
            prompt(session, "Tiếp tục")
        )
        .await["value"]["accepted"],
        true
    );
    let interrupted = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        interrupted.payload["messages"],
        json!([
            {"role":"user","content":"Xin chào"},{"role":"assistant","content":"Chào bạn"},{"role":"user","content":"Tiếp tục"}
        ])
    );
    stop(child).await;
    drop(interrupted);

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "third",
            prompt(session, "Gửi tiếp")
        )
        .await["value"]["accepted"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.payload["messages"][3]["content"], "Gửi tiếp");
    let history = rpc(
        &origin,
        "session.history",
        "repair",
        json!({"sessionId":session}),
    )
    .await;
    assert!(history_events(&history)
        .iter()
        .any(|event| event["type"] == "turn/end"
            && event["data"]["turn"] == 2
            && event["data"]["reason"]["kind"] == "interrupted"));
    call.event(json!({"choices":[{"delta":{"content":"Đang trả lời"}}]}))
        .await;
    while next_event(&mut mux).await["data"]["chunk"]["type"] != "text-delta" {}
    assert_eq!(
        rpc(
            &origin,
            "session.cancel",
            "cancel",
            json!({"sessionId":session})
        )
        .await["value"]["accepted"],
        true
    );
    let aborted = timeout(WAIT, async {
        loop {
            let event = next_event(&mut mux).await;
            if event["type"] == "turn/end" {
                return event;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        aborted["data"]["reason"],
        json!({"kind":"aborted","reason":{"kind":"user"}})
    );
    let cancelled = history_events(
        &rpc(
            &origin,
            "session.history",
            "cancelled",
            json!({"sessionId":session}),
        )
        .await,
    );
    assert!(cancelled
        .iter()
        .any(|event| event["type"] == "assistant/message" && event["data"]["interrupted"] == true));
    stop(child).await;
}

#[tokio::test]
async fn native_chat_rejects_an_existing_profile_without_a_writer_marker() {
    let profile = tempfile::tempdir().unwrap();
    fs::write(profile.path().join("index.html"), "existing data").unwrap();
    let result = timeout(
        WAIT,
        host_command(
            profile.path(),
            profile.path(),
            "http://127.0.0.1:9/v1/chat/completions",
        )
        .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("dedicated profile"));
    assert!(!profile.path().join("sessions").exists());
}

#[tokio::test]
async fn native_todo_tool_persists_the_result_and_continues_the_model() {
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Native tools</title>").unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let item = json!({"content":"Verify the migration","status":"in_progress"});
    let result = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = result["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "tool",
            prompt(session, "Track the work")
        )
        .await["value"]["accepted"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.payload["tools"][0]["function"]["name"], "todo_write");
    call.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_fixture","function":{"name":"todo_write","arguments":"{\"todos\":["}}]}}]})).await;
    call.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":format!("{item}]}}")}}]},"finish_reason":"tool_calls"}]})).await;
    call.send("data: [DONE]\n\n").await;

    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        call.payload["messages"][1]["tool_calls"][0]["id"],
        "call_fixture"
    );
    assert_eq!(
        call.payload["messages"][2],
        json!({"role":"tool","tool_call_id":"call_fixture","content":"Updated todo list: 0 pending, 1 in progress, 0 completed."})
    );
    call.event(json!({"choices":[{"delta":{"content":"Đã cập nhật."}}]}))
        .await;
    call.finish().await;
    let projection = timeout(WAIT, async {
        let mut seen = Value::Null;
        loop {
            let frame = next_frame(&mut mux).await;
            if frame["type"] == "session/projection"
                && frame["key"] == "todos"
                && !frame["value"].is_null()
            {
                seen = frame["value"].clone();
            }
            if frame["event"]["type"] == "turn/end" {
                return seen;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(projection, json!([item]));
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let history = rpc(
        &origin,
        "session.history",
        "reopen-tool",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(
        history["value"]["projections"]["values"]["todos"],
        projection
    );
    assert!(history_events(&history)
        .iter()
        .any(|event| event["type"] == "tool/result"
            && event["data"]["message"]["content"][0]["isError"] == false));
    stop(child).await;
}
