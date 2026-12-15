//! Keep held auxiliary Codex work independent of the conversation's socket and continuation.

use super::*;
use crate::chat::title_llm as titles;

#[tokio::test]
async fn a_held_title_socket_does_not_block_or_replace_the_conversation_socket() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Independent Codex purposes</title>",
    )
    .unwrap();
    let (endpoint, mut main_calls) = start_model().await;
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "websocket-cached", &["alice"]);
    let file = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    settings["plugins"] = json!({"enabled":{
        "hydra-native:session-title-first-prompt-llm":true,
        "hydra-native:session-title-all-prompts-llm":false
    }});
    settings["session-title-first-prompt-llm"] = json!({"provider":"chatgpt","model":MODEL_ID});
    settings["llm-pi-ai"] = json!({"providers":{"fixture-main":{
        "api":"openai-completions","baseURL":endpoint.strip_suffix("/chat/completions").unwrap(),
        "retryPolicy":{"mode":"normal","maxRetries":0},"models":[{"id":MODEL_ID}]
    }}});
    settings["agent-default-model"] = json!({"provider":"fixture-main","model":MODEL_ID});
    private_document(&file, &settings.to_string());
    let credentials = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let mut command = host_command(profile.path(), web.path(), "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    let (child, origin) = start_command(command).await;
    let id = "held-codex-title";
    titles::create(&origin, web.path(), id).await;
    let mut mux = socket(&origin, "events.mux").await;
    titles::submit(&origin, id, "Start on the generic provider.").await;
    let generic = titles::next(&mut main_calls).await;
    let title = next(&mut server).await;
    assert!(
        title.raw.is_some(),
        "the auxiliary call uses the strict socket transport"
    );
    assert_eq!(title.model.payload["instructions"], titles::TITLE_SYSTEM);
    assert_eq!(
        title.model.payload["reasoning"],
        json!({"effort":"none","summary":"off"})
    );
    assert_eq!(title.model.headers["session-id"], id);
    assert_eq!(title.model.payload["prompt_cache_key"], id);
    let title_connection = title.connection;
    generic.answer("Generic main response.").await;
    titles::ended(&mut mux).await;
    assert!(!title.model.response.is_closed());

    let selected = rpc(
        &origin,
        "session.selectModel",
        "codex-main",
        json!({"sessionId":id,"provider":"chatgpt","model":MODEL_ID}),
    )
    .await;
    assert_eq!(selected["ok"], true, "{selected}");
    titles::submit(&origin, id, "Switch the conversation to Codex.").await;
    let main = next(&mut server).await;
    assert!(main.raw.is_some());
    assert_ne!(
        main.connection, title_connection,
        "a held title cannot occupy the conversation's socket slot"
    );
    assert_eq!(main.model.headers["session-id"], id);
    assert_eq!(main.model.payload["prompt_cache_key"], id);
    assert!(main.model.payload.get("previous_response_id").is_none());
    assert_ne!(main.model.payload["instructions"], titles::TITLE_SYSTEM);
    assert!(!title.model.response.is_closed());
    let main_connection = main.connection;
    answer(&main, "conversation", "Codex main response.").await;
    drop(main);
    titles::ended(&mut mux).await;

    answer(&title, "auxiliary", "Independent auxiliary title").await;
    drop(title);
    titles::wait_events(&origin, id, |events| titles::title_rows(events).len() == 2).await;
    assert_eq!(
        timeout(WAIT, server.closed.recv()).await.unwrap(),
        Some(title_connection)
    );

    titles::submit(&origin, id, "Continue on the conversation socket.").await;
    let continued = next(&mut server).await;
    assert!(continued.raw.is_some());
    assert_eq!(continued.connection, main_connection);
    assert_eq!(
        continued.model.payload["previous_response_id"],
        "resp_conversation"
    );
    assert_eq!(
        continued.model.payload["input"],
        json!([{"role":"user","content":"Continue on the conversation socket."}])
    );
    assert_eq!(continued.model.headers["session-id"], id);
    assert_eq!(continued.model.payload["prompt_cache_key"], id);
    answer(&continued, "continued", "Conversation cache retained.").await;
    drop(continued);
    titles::ended(&mut mux).await;
    let events = history_events(&titles::read(&origin, id).await);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "assistant/message")
            .count(),
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "session/title-llm-request")
            .count(),
        1
    );
    assert_eq!(
        titles::title_rows(&events)[1]["data"]["title"],
        "Independent auxiliary title"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "llm/call-start"
                && event["data"]["purpose"] == "conversation")
            .count(),
        3
    );
    assert_eq!(server.upgrades.load(Ordering::Relaxed), 2);
    assert!(server.calls.try_recv().is_err() && main_calls.try_recv().is_err());
    stop(child).await;
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        credentials
    );
}
