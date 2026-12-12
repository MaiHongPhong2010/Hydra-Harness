//! Exercise fallback and user title writes through the native application.

use super::*;

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}
async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
async fn history(origin: &str, id: &str) -> Vec<Value> {
    history_events(
        &rpc(
            origin,
            "session.history",
            "history",
            json!({"sessionId":id}),
        )
        .await,
    )
}

#[tokio::test]
async fn title_fallback_and_live_rename_share_the_writer_and_survive_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native titles</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let id = created["value"]["sessionId"].as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    let text = "\u{1b}[31mXin chào thế giới một hai ba\u{1b}[0m";
    assert_eq!(
        rpc(&origin, "session.prompt", "first", prompt(id, text)).await["ok"],
        true
    );
    let first = next(&mut calls).await;
    let messages = first.payload["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .find(|message| message["role"] == "user")
            .unwrap()["content"],
        text
    );
    let before = history(&origin, id).await;
    let header = before
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .find(|message| message["role"] == "system")
            .unwrap()["content"],
        header["data"]["header"]["system"]
    );
    let fallback = before
        .iter()
        .find(|row| row["type"] == "session/title")
        .unwrap();
    assert_eq!(
        fallback["data"],
        json!({"title":"Xin chào thế giới một","messageSeqs":[before.iter().find(|row|row["type"]=="user/message").unwrap()["seq"]],"source":{"kind":"fallback"}})
    );
    assert!(fallback.get("surfaceOp").is_none());
    let renamed = rpc(
        &origin,
        "session.rename",
        "rename",
        json!({"sessionId":id,"title":" \u{1b}]0;hidden\u{7}\u{202e}Tên\t riêng\n của tôi "}),
    )
    .await;
    assert_eq!(renamed["ok"], true, "{renamed}");
    assert_eq!(renamed["value"]["title"], "Tên riêng của tôi");
    first.answer("First answer.").await;
    ended(&mut mux).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "next",
            prompt(id, "a later human message")
        )
        .await["ok"],
        true
    );
    let second = next(&mut calls).await;
    assert!(!second.payload.to_string().contains("Tên riêng của tôi"));
    second.answer("Second answer.").await;
    ended(&mut mux).await;
    let events = history(&origin, id).await;
    let titles: Vec<_> = events
        .iter()
        .filter(|row| row["type"] == "session/title")
        .collect();
    assert_eq!(titles.len(), 2);
    assert_eq!(titles[1]["seq"], renamed["value"]["seq"]);
    assert_eq!(titles[1]["data"]["messageSeqs"], json!([]));
    let snapshot = json!({"fallback":titles[0]["data"]["title"],"rename":titles[1]["data"],"wireTitleVisible":false});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-session-titles.json"))
            .unwrap()
    );
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let restored = rpc(
        &origin,
        "session.history",
        "restored",
        json!({"sessionId":id}),
    )
    .await;
    assert_eq!(
        restored["value"]["projections"]["values"]["title"],
        "Tên riêng của tôi"
    );
    let list = rpc(&origin, "session.list", "list", json!({})).await;
    assert_eq!(
        list["value"]["items"][0]["projections"]["values"]["title"],
        "Tên riêng của tôi"
    );
    assert_eq!(
        rpc(
            &origin,
            "session.rename",
            "empty",
            json!({"sessionId":id,"title":"\u{1b}]unterminated"})
        )
        .await["error"]["code"],
        "title-invalid"
    );
    assert_eq!(history(&origin, id).await.len(), events.len());
    stop(child).await;
}

#[tokio::test]
async fn a_blank_chat_can_be_named_without_spending_and_title_limits_validate() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Blank title</title>").unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        "session-title:\n  fallbackMaxWords: 2\n  fallbackMaxBytes: 8\n  maxTitleBytes: 8\n",
    );
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let id = created["value"]["sessionId"].as_str().unwrap();
    let renamed = rpc(
        &origin,
        "session.rename",
        "blank",
        json!({"sessionId":id,"title":"😀😀😀"}),
    )
    .await;
    assert_eq!(renamed["value"]["title"], "😀😀");
    assert!(calls.try_recv().is_err());
    let events = history(&origin, id).await;
    assert!(!events.iter().any(|row| row["type"] == "turn/start"));
    for invalid in [json!(0), json!(1.5), json!(9), Value::Null] {
        let rejected=rpc(&origin,"settings.mutate","bad-limit",json!({"ns":"session-title","ops":[{"op":"set","path":["fallbackMaxBytes"],"value":invalid}]})).await;
        assert_eq!(rejected["error"]["code"], "settings-rejected");
    }
    stop(child).await;
}

#[tokio::test]
async fn fallback_waits_for_visible_human_text_and_joins_its_text_blocks() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Human title inputs</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let id = created["value"]["sessionId"].as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "control",
            prompt(id, "\u{1b}]hidden")
        )
        .await["ok"],
        true
    );
    next(&mut calls)
        .await
        .answer("Control-only input received.")
        .await;
    ended(&mut mux).await;
    assert!(!history(&origin, id)
        .await
        .iter()
        .any(|event| event["type"] == "session/title"));
    let input = json!({"sessionId":id,"mode":"queue","content":[
        {"type":"text","text":"\u{1b}[31mMột\u{1b}[0m"},
        {"type":"text","text":"hai ba bốn năm sáu"}
    ]});
    assert_eq!(
        rpc(&origin, "session.prompt", "visible", input).await["ok"],
        true
    );
    next(&mut calls)
        .await
        .answer("Visible human input received.")
        .await;
    ended(&mut mux).await;
    let events = history(&origin, id).await;
    let humans: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .collect();
    assert_eq!(humans.len(), 2);
    let titles: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "session/title")
        .collect();
    assert_eq!(titles.len(), 1);
    assert_eq!(
        titles[0]["data"],
        json!({"title":"Một hai ba bốn năm","messageSeqs":[humans[1]["seq"]],"source":{"kind":"fallback"}})
    );
    stop(child).await;
}

#[tokio::test]
async fn title_sources_in_complete_records_are_validated_without_repair() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Title replay</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = jsonrpc::Peer::start("jsonrpc", profile.path(), &endpoint);
    peer.send(1, "initialize", json!({"cwd":web.path()})).await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(2,"session/prompt",json!({"sessionId":"title-corruption","contentBlocks":[{"type":"text","text":"human title source"}]})).await;
    next(&mut calls).await.answer("Saved.").await;
    loop {
        let frame = peer.frame().await;
        if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
            break;
        }
    }
    peer.eof().await;
    let path = transcript_path(profile.path(), "title-corruption");
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let rows: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for value in [json!([]), json!([999999]), json!([0, 0])] {
        let mut invalid = rows.clone();
        let title = invalid
            .iter_mut()
            .find(|row| row["type"] == "session/title")
            .unwrap();
        title["data"]["messageSeqs"] = value;
        let bytes: Vec<_> = invalid.into_iter().flat_map(checksummed_frame).collect();
        fs::write(&path, &bytes).unwrap();
        let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
        assert_ne!(
            rpc(
                &origin,
                "session.history",
                "invalid",
                json!({"sessionId":"title-corruption"})
            )
            .await["ok"],
            true
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        stop(child).await;
    }
}
