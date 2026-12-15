//! Keep unrelated model pickers usable while the account model listing is stalled.

use super::*;
use tokio::sync::oneshot;

struct Listing {
    request: Captured,
    response: oneshot::Sender<Value>,
}

impl Listing {
    fn answer(self) {
        self.response
            .send(json!({"data":[{
                "id":FLASH,"name":"Fixture Account Flash","input_modalities":["text"],
                "output_modalities":["text"],"context_window":128000,"max_output_tokens":4096,
                "api_capabilities":{"anthropic_messages":{}}
            }]}))
            .unwrap();
    }
}

async fn server() -> (String, mpsc::Receiver<Listing>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel(8);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let send = send.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let send = send.clone();
                    async move {
                        let path = request.uri().path().to_owned();
                        let method = request.method().to_string();
                        let headers = request.headers().clone();
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let body = if bytes.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_slice(&bytes).unwrap()
                        };
                        let (response, result) = oneshot::channel();
                        send.send(Listing {
                            request: Captured {
                                path,
                                method,
                                headers,
                                body,
                            },
                            response,
                        })
                        .await
                        .ok();
                        let value = result
                            .await
                            .unwrap_or_else(|_| json!({"error":"fixture response dropped"}));
                        Ok::<_, Infallible>(
                            Response::builder()
                                .header("content-type", "application/json")
                                .body(http_body_util::Full::new(Bytes::from(value.to_string())))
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

async fn next(calls: &mut mpsc::Receiver<Listing>) -> Listing {
    let listing = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(listing.request.path, "/models");
    assert_eq!(listing.request.method, "GET");
    account_header(&listing.request);
    listing
}

fn request(origin: &str, method: &'static str, payload: Value) -> tokio::task::JoinHandle<Value> {
    let origin = origin.to_owned();
    tokio::spawn(async move { rpc(&origin, method, "provider-neutral-catalog", payload).await })
}

async fn unrelated_catalogs(origin: &str, session: &str) {
    let (global, session) = timeout(Duration::from_secs(2), async {
        tokio::join!(
            rpc(origin, "llm.models", "generic-models", json!({})),
            rpc(
                origin,
                "session.models",
                "generic-session-models",
                json!({"sessionId":session})
            ),
        )
    })
    .await
    .expect("A non-account model picker waited for the stalled account listing");
    for response in [&global, &session] {
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(model_group(response, "studio")["models"][0]["id"], "alpha");
    }
    assert_eq!(session["value"]["current"]["provider"], "studio");
    assert_eq!(session["value"]["current"]["model"], "alpha");
}

#[tokio::test]
async fn unrelated_model_pickers_do_not_fetch_or_wait_for_the_account_catalog() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (account, mut calls) = server().await;
    let (api, mut api_calls) = start_model_with_ids(&["alpha"]).await;
    seed(profile.path(), frontend.path(), &account, &api);
    let settings = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    config["llm-pi-ai"] = json!({"providers":{"studio":{
        "api":"openai-completions","baseURL":api.strip_suffix("/chat/completions").unwrap(),
        "apiKeyEnv":API_KEY,"models":[{"id":"alpha","maxTokens":128}]
    }}});
    config["agent-default-model"] = json!({"provider":"studio","model":"alpha"});
    config["llm-deepseek-account"]["modelsTimeoutMs"] = json!(5000);
    config["llm-deepseek-account"]["modelsMaxAgeMs"] = json!(600000);
    private_document(&settings, &config.to_string());
    private_document(
        &profile.path().join(".credentials.yaml"),
        &json!({
            "version":1,"refs":{},"records":{FLOW:{"kind":"grant","payload":{
                "version":1,"token":TOKEN,"issuer":account
            }}}
        })
        .to_string(),
    );
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let session = "provider-neutral-picker";
    let created = rpc(
        &origin,
        "session.create",
        session,
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    unrelated_catalogs(&origin, session).await;
    assert!(
        calls.try_recv().is_err(),
        "Inactive account was fetched by a generic picker"
    );

    let discovery = request(
        &origin,
        "llm.discoverModels",
        json!({
            "settingsNs":"llm-deepseek-account","provider":ACCOUNT
        }),
    );
    let listing = next(&mut calls).await;
    assert!(!discovery.is_finished());
    unrelated_catalogs(&origin, session).await;
    assert!(
        !discovery.is_finished(),
        "Explicit account discovery stopped awaiting its listing"
    );
    assert!(
        calls.try_recv().is_err(),
        "Generic picker created a second account fetch"
    );
    listing.answer();
    let discovered = timeout(WAIT, discovery).await.unwrap().unwrap();
    assert_eq!(discovered["ok"], true, "{discovered}");
    assert_eq!(discovered["value"]["models"][0]["id"], FLASH);
    stop(child).await;

    // Reopening the profile clears the account listing without changing the default.
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let session = "provider-neutral-after-restart";
    let created = rpc(
        &origin,
        "session.create",
        session,
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let selected = "selected-account-picker";
    let created = rpc(
        &origin,
        "session.create",
        selected,
        json!({"sessionId":selected}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    unrelated_catalogs(&origin, session).await;
    assert!(calls.try_recv().is_err());
    let selection = request(
        &origin,
        "session.selectModel",
        json!({
            "sessionId":selected,"provider":ACCOUNT,"model":FLASH
        }),
    );
    let listing = next(&mut calls).await;
    assert!(
        !selection.is_finished(),
        "Explicit account selection skipped its cold refresh"
    );
    unrelated_catalogs(&origin, session).await;
    assert!(!selection.is_finished());
    listing.answer();
    let selection = timeout(WAIT, selection).await.unwrap().unwrap();
    assert_eq!(selection["ok"], true, "{selection}");
    assert_eq!(selection["value"]["selected"]["provider"], ACCOUNT);
    assert_eq!(selection["value"]["selected"]["model"], FLASH);
    assert!(calls.try_recv().is_err());
    assert!(
        api_calls.try_recv().is_err(),
        "Listing models attempted inference"
    );
    stop(child).await;
}
