//! Exercise provider onboarding and credential precedence through native protocols.

use super::*;

const FLASH: &str = "deepseek-v4-flash";
const EXPLICIT: &str = "HYDRA_PROVIDER_EXPLICIT_KEY";

fn controlled(command: &mut Command) {
    for name in [
        "HYDRA_RUST_CHAT_ENDPOINT",
        "HYDRA_RUST_CHAT_MODEL",
        "DEEPSEEK_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_OAUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        EXPLICIT,
        "HYDRA_PROVIDER_MISSING_KEY",
    ] {
        command.env_remove(name);
    }
}

fn seed(
    profile: &Path,
    provider: &str,
    endpoint: &str,
    specification: &Value,
    records: Value,
    refs: Value,
) {
    let mut settings = json!({"baseURL":endpoint,"models":[{"id":MODEL_ID}]});
    if provider == "custom" {
        settings["api"] = json!("openai-completions");
    }
    settings
        .as_object_mut()
        .unwrap()
        .extend(specification.as_object().unwrap().clone());
    private_document(
        &profile.join("settings.yaml"),
        &json!({"llm-pi-ai":{"providers":{provider:settings}},
        "agent-default-model":{"provider":provider,"model":MODEL_ID}})
        .to_string(),
    );
    private_document(
        &profile.join(".credentials.yaml"),
        &json!({"version":1,"refs":refs,"records":records}).to_string(),
    );
    fixture_title_composition(profile);
}

async fn web(profile: &Path, frontend: &Path) -> (Child, String) {
    let mut command = host_command(profile, frontend, "unused");
    controlled(&mut command);
    command
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
        .current_dir(frontend);
    start_command(command).await
}

