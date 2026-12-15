//! Exercise authenticated local device presence through the assembled Rust Web Host.

use super::*;

const PROFILE_A: &str = "b91c73f1-06ea-4db1-8669-3c3f7a971b68";
const PROFILE_B: &str = "fce4678b-37f5-4b9d-aa28-c2cb284743df";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
}

fn request(origin: &str, method: &str, token: Option<&str>) -> reqwest::RequestBuilder {
    let mut request = client()
        .post(format!("{origin}/api/deviceHub/{method}"))
        .header("Origin", origin);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    request
}

async fn call(origin: &str, method: &str, token: Option<&str>, payload: Value) -> Value {
    let response = request(origin, method, token)
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "{method}");
    response.json().await.unwrap()
}

async fn bind(origin: &str) -> String {
    let admitted = call(origin, "bind", None, json!({})).await;
    assert!(uuid::Uuid::parse_str(admitted["hostId"].as_str().unwrap()).is_ok());
    let token = admitted["token"].as_str().unwrap();
    assert!(token.len() >= 32);
    token.to_owned()
}

async fn list(origin: &str, token: &str) -> Value {
    let value = call(origin, "list", Some(token), json!({})).await;
    assert!(uuid::Uuid::parse_str(value["hostId"].as_str().unwrap()).is_ok());
    assert_eq!(value["pollIntervalMs"], 2000);
    assert!(value["devices"].is_array());
    value
}

async fn recognize(origin: &str, token: &str, evidence: &str) -> String {
    call(
        origin,
        "reportRecognition",
        Some(token),
        json!({"source":"browser-profile","evidence":evidence}),
    )
    .await;
    let current = list(origin, token).await;
    let id = current["currentDeviceId"].as_str().unwrap();
    assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 8);
    id.to_owned()
}

fn row<'a>(directory: &'a Value, id: &str) -> &'a Value {
    directory["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["id"] == id)
        .expect("the bound device remains in the directory")
}

fn has_state(device: &Value, source: &str, status: &str) -> bool {
    device["states"]
        .as_array()
        .unwrap()
        .iter()
        .any(|state| state["source"] == source && state["status"] == status)
}

