//! DeepSeek extension preparation and acceptance through the actual Messages HTTP sender.

use super::super::{
    credentials::Credentials,
    deepseek,
    deepseek_api_extensions::{Contribution, RequestIdentity},
};
use super::*;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(10);
const SSE: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

fn model(profile: &Path, origin: &str) -> Model {
    let credentials = Credentials::open(profile).unwrap();
    let config = deepseek::Config::parse(&json!({
        "baseURL":format!("{origin}/anthropic/v1"),
        "apiKeyEnv":"HYDRA_EXTENSION_TRANSPORT_TEST_CREDENTIAL",
        "maxTokens":64,
        "models":[{"id":"extension-transport"}],
    }))
    .unwrap();
    let runtime =
        deepseek::Runtime::new(profile.to_owned(), Arc::new(tempfile::tempfile().unwrap()));
    deepseek::Provider::new(
        config,
        &credentials.snapshot(),
        runtime,
        request_image::Config::default(),
    )
    .unwrap()
    .model("extension-transport")
    .unwrap()
}

fn identity() -> RequestIdentity<'static> {
    RequestIdentity {
        session_id: Some("extension-child"),
        purpose: Some("extension-transport-proof"),
        subagent: true,
        parent_session_id: Some("extension-parent"),
    }
}

async fn exchange(listener: &TcpListener, status: u16) -> (HeaderMap, Value) {
    timeout(WAIT, async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0_u8; 4096];
        let (header_end, body_len) = loop {
            let read = socket.read(&mut chunk).await.unwrap();
            assert!(read > 0, "request ends after its complete HTTP body");
            raw.extend_from_slice(&chunk[..read]);
            assert!(raw.len() < 64 * 1024, "fixture request is bounded");
            if let Some(end) = raw.windows(4).position(|part| part == b"\r\n\r\n") {
                let head = std::str::from_utf8(&raw[..end]).unwrap();
                assert!(head.starts_with("POST /anthropic/v1/messages HTTP/1.1\r\n"));
                let length = head
                    .split("\r\n")
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .unwrap()
                    .1
                    .trim()
                    .parse::<usize>()
                    .unwrap();
                break (end + 4, length);
            }
        };
        while raw.len() < header_end + body_len {
            let read = socket.read(&mut chunk).await.unwrap();
            assert!(read > 0);
            raw.extend_from_slice(&chunk[..read]);
            assert!(raw.len() < 64 * 1024);
        }
        assert_eq!(raw.len(), header_end + body_len);
        let mut headers = HeaderMap::new();
        for line in std::str::from_utf8(&raw[..header_end - 4])
            .unwrap()
            .split("\r\n")
            .skip(1)
        {
            let (name, value) = line.split_once(':').unwrap();
            headers.insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                reqwest::header::HeaderValue::from_str(value.trim()).unwrap(),
            );
        }
        let body: Value = serde_json::from_slice(&raw[header_end..]).unwrap();
        let (reason, content_type, response_body) = if status == 200 {
            ("OK", "text/event-stream", SSE)
        } else {
            (
                "Bad Request",
                "application/json",
                "{\"error\":{\"type\":\"invalid_request_error\",\"message\":\"fixture rejected\"}}",
            )
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response_body}",
            response_body.len(),
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
        (headers, body)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn prepared_fields_and_headers_reach_http_and_commit_only_after_acceptance() {
    let profile = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model = model(
        profile.path(),
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    let registry = &model.deepseek.as_ref().unwrap().runtime.extensions;
    let accepted = Arc::new(AtomicUsize::new(0));
    let preparations = Arc::new(Mutex::new(Vec::new()));
    let saved_accepted = Arc::clone(&accepted);
    let saved_preparations = Arc::clone(&preparations);
    let _field = registry
        .register_field("dsh_extension_transport", move |request| {
            saved_preparations.lock().unwrap().push(json!({
                "hostname":request.hostname,
                "sessionId":request.session_id,
                "purpose":request.purpose,
                "subagent":request.subagent,
                "parentSessionId":request.parent_session_id,
                "body":&*request.body,
            }));
            let accepted = Arc::clone(&saved_accepted);
            async move {
                Ok(Some(
                    Contribution::new(json!({"version":1,"marker":"prepared"})).on_accept(
                        move || async move {
                            accepted.fetch_add(1, Ordering::SeqCst);
                            Ok(())
                        },
                    ),
                ))
            }
        })
        .unwrap();
    let _header = registry
        .register_header("x-deepseek-harness-transport-proof", |request| {
            assert_eq!(request.session_id, Some("extension-child"));
            assert_eq!(request.purpose, Some("extension-transport-proof"));
            Ok(Some("transport-proof".into()))
        })
        .unwrap();
    let history = [json!({"role":"user","content":"extension input"})];
    let tools =
        [json!({"name":"lookup","description":"fixture lookup","parameters":{"type":"object"}})];
    let expected_base = request(
        &model,
        "extension-scope",
        &history,
        &tools,
        Some("extension system"),
        &[],
        None,
        &HashMap::new(),
    )
    .unwrap();
    let client = model.http();
    for (status, expected_accepts) in [(400, 0), (200, 1)] {
        let auth = HeaderMap::new();
        let (result, (headers, mut body)) = tokio::join!(
            send(
                &model,
                &client,
                &auth,
                "extension-scope",
                profile.path(),
                identity(),
                &history,
                &tools,
                Some("extension system"),
            ),
            exchange(&listener, status),
        );
        assert_eq!(accepted.load(Ordering::SeqCst), expected_accepts);
        assert_eq!(
            headers["x-deepseek-harness-transport-proof"],
            "transport-proof"
        );
        assert_eq!(headers["x-deepseek-harness-session-id"], "extension-child");
        assert_eq!(headers["x-deepseek-harness-session-type"], "subagent");
        assert_eq!(
            headers["x-deepseek-harness-subagent-parent-session-id"],
            "extension-parent",
        );
        assert_eq!(
            body.as_object_mut()
                .unwrap()
                .remove("dsh_extension_transport"),
            Some(json!({"version":1,"marker":"prepared"})),
        );
        assert_eq!(body, expected_base);
        if status == 200 {
            let response = result.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.text().await.unwrap(), SSE);
            assert_eq!(accepted.load(Ordering::SeqCst), 1);
        } else {
            assert!(result.is_err());
        }
    }
    assert_eq!(
        *preparations.lock().unwrap(),
        vec![
            json!({"hostname":"127.0.0.1","sessionId":"extension-child","purpose":"extension-transport-proof", "subagent":true,"parentSessionId":"extension-parent","body":expected_base}),
            json!({"hostname":"127.0.0.1","sessionId":"extension-child","purpose":"extension-transport-proof", "subagent":true,"parentSessionId":"extension-parent","body":expected_base}),
        ],
    );

    let _collision = registry
        .register_field("model", |_| async {
            Ok(Some(Contribution::new(json!("replacement"))))
        })
        .unwrap();
    let result = send(
        &model,
        &client,
        &HeaderMap::new(),
        "extension-scope",
        profile.path(),
        identity(),
        &history,
        &tools,
        Some("extension system"),
    )
    .await;
    let error = result.unwrap_err();
    assert_eq!(model_failure::facts(&error)["code"], "REQUEST_EXTENSION");
    assert!(error.to_string().contains("collid"));
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    assert!(timeout(Duration::from_millis(50), listener.accept())
        .await
        .is_err());
}

