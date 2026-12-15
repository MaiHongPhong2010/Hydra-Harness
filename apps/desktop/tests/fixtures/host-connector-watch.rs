//! Replay shared connector account snapshots and authorization through native HTTP streams.

use super::*;

const ACCOUNT: &str = "mcp:linear";
const PRIVATE: &str = "fixture-mcp-private";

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
    assert!(!result.to_string().contains(PRIVATE));
    result["value"].clone()
}

fn account(snapshot: &Value) -> &Value {
    snapshot["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["id"] == ACCOUNT)
        .expect("the configured account remains in the shared roster")
}

fn project(snapshot: &Value) -> Value {
    let mut rows: Vec<_> = snapshot["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|account| {
            json!({"id":account["id"],"title":account["title"],"state":account["state"],
                "activeOperation":account["active"]["operation"],
                "activePhase":account["active"]["phase"],
                "lastOperation":account["lastOutcome"]["operation"],
                "lastOutcome":account["lastOutcome"]["status"]})
        })
        .collect();
    rows.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    json!({"accounts":rows})
}

struct AccountStream {
    response: reqwest::Response,
    buffered: Vec<u8>,
}

impl AccountStream {
    async fn open(origin: &str) -> Self {
        let response = client()
            .post(format!("{origin}/api/connectorAccounts/watch"))
            .header("Origin", origin)
            .header("Sec-Fetch-Site", "same-origin")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/x-ndjson"));
        assert!(response.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("no-store"));
        Self {
            response,
            buffered: Vec::new(),
        }
    }

    async fn next(&mut self) -> Value {
        timeout(WAIT, async {
            loop {
                if let Some(end) = self.buffered.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<_> = self.buffered.drain(..=end).collect();
                    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                        continue;
                    }
                    let snapshot: Value = serde_json::from_slice(&line).unwrap();
                    assert!(snapshot["accounts"].is_array(), "{snapshot}");
                    assert!(!snapshot.to_string().contains(PRIVATE));
                    return snapshot;
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .unwrap()
                    .expect("open account stream");
                self.buffered.extend_from_slice(&chunk);
                assert!(self.buffered.len() <= 1024 * 1024);
            }
        })
        .await
        .unwrap()
    }

    async fn until(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        timeout(WAIT, async {
            loop {
                let snapshot = self.next().await;
                if predicate(&snapshot) {
                    break snapshot;
                }
            }
        })
        .await
        .unwrap()
    }
}

async fn begin(origin: &str) {
    call(
        origin,
        "connectorAccounts/start",
        json!({"id":ACCOUNT,"operation":"connect"}),
    )
    .await;
}

async fn authorize(url: &str) {
    let approved = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .unwrap();
    assert_eq!(approved.status(), reqwest::StatusCode::FOUND);
    let returned = client()
        .get(approved.headers()["location"].to_str().unwrap())
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(returned.status(), reqwest::StatusCode::OK);
}