async fn wait_state(origin: &str, token: &str, id: &str, source: &str, status: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let directory = list(origin, token).await;
            if has_state(row(&directory, id), source, status) {
                return directory;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

struct Presence {
    response: reqwest::Response,
    buffered: Vec<u8>,
}

impl Presence {
    async fn open(origin: &str, token: &str) -> Self {
        let response = request(origin, "presence", Some(token))
            .json(&json!({}))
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

    async fn first(&mut self) -> Value {
        timeout(WAIT, async {
            loop {
                if let Some(end) = self.buffered.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<_> = self.buffered.drain(..=end).collect();
                    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                        continue;
                    }
                    return serde_json::from_slice(&line).unwrap();
                }
                let chunk = self.response.chunk().await.unwrap().expect("open presence");
                self.buffered.extend_from_slice(&chunk);
                assert!(self.buffered.len() <= 4096);
            }
        })
        .await
        .unwrap()
    }

    async fn closed(&mut self) {
        timeout(WAIT, async {
            while let Some(chunk) = self.response.chunk().await.unwrap() {
                assert!(chunk.iter().all(|byte| byte.is_ascii_whitespace()));
            }
        })
        .await
        .unwrap();
    }
}

async fn start(profile: &Path, assets: &Path, endpoint: &str) -> (Child, String) {
    fs::write(assets.join("index.html"), "<title>Device Hub</title>").unwrap();
    start_host(profile, assets, endpoint).await
}

fn snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-device-hub.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn device_admission_requires_local_origin_and_reports_require_live_presence() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    for method in [
        "list",
        "presence",
        "reportBrowserDetails",
        "reportRecognition",
        "requestLogout",
        "signOut",
    ] {
        let response = request(&origin, method, None)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401, "{method}");
    }
    let unknown = "0".repeat(64);
    for method in ["reportBrowserDetails", "reportRecognition", "requestLogout"] {
        let response = request(&origin, method, Some(&unknown))
            .json(&json!({"unexpected":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401, "{method}");
    }
    let foreign = client()
        .post(format!("{origin}/api/deviceHub/bind"))
        .header("Origin", "http://foreign.invalid")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
    let no_origin = client()
        .post(format!("{origin}/api/deviceHub/bind"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_origin.status(), 403);
    let wrong_method = client()
        .get(format!("{origin}/api/deviceHub/bind"))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_method.status(), 405);
    let queried = client()
        .post(format!("{origin}/api/deviceHub/bind?token=untrusted"))
        .header("Origin", &origin)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(queried.status(), 400);
    let malformed = request(&origin, "bind", None)
        .header("Content-Type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), 400);
    let token = bind(&origin).await;
    let before = list(&origin, &token).await;
    assert!(before["currentDeviceId"].is_null());
    let without_presence = request(&origin, "reportBrowserDetails", Some(&token))
        .json(&json!({"platform":"iOS"}))
        .send()
        .await
        .unwrap();
    assert_eq!(without_presence.status(), 409);
    let mut presence = Presence::open(&origin, &token).await;
    let frame = presence.first().await;
    assert_eq!(frame["hostId"], before["hostId"]);
    assert_eq!(frame["recognition"], "browser-profile");
    let malformed_report = request(&origin, "reportBrowserDetails", Some(&token))
        .json(&json!({"platform":17}))
        .send()
        .await
        .unwrap();
    assert_eq!(malformed_report.status(), 400);
    let malformed_identity = request(&origin, "reportRecognition", Some(&token))
        .json(&json!({"source":"browser-profile","evidence":"invalid-profile-key"}))
        .send()
        .await
        .unwrap();
    assert_eq!(malformed_identity.status(), 400);
    let after = list(&origin, &token).await;
    assert!(after["currentDeviceId"].is_null());
    assert_eq!(
        after["devices"].as_array().unwrap().len(),
        before["devices"].as_array().unwrap().len()
    );
    assert!(calls.is_empty());
    snapshot(
        "admission",
        json!({"unauthenticatedMethods":6,"missingOrigin":403,"foreignOrigin":403,"method":405,"query":400,"malformedJson":400,"reportWithoutPresence":409,"malformedReport":400,"malformedRecognition":400,"modelCalls":0}),
    );
    drop(presence);
    stop(child).await;
}

#[tokio::test]
async fn browser_profiles_coalesce_logins_and_keep_presence_until_the_last_tab_leaves() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let first = bind(&origin).await;
    let second = bind(&origin).await;
    let mut first_tab = Presence::open(&origin, &first).await;
    let mut second_tab = Presence::open(&origin, &first).await;
    let mut other_login = Presence::open(&origin, &second).await;
    first_tab.first().await;
    second_tab.first().await;
    other_login.first().await;
    call(&origin, "reportBrowserDetails", Some(&first), json!({"platform":"iOS","browserName":"Safari","browserVersion":"26.0","formFactor":"tablet"})).await;
    let first_id = recognize(&origin, &first, PROFILE_A).await;
    let second_id = recognize(&origin, &second, PROFILE_A).await;
    assert_eq!(first_id, second_id);
    let directory = list(&origin, &second).await;
    let public = directory.to_string();
    for private in [PROFILE_A, first.as_str(), second.as_str()] {
        assert!(!public.contains(private));
    }
    assert_eq!(directory["devices"].as_array().unwrap().len(), 1);
    let device = row(&directory, &first_id);
    assert_eq!(device["platform"], "iOS");
    assert!(device["platformVersion"].is_null());
    assert_eq!(device["secure"], false);
    assert!(has_state(device, "dsh/gateway", "live"));
    drop(first_tab);
    assert!(has_state(
        row(&list(&origin, &second).await, &first_id),
        "dsh/gateway",
        "live"
    ));
    drop(second_tab);
    assert!(has_state(
        row(&list(&origin, &second).await, &first_id),
        "dsh/gateway",
        "live"
    ));
    drop(other_login);
    let disconnected = wait_state(&origin, &second, &first_id, "dsh/gateway", "disconnected").await;
    assert_eq!(disconnected["currentDeviceId"], first_id);
    let mut reconnected = Presence::open(&origin, &first).await;
    assert!(reconnected.first().await["recognition"].is_null());
    assert!(has_state(
        row(&list(&origin, &first).await, &first_id),
        "dsh/gateway",
        "live"
    ));
    let history = rpc(&origin, "session.list", "device-no-sessions", json!({})).await;
    assert!(history["value"]["items"].as_array().unwrap().is_empty());
    assert!(calls.is_empty());
    drop(reconnected);
    stop(child).await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let stale = request(&origin, "list", Some(&first))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 401);
    let fresh = bind(&origin).await;
    let restored = list(&origin, &fresh).await;
    assert_ne!(restored["hostId"], directory["hostId"]);
    let mut resumed = Presence::open(&origin, &fresh).await;
    assert_eq!(resumed.first().await["recognition"], "browser-profile");
    assert_eq!(recognize(&origin, &fresh, PROFILE_A).await, first_id);
    assert!(calls.is_empty());
    snapshot(
        "presence",
        json!({"independentLogins":2,"sameProfileOneDirectoryRow":true,"sameLoginTabs":2,"dropOneKeepsLive":true,"lastTabDisconnected":true,"reconnectSameDevice":true,"privateValuesAbsent":true,"restartChangesHostAndInvalidatesTokens":true,"profileIdentitySurvivesHostRestart":true,"sessionMessages":0,"modelCalls":0}),
    );
    drop(resumed);
    stop(child).await;
}