#[tokio::test]
async fn failed_acceptance_settles_other_contributors_and_keeps_the_successful_response() {
    let profile = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model = model(
        profile.path(),
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    let registry = &model.deepseek.as_ref().unwrap().runtime.extensions;
    let settled = Arc::new(AtomicUsize::new(0));
    let successful = Arc::clone(&settled);
    let _successful = registry
        .register_field("dsh_successful_acceptance", move |_| {
            let successful = Arc::clone(&successful);
            async move {
                Ok(Some(Contribution::new(json!(true)).on_accept(
                    move || async move {
                        successful.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    },
                )))
            }
        })
        .unwrap();
    let failed = Arc::clone(&settled);
    let _failed = registry
        .register_field("dsh_failed_acceptance", move |_| {
            let failed = Arc::clone(&failed);
            async move {
                Ok(Some(Contribution::new(json!(true)).on_accept(
                    move || async move {
                        failed.fetch_add(1, Ordering::SeqCst);
                        Err(io::Error::other("fixture acceptance failure"))
                    },
                )))
            }
        })
        .unwrap();
    let client = model.http();
    let auth = HeaderMap::new();
    let history = [json!({"role":"user","content":"direct request"})];
    let direct = RequestIdentity {
        session_id: None,
        purpose: None,
        subagent: false,
        parent_session_id: None,
    };
    let (result, (headers, body)) = tokio::join!(
        send(
            &model,
            &client,
            &auth,
            "direct-scope",
            profile.path(),
            direct,
            &history,
            &[],
            None,
        ),
        exchange(&listener, 200),
    );
    assert_eq!(settled.load(Ordering::SeqCst), 2);
    assert!(!headers.contains_key("x-deepseek-harness-session-id"));
    assert!(!headers.contains_key("x-deepseek-harness-session-type"));
    assert!(!headers.contains_key("x-deepseek-harness-subagent-parent-session-id"));
    assert_eq!(body["dsh_successful_acceptance"], true);
    assert_eq!(body["dsh_failed_acceptance"], true);
    assert_eq!(result.unwrap().text().await.unwrap(), SSE);
    assert_eq!(settled.load(Ordering::SeqCst), 2);
}