#[tokio::test]
async fn connector_watch_replays_current_accounts_and_pushes_operations_across_subscribers() {
    let issuer = mcp_oauth::AuthorizationServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"mcp-connectors":{"linear":{"url":issuer.resource()}}}).to_string(),
    );
    fs::write(
        web.path().join("index.html"),
        "<title>Connector watch</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut first = AccountStream::open(&origin).await;
    let initial = first.next().await;
    assert_eq!(account(&initial)["state"], "signed-out");
    assert_eq!(initial["accounts"].as_array().unwrap().len(), 1);
    let mut second = AccountStream::open(&origin).await;
    assert_eq!(second.next().await, initial);

    call(
        &origin,
        "pluginInventory/defineMcpServer",
        json!({"args":{"request":{"mode":"create","name":"watch-extra","enabled":true,
            "transport":"streamable-http","url":issuer.resource(),
            "oauth":{"credentialKey":"mcp-client/watch-extra"}}}}),
    )
    .await;
    let added = first
        .until(|value| value["accounts"].as_array().unwrap().len() == 2)
        .await;
    assert_eq!(
        second
            .until(|value| value["accounts"].as_array().unwrap().len() == 2)
            .await,
        added
    );
    assert!(added["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == "mcp:watch-extra" && row["state"] == "signed-out"));
    call(
        &origin,
        "pluginInventory/removeMcpServer",
        json!({"args":{"request":{"name":"watch-extra"}}}),
    )
    .await;
    let removed = first
        .until(|value| value["accounts"].as_array().unwrap().len() == 1)
        .await;
    assert_eq!(
        second
            .until(|value| value["accounts"].as_array().unwrap().len() == 1)
            .await,
        removed
    );
    assert_eq!(removed, initial);

    begin(&origin).await;
    let offered = first
        .until(|value| account(value)["active"]["authorizationUrl"].is_string())
        .await;
    let operation_id = account(&offered)["active"]["id"].clone();
    assert_eq!(
        second
            .until(|value| account(value)["active"]["authorizationUrl"].is_string())
            .await,
        offered
    );
    call(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":operation_id}),
    )
    .await;
    let cancelled = first
        .until(|value| {
            account(value)["active"].is_null()
                && account(value)["lastOutcome"]["status"] == "cancelled"
        })
        .await;
    assert_eq!(
        second
            .until(|value| account(value)["active"].is_null()
                && account(value)["lastOutcome"]["status"] == "cancelled")
            .await,
        cancelled
    );
    assert_eq!(account(&cancelled)["state"], "signed-out");

    begin(&origin).await;
    let pending = first
        .until(|value| account(value)["active"]["authorizationUrl"].is_string())
        .await;
    let pending_id = account(&pending)["active"]["id"].clone();
    let authorization_url = account(&pending)["active"]["authorizationUrl"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(first);
    drop(second);
    let mut resumed = AccountStream::open(&origin).await;
    let after_disconnect = resumed.next().await;
    assert_eq!(account(&after_disconnect)["active"]["id"], pending_id);
    authorize(&authorization_url).await;
    let connected = resumed
        .until(|value| account(value)["state"] == "connected" && account(value)["active"].is_null())
        .await;
    assert_eq!(account(&connected)["lastOutcome"]["status"], "succeeded");
    assert!(fs::read_to_string(profile.path().join(".credentials.yaml"))
        .unwrap()
        .contains(PRIVATE));
    let mut late = AccountStream::open(&origin).await;
    assert_eq!(late.next().await, connected);

    call(
        &origin,
        "agentPreset.copy",
        json!({"from":"standard","agentPreset":"watch-authored"}),
    )
    .await;
    let session = call(
        &origin,
        "session.create",
        json!({"cwd":web.path(),"agentPreset":"watch-authored"}),
    )
    .await["sessionId"]
        .clone();
    call(
        &origin,
        "agentPreset.select",
        json!({"sessionId":session,"agentPreset":"minimal"}),
    )
    .await;
    assert_eq!(
        call(&origin, "connectorAccounts/list", json!({})).await,
        connected
    );

    call(
        &origin,
        "connectorAccounts/start",
        json!({"id":ACCOUNT,"operation":"sign-out","confirmed":true}),
    )
    .await;
    let signed_out = resumed
        .until(|value| {
            account(value)["state"] == "signed-out"
                && account(value)["lastOutcome"]["operation"] == "sign-out"
        })
        .await;
    assert_eq!(
        late.until(|value| account(value)["state"] == "signed-out"
            && account(value)["lastOutcome"]["operation"] == "sign-out")
            .await,
        signed_out
    );
    assert_eq!(issuer.counts().0, 1);
    assert_eq!(issuer.counts().1, 1);
    assert!(calls.try_recv().is_err());
    let actual = json!({"initial":project(&initial),"added":project(&added),
        "removed":project(&removed),"authorizationOffered":project(&offered),
        "cancelled":project(&cancelled),"operationAfterSubscriberDisconnect":project(&after_disconnect),
        "connected":project(&connected),"signedOut":project(&signed_out)});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-connector-watch.json")).unwrap();
    assert_eq!(
        actual,
        expected,
        "ACTUAL native-connector-watch.json\n{}\nEND ACTUAL",
        serde_json::to_string_pretty(&actual).unwrap()
    );
    drop(late);
    drop(resumed);
    stop(child).await;
}

#[tokio::test]
async fn connector_watch_requires_local_origin_post_and_an_empty_request() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Connector watch admission</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let route = format!("{origin}/api/connectorAccounts/watch");
    for (request, status) in [
        (client().post(&route), 403),
        (
            client()
                .post(&route)
                .header("Origin", "http://foreign.invalid"),
            403,
        ),
        (
            client()
                .post(&route)
                .header("Origin", &origin)
                .header("Sec-Fetch-Site", "cross-site"),
            403,
        ),
        (
            client()
                .post(&route)
                .header("Origin", &origin)
                .header("Sec-Fetch-Site", "same-site"),
            403,
        ),
        (client().get(&route).header("Origin", &origin), 405),
        (
            client()
                .post(format!("{route}?untrusted=1"))
                .header("Origin", &origin),
            400,
        ),
        (
            client()
                .post(&route)
                .header("Origin", &origin)
                .json(&json!({})),
            400,
        ),
    ] {
        assert_eq!(request.send().await.unwrap().status().as_u16(), status);
    }
    let mut stream = AccountStream::open(&origin).await;
    assert_eq!(stream.next().await, json!({"accounts":[]}));
    drop(stream);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
