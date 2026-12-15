//! Old telemetry settings must leave Desktop usage and feedback on the Host.

use super::*;

fn command(profile: &Path, web: &Path, model: &str, endpoint: &str) -> Command {
    let mut command = host_command(profile, web, model);
    command
        .env("HYDRA_TELEMETRY_MODE", "FEEDBACK_ONLY")
        .env("HYDRA_TELEMETRY_OTLP_URL", endpoint)
        .env("HYDRA_PRODUCT_ANALYTICS_OTLP_URL", endpoint)
        .env("HYDRA_PRODUCT_ANALYTICS_MAX_EXPORT_BATCH_SIZE", "1")
        .env_remove("HYDRA_TELEMETRY_DISABLED");
    command
}

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let reply = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(reply["ok"], true, "{method}: {reply}");
    reply["value"].clone()
}

async fn remote(origin: &str, method: &str, request: Value) -> Value {
    let reply = call(origin, method, json!({"args":{"request":request}})).await;
    assert_eq!(reply["ok"], true, "{method}: {reply}");
    reply["value"].clone()
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    history_events(&json!({"value":call(origin,"session.history",
        json!({"sessionId":session,"maxMessages":1000})).await}))
}

async fn answer(
    origin: &str,
    session: &str,
    calls: &mut mpsc::Receiver<ModelCall>,
    turns: usize,
) -> Vec<Value> {
    call(
        origin,
        "session.prompt",
        prompt(session, "Respond to this synthetic telemetry fixture."),
    )
    .await;
    timeout(WAIT, calls.recv())
        .await
        .unwrap()
        .unwrap()
        .answer("A synthetic answer to rate.")
        .await;
    timeout(WAIT, async {
        loop {
            let events = history(origin, session).await;
            if events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count()
                == turns
            {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn retired_collectors_cannot_export_feedback_or_desktop_usage() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Session telemetry</title>",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let collector = format!("http://{}/v1/logs", listener.local_addr().unwrap());
    private_document(
        &profile.path().join("settings.yaml"),
        r#"plugins:
  enabled:
    'hydra-native:otel': true
    'hydra-native:session-telemetry-otel': true
    'hydra-native:desktop-product-telemetry': true
    'hydra-native:product-analytics': true
"#,
    );
    let (endpoint, mut models) = start_model().await;
    let (host, origin) =
        start_command(command(profile.path(), work.path(), &endpoint, &collector)).await;
    let session = "native-telemetry";
    call(
        &origin,
        "session.create",
        json!({"sessionId":session,"cwd":work.path(),"agentPreset":"standard"}),
    )
    .await;
    let first = answer(&origin, session, &mut models, 1).await;
    let message = first
        .iter()
        .find(|event| event["type"] == "assistant/message")
        .unwrap()["data"]["message"]["id"]
        .clone();
    let item = remote(
        &origin,
        "messageFeedback/put",
        json!({"sessionId":session,"messageId":message,"rating":"positive","ifVersion":null}),
    )
    .await;
    let retry = remote(&origin,"messageFeedback/put",json!({"sessionId":session,"messageId":message,"rating":"positive","ifVersion":item["version"]})).await;
    assert_eq!(retry, item);
    answer(&origin, session, &mut models, 2).await;
    let changed = remote(&origin,"messageFeedback/put",json!({"sessionId":session,"messageId":message,"rating":"negative","note":"Synthetic note","ifVersion":item["version"]})).await;
    remote(
        &origin,
        "messageFeedback/delete",
        json!({"sessionId":session,"messageId":message,"ifVersion":changed["version"]}),
    )
    .await;
    remote(
        &origin,
        "messageFeedback/delete",
        json!({"sessionId":session,"messageId":message,"ifVersion":changed["version"]}),
    )
    .await;
    let acknowledged = call(
        &origin,
        "commands/execute",
        json!({"args":{"agentId":session,"line":"/feedback Synthetic command","images":[]}}),
    )
    .await;
    assert_eq!(acknowledged["result"]["kind"], "success");
    let recorded = remote(
        &origin,
        "sessionFeedback/record",
        json!({"sessionId":session,"category":"product-interaction","text":"Synthetic RPC"}),
    )
    .await;
    assert_eq!(recorded, json!({"recorded":true}));
    let canonical = history(&origin, session).await;
    assert!(models.try_recv().is_err());
    stop(host).await;
    let (host, origin) =
        start_command(command(profile.path(), work.path(), &endpoint, &collector)).await;
    assert_eq!(history(&origin, session).await, canonical);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap();
    let mut absent = Vec::new();
    for method in [
        "productAnalytics/enabled",
        "productAnalytics/report",
        "productAnalytics/watchPolicy",
    ] {
        let response = client.post(format!("{origin}/api/{method}")).header("origin",&origin)
            .json(&json!({"type":"client-request","method":method,"rpcId":"desktop-product","payload":{"args":{}}}))
            .send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::NOT_IMPLEMENTED,
            "{method}"
        );
        absent.push(method);
    }
    let feedback = canonical
        .iter()
        .filter(|event| event["type"] == "feedback/record")
        .count();
    assert_eq!(feedback, 2);
    stop(host).await;
    // The listener's backlog retains even short-lived connections until we accept them.
    let contacted = timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_ok();
    assert!(!contacted);
    let observed = json!({"localFeedbackEvents":feedback,"replayExact":true,"collectorContacted":contacted,"absentRoutes":absent});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-session-telemetry.json")).unwrap();
    assert_eq!(observed, expected);
}