#[tokio::test]
async fn device_logout_revokes_only_the_target_and_presets_share_the_host_directory() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let first = bind(&origin).await;
    let second = bind(&origin).await;
    let mut first_stream = Presence::open(&origin, &first).await;
    let mut second_stream = Presence::open(&origin, &second).await;
    first_stream.first().await;
    second_stream.first().await;
    let first_id = recognize(&origin, &first, PROFILE_A).await;
    let second_id = recognize(&origin, &second, PROFILE_B).await;
    assert_ne!(first_id, second_id);
    call(
        &origin,
        "reportBrowserDetails",
        Some(&first),
        json!({"platform":"iOS","browserName":"Safari","browserVersion":"26.0"}),
    )
    .await;
    call(&origin, "reportBrowserDetails", Some(&second), json!({"platform":"Android","browserName":"Chrome","browserVersion":"140","model":"Pixel 9"})).await;
    let baseline = list(&origin, &first).await;
    assert_eq!(row(&baseline, &first_id)["platform"], "iOS");
    assert_eq!(row(&baseline, &second_id)["platform"], "Android");
    let inventory = rpc(
        &origin,
        "pluginInventory/list",
        "device-plugin-baseline",
        json!({"args":{"request":{}}}),
    )
    .await;
    assert_eq!(inventory["ok"], true);
    for preset in ["standard", "chat", "code", "minimal", "cordis"] {
        let session = format!("device-preset-{preset}");
        assert_eq!(
            rpc(
                &origin,
                "session.create",
                "device-preset-create",
                json!({"sessionId":session,"cwd":project.path(),"agentPreset":preset})
            )
            .await["ok"],
            true
        );
        assert_eq!(list(&origin, &first).await, baseline);
        assert_eq!(
            rpc(
                &origin,
                "pluginInventory/list",
                "device-plugin-after",
                json!({"args":{"request":{}}})
            )
            .await,
            inventory
        );
    }
    let completed = call(
        &origin,
        "requestLogout",
        Some(&first),
        json!({"deviceId":second_id}),
    )
    .await;
    assert_eq!(completed["status"], "completed", "{completed}");
    second_stream.closed().await;
    let invalid = request(&origin, "list", Some(&second))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 401);
    assert_eq!(list(&origin, &first).await["currentDeviceId"], first_id);
    call(&origin, "signOut", Some(&first), json!({})).await;
    first_stream.closed().await;
    let invalid = request(&origin, "list", Some(&first))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 401);
    assert!(calls.is_empty());
    snapshot(
        "logout",
        json!({"separateProfiles":2,"reportsStayWithCaller":true,"sameDirectoryAcrossPresets":["standard","chat","code","minimal","cordis"],"sameRegistry":true,"remoteLogout":"completed","revokedToken":401,"revokedStreamClosed":true,"otherDeviceKept":true,"selfLogout":401,"modelCalls":0}),
    );
    stop(child).await;
}
