//! Remove and restore the account model route independently of its saved authorization.

use super::*;

async fn namespace(origin: &str) -> Value {
    let result = rpc(origin, "settings.describe", "removal-settings", json!({})).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["ns"] == "llm-deepseek-account")
        .unwrap()
        .clone()
}

async fn set_enabled(origin: &str, value: Value) -> Value {
    let view = namespace(origin).await;
    rpc(
        origin,
        "settings.mutate",
        "removal-enabled",
        json!({"ns":"llm-deepseek-account","expectedRevision":view["revision"],
            "ops":[{"op":"set","path":["enabled"],"value":value}]}),
    )
    .await
}

async fn directory_entry(origin: &str) -> Value {
    let result = rpc(origin, "llm.providers", "removal-directory", json!({})).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["provider"] == ACCOUNT)
        .unwrap()
        .clone()
}

async fn discover(origin: &str) -> Value {
    rpc(
        origin,
        "llm.discoverModels",
        "removal-discovery",
        json!({"settingsNs":"llm-deepseek-account","provider":ACCOUNT}),
    )
    .await
}

async fn account_turn(
    origin: &str,
    calls: &mut mpsc::Receiver<Captured>,
    session: &str,
    id: &str,
    after: u64,
) -> Vec<Value> {
    submit(origin, session, id).await;
    let request = next(calls, "/anthropic/v1/messages").await;
    account_header(&request);
    let events = complete(origin, session, after).await;
    assert_eq!(
        events.last().unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    events
}

#[tokio::test]
async fn account_catalog_removal_persists_and_restore_retains_authorization_and_overrides() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (platform, mut calls) = platform().await;
    let (api, mut key_calls) = start_model_with_ids(&[FLASH]).await;
    seed(profile.path(), frontend.path(), &platform, &api);
    let settings_path = profile.path().join("settings.yaml");
    let mut settings: Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    settings["llm-deepseek-account"]["modelOverrides"] =
        json!({FLASH:{"name":"Retained account catalog"}});
    private_document(&settings_path, &settings.to_string());
    let credential_path = profile.path().join(".credentials.yaml");
    private_document(
        &credential_path,
        &json!({"version":1,"refs":{},"records":{FLOW:{"kind":"grant","payload":{
            "version":1,"token":TOKEN,"issuer":platform
        }}}})
        .to_string(),
    );
    let credentials = fs::read(&credential_path).unwrap();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let account = account_entry(&origin).await;
    assert_eq!(account["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(namespace(&origin).await["value"]["enabled"], true);
    assert_eq!(directory_entry(&origin).await["active"], true);
    let invalid = set_enabled(&origin, json!("false")).await;
    assert_eq!(invalid["ok"], false, "{invalid}");
    assert_eq!(namespace(&origin).await["value"]["enabled"], true);

    let found = discover(&origin).await;
    assert_eq!(found["ok"], true, "{found}");
    account_header(&next(&mut calls, "/models").await);
    let session = "account-catalog-removal";
    let created = rpc(
        &origin,
        "session.create",
        "removal-session",
        json!({"sessionId":session,"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    select(&origin, session, ACCOUNT).await;
    let first = account_turn(
        &origin,
        &mut calls,
        session,
        "before-account-catalog-removal",
        0,
    )
    .await;

    let removed = set_enabled(&origin, json!(false)).await;
    assert_eq!(removed["ok"], true, "{removed}");
    let disabled = directory_entry(&origin).await;
    assert_eq!(disabled["active"], false);
    assert_eq!(namespace(&origin).await["value"]["enabled"], false);
    let models = rpc(&origin, "llm.models", "removal-models", json!({})).await;
    no_account_models(&models);
    assert_eq!(
        account_entry(&origin).await["accounts"],
        account["accounts"]
    );
    assert_eq!(fs::read(&credential_path).unwrap(), credentials);
    let selection = rpc(
        &origin,
        "session.selectModel",
        "removed-selection",
        json!({"sessionId":session,"provider":ACCOUNT,"model":FLASH}),
    )
    .await;
    assert_eq!(selection["ok"], false, "{selection}");
    assert_eq!(selection["error"]["details"]["reason"], "PROVIDER_DISABLED");
    let prompt = rpc(&origin, "session.prompt", "removed-prompt", json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":"Removed account route must reject this turn."}]})).await;
    assert_eq!(prompt["ok"], false, "{prompt}");
    assert_eq!(prompt["error"]["details"]["reason"], "PROVIDER_DISABLED");
    let discovery = discover(&origin).await;
    assert_eq!(discovery["ok"], false, "{discovery}");
    let history = rpc(
        &origin,
        "session.history",
        "removed-history",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(history["ok"], true, "{history}");
    assert_eq!(history_events(&history), first);
    assert!(
        calls.try_recv().is_err(),
        "A removed account route made a network request"
    );

    let key_session = "account-removal-api-key";
    let created = rpc(
        &origin,
        "session.create",
        "removal-api-session",
        json!({"sessionId":key_session,"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    select(&origin, key_session, "deepseek-official").await;
    submit(&origin, key_session, "api-key-with-account-catalog-removed").await;
    let key_request = timeout(WAIT, key_calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        key_request.authorization.as_deref(),
        Some("Bearer fixture-api-key")
    );
    assert!(!key_request.headers.contains_key("x-dsh-auth-token"));
    key_request
        .answer("API key works while account catalog is removed.")
        .await;
    let key_events = complete(&origin, key_session, 0).await;
    assert_eq!(
        key_events.last().unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    stop(child).await;

    let (child, origin) = web(profile.path(), frontend.path()).await;
    let persisted = namespace(&origin).await;
    assert_eq!(persisted["value"]["enabled"], false);
    assert_eq!(
        persisted["value"]["modelOverrides"][FLASH]["name"],
        "Retained account catalog"
    );
    assert_eq!(directory_entry(&origin).await["active"], false);
    no_account_models(&rpc(&origin, "llm.models", "removed-restart-models", json!({})).await);
    assert_eq!(
        account_entry(&origin).await["accounts"],
        account["accounts"]
    );
    assert_eq!(fs::read(&credential_path).unwrap(), credentials);
    assert!(
        calls.try_recv().is_err(),
        "A disabled account catalog was fetched after restart"
    );

    let restored = set_enabled(&origin, json!(true)).await;
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(directory_entry(&origin).await["active"], true);
    assert_eq!(discover(&origin).await["ok"], true);
    account_header(&next(&mut calls, "/models").await);
    let restored_models = rpc(&origin, "llm.models", "restored-models", json!({})).await;
    assert_eq!(restored_models["ok"], true, "{restored_models}");
    assert_eq!(
        model_group(&restored_models, ACCOUNT)["models"][0]["name"],
        "Retained account catalog"
    );
    select(&origin, session, ACCOUNT).await;
    let restored_events = account_turn(
        &origin,
        &mut calls,
        session,
        "after-account-catalog-restore",
        first.last().unwrap()["seq"].as_u64().unwrap(),
    )
    .await;
    assert_eq!(fs::read(&credential_path).unwrap(), credentials);
    let observed = json!({
        "provider":disabled["provider"],
        "disabled":{"active":disabled["active"],"enabledAfterRestart":persisted["value"]["enabled"],
            "accountsRetained":account["accounts"].as_array().unwrap().len(),
            "selectionAccepted":selection["ok"],"promptAccepted":prompt["ok"],"discoveryAccepted":discovery["ok"]},
        "restoredModelName":model_group(&restored_models, ACCOUNT)["models"][0]["name"],
        "accountConversation":dialogue(&restored_events),
        "apiKeyConversation":dialogue(&key_events)
    });
    no_secrets(&observed, "unused-fixture-verifier");
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-deepseek-account-removal.json"
        ))
        .unwrap()
    );
    stop(child).await;
}
