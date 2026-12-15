//! Saved package-inventory opt-ins cannot add metadata to dedicated Messages requests.

use super::*;

#[tokio::test]
async fn deepseek_messages_ignore_removed_package_inventory_settings_and_assets_after_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = server().await;
    configure(profile.path(), &format!("{endpoint}/anthropic"), json!({}));
    let settings = profile.path().join("settings.yaml");
    let mut saved: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    saved["plugins"] = json!({"enabled":{
        "hydra-native:plugin-package-inventory-deepseek":true,
        "hydra-native:session-log-deepseek":true
    }});
    saved["plugin-package-inventory-deepseek"] = json!({"enabled":true});
    saved["session-log-deepseek"] = json!({"enabled":true,"maxBytes":8*1024*1024});
    private_document(&settings, &saved.to_string());
    fs::write(
        web.path().join("native-plugin-packages.json"),
        json!({"formatVersion":1,"packages":[{
            "name":"@fixture/private-package-marker","version":"1.2.3","rev":"000000000000"
        }]})
        .to_string(),
    )
    .unwrap();
    let id = "removed-package-inventory";
    for turn in 1..=2 {
        let (child, origin) = launch(profile.path(), web.path(), true).await;
        if turn == 1 {
            create(&origin, work.path(), id).await;
        }
        let text = format!("Preserve the conversation on turn {turn}.");
        submit(&origin, id, &text, false).await;
        let call = next(&mut calls, "/anthropic/v1/messages").await.stream();
        no_session_log(&call.payload);
        assert!(!call
            .payload
            .to_string()
            .contains("@fixture/private-package-marker"));
        assert_eq!(call.headers["x-deepseek-harness-session-id"], id);
        assert!(message_blocks(&call.payload)
            .iter()
            .any(|block| block["type"] == "text" && block["text"] == text));
        if turn == 2 {
            assert!(message_blocks(&call.payload).iter().any(
                |block| block["type"] == "text" && block["text"] == "Package metadata omitted."
            ));
        }
        finish_message(call, "Package metadata omitted.").await;
        let events = ended(&origin, id, turn, "completed").await;
        assert!(!events.iter().any(|event| event["type"]
            == "session-log-deepseek/delivery-accepted"
            || event.to_string().contains("dsh_plugin_packages")));
        stop(child).await;
    }
    assert!(calls.try_recv().is_err());
}
