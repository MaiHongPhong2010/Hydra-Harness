//! Replay a read-only shared Session through isolated HTTPS admission and live access streams.

use super::*;

const PUBLIC_QUESTION: &str = "Shared public question.";
const PUBLIC_ANSWER: &str = "Shared public answer.";
const LIVE_QUESTION: &str = "Shared live update.";
const LIVE_ANSWER: &str = "Shared live answer.";
const PRIVATE_MARKER: &str = "PRIVATE_SESSION_CONTENT_MUST_STAY_WITH_ITS_OWNER";

async fn start(profile: &Path, web: &Path, endpoint: &str, certificates: &Certificates) -> Running {
    let mut launch = command(profile, web, endpoint);
    launch
        .arg("--tls-cert")
        .arg(&certificates.certificate)
        .arg("--tls-key")
        .arg(&certificates.key)
        .arg("--allow-session-sharing");
    Running::launch(launch).await
}

async fn owner_turn(
    client: &reqwest::Client,
    origin: &str,
    owner: &str,
    session: &str,
    question: &str,
    answer: &str,
    turns: usize,
    calls: &mut mpsc::Receiver<ModelCall>,
) {
    let admitted = rpc(
        client,
        origin,
        owner,
        "session.prompt",
        prompt(session, question),
    )
    .await;
    assert_eq!(admitted["accepted"], true);
    let model = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    model.answer(answer).await;
    timeout(WAIT, async {
        loop {
            let history = rpc(
                client,
                origin,
                owner,
                "session.history",
                json!({"sessionId":session,"limit":256}),
            )
            .await;
            let completed = history["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["event"]["type"] == "turn/end")
                .count();
            if completed == turns {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

fn public_projection(value: &Value, forbidden: &[&str]) {
    let wire = value.to_string();
    for secret in forbidden {
        assert!(
            !wire.contains(secret),
            "shared projection disclosed an unrelated or private value"
        );
    }
}

fn exact_keys(value: &Value, expected: &[&str]) {
    let mut keys: Vec<_> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
}

async fn owner_shares(client: &reqwest::Client, origin: &str, cookie: &str) -> Value {
    let response = client
        .post(format!("{origin}/api/remoteAccess/shares/list"))
        .header("Origin", origin)
        .header("Cookie", cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let listing: Value = response.json().await.unwrap();
    exact_keys(&listing, &["sessions", "shares"]);
    for session in listing["sessions"].as_array().unwrap() {
        exact_keys(session, &["sessionId", "title", "updatedAt"]);
        assert!(session["sessionId"].is_string());
        assert!(session["title"]
            .as_str()
            .is_some_and(|title| !title.is_empty()));
        assert!(session["updatedAt"].as_u64().is_some_and(|time| time > 0));
    }
    for share in listing["shares"].as_array().unwrap() {
        exact_keys(share, &["id", "sessionId", "state", "expiresInMs"]);
        assert!(share["id"].is_string() && share["sessionId"].is_string());
        assert!(matches!(
            share["state"].as_str(),
            Some("pending" | "redeemed")
        ));
        assert!(share["expiresInMs"].as_u64().is_some_and(|time| time > 0));
    }
    public_projection(&listing, &[cookie]);
    listing
}

fn projected_messages(history: &Value) -> Value {
    assert!(history["versionId"]
        .as_str()
        .is_some_and(|version| !version.is_empty()));
    let mut previous = None;
    let messages: Vec<_> = history["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| {
            let seq = message["seq"]
                .as_u64()
                .expect("shared message has a valid sequence");
            assert!(previous.is_none_or(|prior| seq > prior));
            previous = Some(seq);
            json!({"role":message["role"],"text":message["text"]})
        })
        .collect();
    json!(messages)
}

async fn guest_post(
    client: &reqwest::Client,
    origin: &str,
    cookie: &str,
    route: &str,
    payload: Value,
) -> reqwest::Response {
    client
        .post(format!("{origin}/remote-access/shared/{route}"))
        .header("Origin", origin)
        .header("Cookie", cookie)
        .json(&payload)
        .send()
        .await
        .unwrap()
}

async fn guest_value(
    client: &reqwest::Client,
    origin: &str,
    cookie: &str,
    route: &str,
    payload: Value,
) -> Value {
    let response = guest_post(client, origin, cookie, route, payload).await;
    assert_eq!(response.status(), 200);
    response.json().await.unwrap()
}

async fn socket_frame(socket: &mut SecureSocket) -> Value {
    loop {
        let message = socket.next().await.unwrap().unwrap();
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

async fn open_stream(socket: &mut SecureSocket, stream_id: &str, endpoint: &str) {
    socket
        .send(Message::Text(
            json!({"type":"open","streamId":stream_id,"endpoint":endpoint,"payload":{"args":{}}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn web_remote_access_scopes_history_and_live_events_to_one_shared_session_and_revokes_them() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Owner of shared Sessions</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = start(profile.path(), web.path(), &endpoint, &certificates).await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    let owner = owner_cookie(&client, &running).await;
    let empty = owner_shares(&client, origin, &owner).await;
    assert!(empty["sessions"].as_array().unwrap().is_empty());
    assert!(empty["shares"].as_array().unwrap().is_empty());
    let management = client
        .get(format!("{origin}/remote-access"))
        .header("Cookie", &owner)
        .send()
        .await
        .unwrap();
    assert_eq!(management.status(), 200);
    let management = remote_document(management).await;
    assert!(management.contains("data-session-sharing=\"enabled\""));
    assert!(!management.contains(&owner) && !management.contains(&launcher_token(&running)));
    let shared = rpc(
        &client,
        origin,
        &owner,
        "session.create",
        json!({"cwd":web.path()}),
    )
    .await["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let unrelated = rpc(
        &client,
        origin,
        &owner,
        "session.create",
        json!({"cwd":web.path()}),
    )
    .await["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    owner_turn(
        &client,
        origin,
        &owner,
        &shared,
        PUBLIC_QUESTION,
        PUBLIC_ANSWER,
        1,
        &mut calls,
    )
    .await;
    let created = client
        .post(format!("{origin}/api/remoteAccess/shares/create"))
        .header("Origin", origin)
        .header("Cookie", &owner)
        .json(&json!({"sessionId":shared}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 201);
    let invitation: Value = created.json().await.unwrap();
    let share_id = invitation["id"].as_str().unwrap().to_owned();
    assert!(!share_id.is_empty());
    let mut page = reqwest::Url::parse(invitation["url"].as_str().unwrap()).unwrap();
    assert_eq!(page.origin().ascii_serialization(), origin.as_str());
    assert_eq!(page.path(), "/remote-access/shared");
    assert!(page.query().is_none());
    let proof = page.fragment().unwrap().to_owned();
    assert!(proof.len() == 43 && URL_SAFE_NO_PAD.decode(&proof).unwrap().len() == 32);
    let pending = owner_shares(&client, origin, &owner).await;
    assert_eq!(pending["sessions"].as_array().unwrap().len(), 2);
    for session_id in [&shared, &unrelated] {
        assert!(pending["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["sessionId"] == *session_id));
    }
    assert_eq!(pending["shares"].as_array().unwrap().len(), 1);
    assert!(pending["shares"][0]["id"] == share_id);
    assert!(pending["shares"][0]["sessionId"] == shared);
    assert_eq!(pending["shares"][0]["state"], "pending");
    let pending_lifetime = pending["shares"][0]["expiresInMs"].as_u64().unwrap();
    public_projection(
        &pending,
        &[
            &proof,
            &launcher_token(&running),
            web.path().to_str().unwrap(),
        ],
    );
    page.set_fragment(None);
    let document = client.get(page.clone()).send().await.unwrap();
    assert_eq!(document.status(), 200);
    assert!(document.headers().get("set-cookie").is_none());
    let document = remote_document(document).await;
    assert!(
        !document.contains(&proof)
            && !document.contains(&owner)
            && !document.contains(&launcher_token(&running))
    );
    let mut alias = page.clone();
    alias.set_host(Some("127.0.0.1")).unwrap();
    let alias_origin = alias.origin().ascii_serialization();
    let rejected = client
        .post(alias)
        .header("Origin", alias_origin)
        .header("Content-Type", "text/plain")
        .body(proof.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 403);
    assert!(rejected.headers().get("set-cookie").is_none());
    let rejected = client
        .post(page.clone())
        .header("Origin", "https://foreign.invalid")
        .header("Content-Type", "text/plain")
        .body(proof.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 403);
    assert!(rejected.headers().get("set-cookie").is_none());
    let admitted = client
        .post(page.clone())
        .header("Origin", origin)
        .header("Content-Type", "text/plain")
        .body(proof.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(admitted.status(), 204);
    let guest = secure_cookie(&admitted);
    assert!(guest != owner);
    let redeemed = owner_shares(&client, origin, &owner).await;
    assert_eq!(redeemed["shares"].as_array().unwrap().len(), 1);
    assert!(redeemed["shares"][0]["id"] == share_id);
    assert!(redeemed["shares"][0]["sessionId"] == shared);
    assert_eq!(redeemed["shares"][0]["state"], "redeemed");
    assert!(redeemed["shares"][0]["expiresInMs"].as_u64().unwrap() <= pending_lifetime);
    public_projection(&redeemed, &[&proof, &guest, &launcher_token(&running)]);
    for (cookie, request_origin, expected) in [
        (guest.as_str(), origin.as_str(), 401),
        (owner.as_str(), "https://foreign.invalid", 403),
    ] {
        assert_eq!(
            client
                .post(format!("{origin}/api/remoteAccess/shares/list"))
                .header("Origin", request_origin)
                .header("Cookie", cookie)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    assert_eq!(
        client
            .get(format!("{origin}/api/remoteAccess/shares/list"))
            .header("Origin", origin)
            .header("Cookie", &owner)
            .send()
            .await
            .unwrap()
            .status(),
        405
    );
    let replay = client
        .post(page.clone())
        .header("Origin", origin)
        .header("Content-Type", "text/plain")
        .body(proof.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), 410);
    assert!(replay.headers().get("set-cookie").is_none());
    let cwd = web.path().to_str().unwrap();
    let forbidden = [&proof[..], &owner[..], &unrelated[..], PRIVATE_MARKER, cwd];
    let listed = guest_value(&client, origin, &guest, "list", json!({})).await;
    let items = listed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert!(items[0]["sessionId"] == shared);
    public_projection(&listed, &forbidden);
    let initial_history = guest_value(
        &client,
        origin,
        &guest,
        "history",
        json!({"sessionId":shared}),
    )
    .await;
    let initial_messages = projected_messages(&initial_history);
    assert_eq!(
        initial_messages,
        json!([{"role":"user","text":PUBLIC_QUESTION},{"role":"assistant","text":PUBLIC_ANSWER}])
    );
    assert!(initial_history["lastSeq"]
        .as_i64()
        .is_some_and(|seq| seq >= 0));
    public_projection(&initial_history, &forbidden);
    let private = guest_post(
        &client,
        origin,
        &guest,
        "history",
        json!({"sessionId":unrelated}),
    )
    .await;
    assert_eq!(private.status(), 403);
    let private_body = private.text().await.unwrap();
    let private_refusal: Value = serde_json::from_str(&private_body).unwrap();
    assert!(
        private_refusal
            == json!({"code":"remote-access/denied","details":{"action":"session/history","reason":"no-allow"}})
    );
    let missing = guest_post(
        &client,
        origin,
        &guest,
        "history",
        json!({"sessionId":"missing-shared-session"}),
    )
    .await;
    assert_eq!(missing.status(), 403);
    assert!(missing.text().await.unwrap() == private_body);
    for (route, payload) in [
        ("list", json!({"extra":true})),
        ("history", json!({})),
        ("history", json!({"sessionId":shared,"extra":true})),
    ] {
        assert_eq!(
            guest_post(&client, origin, &guest, route, payload)
                .await
                .status(),
            400
        );
    }
    assert_eq!(
        client
            .post(format!("{origin}/remote-access/shared/list"))
            .header("Origin", "https://foreign.invalid")
            .header("Cookie", &guest)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &guest)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for (method, payload) in [
        ("host.describe", json!({})),
        ("session.history", json!({"sessionId":shared})),
        ("pluginInventory/list", json!({"args":{"request":{}}})),
        ("credentials/list", json!({})),
        ("remoteAccess/shares/create", json!({"sessionId":shared})),
    ] {
        assert_eq!(client.post(format!("{origin}/api/{method}")).header("Origin", origin).header("Cookie", &guest)
            .json(&json!({"type":"client-request","method":method,"rpcId":uuid::Uuid::new_v4(),"payload":payload})).send().await.unwrap().status(), 401);
    }
    assert_eq!(
        client
            .get(format!("{origin}/api/session.export?sessionId={shared}"))
            .header("Origin", origin)
            .header("Cookie", &guest)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(format!("{origin}/plugins/events"))
            .header("Origin", origin)
            .header("Cookie", &guest)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let mut events = socket(
        &running,
        &certificates,
        "/remote-access/shared/stream",
        &guest,
        true,
    )
    .await;
    open_stream(&mut events, "updates", "session/events").await;
    open_stream(&mut events, "access", "remoteAccess/follow").await;
    let baseline = timeout(WAIT, async {
        loop {
            let frame = socket_frame(&mut events).await;
            public_projection(&frame, &forbidden);
            if frame["streamId"] == "access" {
                break frame;
            }
            assert_eq!(frame["type"], "item");
            assert!(frame["value"]["sessionId"] == shared);
        }
    })
    .await
    .unwrap();
    assert_eq!(baseline["type"], "item");
    assert_eq!(
        baseline["value"],
        json!({"type":"baseline","owner":false,"grants":[{"resource":{"kind":"session","id":shared},"actions":["session/history","session/list"]}]})
    );
    owner_turn(
        &client,
        origin,
        &owner,
        &unrelated,
        PRIVATE_MARKER,
        PRIVATE_MARKER,
        1,
        &mut calls,
    )
    .await;
    assert!(
        timeout(Duration::from_millis(150), socket_frame(&mut events))
            .await
            .is_err(),
        "unrelated Session produced a shared-viewer frame"
    );
    owner_turn(
        &client,
        origin,
        &owner,
        &shared,
        LIVE_QUESTION,
        LIVE_ANSWER,
        2,
        &mut calls,
    )
    .await;
    let updated_history = guest_value(
        &client,
        origin,
        &guest,
        "history",
        json!({"sessionId":shared}),
    )
    .await;
    let updated_messages = projected_messages(&updated_history);
    public_projection(&updated_history, &forbidden);
    assert_eq!(
        updated_messages,
        json!([{"role":"user","text":PUBLIC_QUESTION},{"role":"assistant","text":PUBLIC_ANSWER},
        {"role":"user","text":LIVE_QUESTION},{"role":"assistant","text":LIVE_ANSWER}])
    );
    assert!(
        updated_history["lastSeq"].as_i64().unwrap() > initial_history["lastSeq"].as_i64().unwrap()
    );
    timeout(WAIT, async {
        loop {
            let frame = socket_frame(&mut events).await;
            public_projection(&frame, &forbidden);
            assert_eq!(frame["type"], "item");
            assert_eq!(frame["streamId"], "updates");
            assert_eq!(frame["value"]["type"], "session/changed");
            assert!(frame["value"]["sessionId"] == shared);
            if frame["value"]["lastSeq"] == updated_history["lastSeq"] {
                break;
            }
        }
    })
    .await
    .unwrap();
    let revoked = client
        .post(format!("{origin}/api/remoteAccess/shares/revoke"))
        .header("Origin", origin)
        .header("Cookie", &owner)
        .json(&json!({"id":share_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), 204);
    let after_revoke = owner_shares(&client, origin, &owner).await;
    assert!(after_revoke["shares"].as_array().unwrap().is_empty());
    closed(&mut events).await;
    assert_eq!(
        guest_post(&client, origin, &guest, "list", json!({}))
            .await
            .status(),
        401
    );
    assert_eq!(
        guest_post(
            &client,
            origin,
            &guest,
            "history",
            json!({"sessionId":shared})
        )
        .await
        .status(),
        401
    );
    assert!(rpc(&client, origin, &owner, "host.describe", json!({})).await["version"].is_string());
    assert!(calls.try_recv().is_err());
    let actual = json!({"transport":"https","sharingOptIn":true,"ownerCreate":201,"fragmentProofCharacters":43,
        "ownerManagement":{"page":200,"sharing":"enabled","initialSessions":0,"initialShares":0,
            "candidateSessions":2,"shareStates":["pending","redeemed"],"afterRevoke":0,
            "exactPublicFields":true,"positiveNonrenewingLifetime":true,"guestList":401,"foreignOrigin":403,"listGet":405},
        "publicPage":200,"publicPageHasCredential":false,"wrongAlias":403,"foreignRedeemOrigin":403,"redeem":204,"replay":410,
        "cookie":{"secure":true,"httpOnly":true,"sameSite":"Strict","independent":true},
        "listedSessions":1,"initialHistory":initial_messages,"updatedHistory":updated_messages,
        "unrelatedAndMissingHistory":403,"equalHistoryRefusal":true,"malformedArguments":400,"foreignReadOrigin":403,
        "ownerRootAndApi":401,"ownerExport":401,"pluginsAndCredentials":401,
        "grant":{"owner":false,"resourceKind":"session","actions":["session/history","session/list"]},
        "privateSessionEvents":0,"sharedSessionChanged":true,"eventLastSeqMatchesHistory":true,
        "rawOwnerValuesOrPrivateSessionVisible":false,"revoke":204,"liveSocketClosed":true,"revokedListAndHistory":401,
        "ownerStillAuthorized":true,"actualModelTurns":3});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-web-remote-access.json")).unwrap();
    assert_eq!(actual, expected, "shared Session transcript mismatch");
    drop(events);
    running.stop().await;
}