async fn mutate(origin: &str, value: Value, remove: bool) -> Value {
    let described = rpc(origin, "settings.describe", "describe", json!({})).await;
    let row = described["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap();
    let operation = if remove {
        json!({"op":"unset","path":["providers","deepseek"]})
    } else {
        json!({"op":"set","path":["providers","deepseek"],"value":value})
    };
    rpc(
        origin,
        "settings.mutate",
        "mutate",
        json!({"ns":"llm-pi-ai","expectedRevision":row["revision"],"ops":[operation]}),
    )
    .await
}

async fn directory(origin: &str) -> Value {
    let response = rpc(origin, "llm.providers", "providers", json!({})).await;
    response["value"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["provider"] == "deepseek")
        .unwrap()
        .clone()
}

#[tokio::test]
async fn native_provider_directory_activates_a_managed_key_route_and_restores_its_dormant_entry() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Provider activation</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[FLASH]).await;
    let mut initial = raw_host_command(profile.path(), frontend.path(), "unused");
    controlled(&mut initial);
    initial.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1").current_dir(frontend.path());
    let (child, origin) = start_command(initial).await;
    let before = directory(&origin).await;
    assert_eq!(before["active"], false);
    assert_eq!(before["declared"], false);
    for (id, specification) in [
        (
            " ",
            json!({"api":"openai-completions","baseURL":endpoint,"models":[{"id":MODEL_ID}]}),
        ),
        (
            "deepseek",
            json!({"baseURL":"http://127.0.0.1/{account}/v1"}),
        ),
    ] {
        let rejected = rpc(
            &origin,
            "settings.mutate",
            "invalid-provider",
            json!({"ns":"llm-pi-ai","expectedRevision":0,
            "ops":[{"op":"set","path":["providers",id],"value":specification}]}),
        )
        .await;
        assert_eq!(rejected["error"]["code"], "settings-rejected", "{rejected}");
        assert!(!profile.path().join("settings.yaml").exists());
    }
    stop(child).await;
    fixture_title_composition(profile.path());
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let secret = "fixture-managed-api-key";
    let stored = rpc(
        &origin,
        "credentials.set",
        "key",
        json!({"ref":"DEEPSEEK_API_KEY","value":secret}),
    )
    .await;
    assert_eq!(stored["ok"], true, "{stored}");
    let activated = mutate(
        &origin,
        json!({"baseURL":endpoint,"displayName":"Managed DeepSeek"}),
        false,
    )
    .await;
    assert_eq!(activated["ok"], true, "{activated}");
    let active = directory(&origin).await;
    assert_eq!(active["active"], true);
    assert_eq!(active["declared"], false);
    assert_eq!(active["displayName"], "Managed DeepSeek");
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":frontend.path()}),
    )
    .await;
    let session = &created["value"]["sessionId"];
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "choose",
            json!({"sessionId":session,"provider":"deepseek","model":FLASH})
        )
        .await["ok"],
        true
    );
    assert_eq!(rpc(&origin,"session.prompt","prompt",json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":"check managed credential"}]})).await["ok"],true);
    let call = next_call(&mut calls).await;
    assert_eq!(
        call.authorization.as_deref(),
        Some("Bearer fixture-managed-api-key")
    );
    super::reasoning::reply(&call, "openai-completions").await;
    drop(call);
    timeout(WAIT, async {
        loop {
            let history = rpc(
                &origin,
                "session.history",
                "history",
                json!({"sessionId":session}),
            )
            .await;
            if history_events(&history)
                .last()
                .is_some_and(|event| event["type"] == "turn/end")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let removed = mutate(&origin, Value::Null, true).await;
    assert_eq!(removed["ok"], true, "{removed}");
    let after = directory(&origin).await;
    assert_eq!(before, after);
    for response in [&before, &activated, &active, &created, &removed, &after] {
        assert!(!response.to_string().contains(secret));
    }
    let rows =
        json!({"before":before,"active":active,"after":after,"managedSecretDisclosed":false});
    assert_eq!(
        rows,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-provider-activation.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn native_headless_resolves_explicit_stored_scoped_and_ambient_keys_in_order() {
    let project = tempfile::tempdir().unwrap();
    let mut rows = Vec::new();
    for scenario in [
        "stored",
        "explicit",
        "scoped",
        "managed",
        "inherited",
        "custom",
    ] {
        let profile = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        let provider = if scenario == "custom" {
            "custom"
        } else {
            "deepseek"
        };
        let mut record = json!({"kind":"api-key","key":"fixture-stored"});
        let mut settings = json!({});
        let mut refs = json!({"DEEPSEEK_API_KEY":"fixture-managed",EXPLICIT:"fixture-explicit"});
        if scenario == "scoped" {
            record = json!({"kind":"api-key","env":{"DEEPSEEK_API_KEY":"fixture-scoped"}});
        }
        if scenario == "explicit" {
            settings["apiKeyEnv"] = json!(EXPLICIT);
        }
        let records = if ["managed", "inherited"].contains(&scenario) {
            json!({})
        } else {
            json!({(format!("llm-pi-ai/{provider}")):record})
        };
        if scenario == "custom" {
            refs = json!({"CUSTOM_API_KEY":"unused-value"});
        }
        seed(
            profile.path(),
            provider,
            &endpoint,
            &settings,
            records,
            refs,
        );
        private_document(
            &profile.path().join(".env"),
            "DEEPSEEK_API_KEY=fixture-user-env\n",
        );
        let mut command = headless(profile.path(), project.path(), "unused");
        controlled(&mut command);
        if scenario == "inherited" {
            command.env("DEEPSEEK_API_KEY", "fixture-inherited");
        }
        let child = command.arg("resolve credential").spawn().unwrap();
        let call = next_call(&mut calls).await;
        let expected = match scenario {
            "stored" | "custom" => "fixture-stored",
            "explicit" => "fixture-explicit",
            "scoped" => "fixture-scoped",
            "managed" => "fixture-managed",
            "inherited" => "fixture-inherited",
            _ => unreachable!(),
        };
        assert_eq!(
            call.authorization.as_deref(),
            Some(format!("Bearer {expected}").as_str())
        );
        super::reasoning::reply(&call, "openai-completions").await;
        drop(call);
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        assert_eq!(output.stdout, b"Reasoning configured.\n");
        rows.push(json!([scenario, "completed"]));
    }
    assert_eq!(
        json!(rows),
        json!([
            ["stored", "completed"],
            ["explicit", "completed"],
            ["scoped", "completed"],
            ["managed", "completed"],
            ["inherited", "completed"],
            ["custom", "completed"]
        ])
    );
}

#[tokio::test]
async fn native_headless_never_replaces_a_stored_grant_or_missing_explicit_reference_with_ambient_auth(
) {
    let project = tempfile::tempdir().unwrap();
    for grant in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        let specification = if grant {
            json!({})
        } else {
            json!({"apiKeyEnv":"HYDRA_PROVIDER_MISSING_KEY"})
        };
        let record = if grant {
            json!({"kind":"grant","payload":{"type":"oauth","access":"fixture-private-grant"}})
        } else {
            json!({"kind":"api-key","key":"fixture-private-record"})
        };
        seed(
            profile.path(),
            "deepseek",
            &endpoint,
            &specification,
            json!({"llm-pi-ai/deepseek":record}),
            json!({"DEEPSEEK_API_KEY":"fixture-private-ambient"}),
        );
        let mut command = headless(profile.path(), project.path(), "unused");
        controlled(&mut command);
        let output = finish(command.arg("refuse identity fallback").spawn().unwrap()).await;
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!error.contains("fixture-private"), "{error}");
        if grant {
            assert!(error.contains("native account adapter"), "{error}");
        }
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn native_anthropic_ambient_auth_preserves_header_kind_and_refuses_unported_oauth() {
    let project = tempfile::tempdir().unwrap();
    let mut rows = Vec::new();
    for mode in [
        "bearer",
        "api-key",
        "alias",
        "repoint",
        "oauth",
        "malformed",
    ] {
        let profile = tempfile::tempdir().unwrap();
        let api = if mode == "repoint" {
            "openai-completions"
        } else {
            "anthropic-messages"
        };
        let path = if mode == "repoint" {
            "/v1/chat/completions"
        } else {
            "/v1/messages"
        };
        let (endpoint, mut calls) = start_model_at(&[MODEL_ID], path).await;
        let mut refs = json!({"ANTHROPIC_API_KEY":"fixture-api-key"});
        if ["bearer", "repoint"].contains(&mode) {
            refs["ANTHROPIC_AUTH_TOKEN"] = json!("fixture-bearer");
        }
        if mode == "alias" {
            refs["ANTHROPIC_OAUTH_TOKEN"] = json!("fixture-alias-key");
        }
        if mode == "oauth" {
            refs["ANTHROPIC_OAUTH_TOKEN"] = json!("sk-ant-oat-fixture-private");
        }
        if mode == "malformed" {
            refs["ANTHROPIC_AUTH_TOKEN"] = json!("fixture-private\ninvalid");
        }
        seed(
            profile.path(),
            "anthropic",
            &endpoint,
            &json!({"api":api,"models":[{"id":MODEL_ID,"maxTokens":256}]}),
            json!({}),
            refs,
        );
        let mut command = headless(profile.path(), project.path(), "unused");
        controlled(&mut command);
        let child = command.arg("check auth transport").spawn().unwrap();
        if ["oauth", "malformed"].contains(&mode) {
            let output = finish(child).await;
            assert_eq!(output.status.code(), Some(1));
            assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-private"));
            assert!(calls.try_recv().is_err());
            rows.push(json!([mode, "refused"]));
            continue;
        }
        let call = next_call(&mut calls).await;
        let bearer = ["bearer", "repoint"].contains(&mode);
        assert_eq!(
            call.authorization.as_deref(),
            bearer.then_some("Bearer fixture-bearer")
        );
        assert_eq!(
            call.api_key.as_deref(),
            if bearer {
                None
            } else if mode == "alias" {
                Some("fixture-alias-key")
            } else {
                Some("fixture-api-key")
            }
        );
        assert_eq!(
            call.api_version.as_deref(),
            (api == "anthropic-messages").then_some("2023-06-01")
        );
        super::reasoning::reply(&call, api).await;
        drop(call);
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        rows.push(json!([
            mode,
            if bearer { "authorization" } else { "x-api-key" }
        ]));
    }
    assert_eq!(
        json!(rows),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-provider-auth.json"))
            .unwrap()
    );
}

#[tokio::test]
async fn native_anthropic_replay_does_not_cross_auth_header_kinds_with_the_same_secret() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Auth replay scope</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
    let settings = json!({"models":[{"id":MODEL_ID,"maxTokens":512}]});
    seed(
        profile.path(),
        "anthropic",
        &endpoint,
        &settings,
        json!({}),
        json!({"ANTHROPIC_API_KEY":"fixture-same-secret"}),
    );
    let mut command = headless(profile.path(), project.path(), "unused");
    controlled(&mut command);
    let child = command.arg("save signed history").spawn().unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(first.api_key.as_deref(), Some("fixture-same-secret"));
    first.event(json!({"type":"message_start","message":{"id":"msg_scope","type":"message","role":"assistant","content":[]}})).await;
    first.event(json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"Private signed thought.","signature":"fixture-header-signature"}})).await;
    first
        .event(json!({"type":"content_block_stop","index":0}))
        .await;
    first.event(json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"Visible history."}})).await;
    first
        .event(json!({"type":"content_block_stop","index":1}))
        .await;
    first
        .event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}))
        .await;
    first.event(json!({"type":"message_stop"})).await;
    drop(first);
    assert_eq!(finish(child).await.status.code(), Some(0));
    let session = saved_session(profile.path(), &endpoint).await.0;
    seed(
        profile.path(),
        "anthropic",
        &endpoint,
        &settings,
        json!({}),
        json!({"ANTHROPIC_AUTH_TOKEN":"fixture-same-secret"}),
    );
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(rpc(&origin,"session.prompt","continue",json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":"continue visible history"}]})).await["ok"],true);
    let second = next_call(&mut calls).await;
    assert_eq!(
        second.authorization.as_deref(),
        Some("Bearer fixture-same-secret")
    );
    assert!(second.api_key.is_none());
    let payload = second.payload.to_string();
    assert!(payload.contains("Visible history."));
    assert!(!payload.contains("fixture-header-signature"));
    assert!(!payload.contains("Private signed thought."));
    super::reasoning::reply(&second, "anthropic-messages").await;
    drop(second);
    stop(child).await;
}
