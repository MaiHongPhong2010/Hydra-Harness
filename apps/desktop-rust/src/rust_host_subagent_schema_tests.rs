//! Pin named model schemas independently of persisted legacy argument handling.

use super::*;

fn config() -> Config {
    Config::parse(
        &json!({}),
        &json!({}),
        &json!({}),
        &json!({}),
        &json!({}),
        &json!({}),
    )
    .unwrap()
}

#[test]
fn named_delegation_omits_legacy_execution_flags_from_model_schemas() {
    let config = config();
    for tool in [Tool::Spawn, Tool::Fork] {
        let schema = tool.schema(&config);
        assert_eq!(schema["parameters"]["properties"]["name"]["type"], "string");
        assert_eq!(
            schema["parameters"]["required"],
            json!(["description", "prompt"])
        );
        assert!(schema["parameters"]["properties"]
            .get("run_in_background")
            .is_none());
        assert_eq!(schema["parameters"]["additionalProperties"], false);
    }
    assert_eq!(config.spawn.background, Mode::Continuable);
    assert_eq!(config.fork.background, Mode::OneShot);
    assert!(config.spawn.enable_background && config.fork.enable_background);
}

#[test]
fn controls_advertise_shared_agent_names_and_whole_tree_discovery() {
    let config = config();
    for tool in [Tool::Send, Tool::Interrupt] {
        let schema = tool.schema(&config);
        assert_eq!(
            schema["parameters"]["properties"]["agent"]["type"],
            "string"
        );
        assert!(schema["parameters"]["properties"]
            .get("subagent_id")
            .is_none());
        assert!(schema["parameters"]["properties"].get("agent_id").is_none());
        assert_eq!(schema["parameters"]["required"][0], "agent");
    }
    let schema = Tool::List.schema(&config);
    assert_eq!(schema["parameters"]["properties"], json!({}));
    assert_eq!(schema["parameters"]["required"], json!([]));
    let description = schema["description"].as_str().unwrap();
    assert!(description.contains("inactive does not indicate task completion"));
    for diagnostic in ["corrupt", "unsupported", "unavailable"] {
        assert!(description.contains(diagnostic));
    }
}

#[test]
fn wait_schema_owns_no_target_and_preserves_exact_caller_availability() {
    let config = config();
    let schema = Tool::Wait.schema(&config);
    assert_eq!(schema["name"], "wait_agent");
    let timeout = &schema["parameters"]["properties"]["timeout_ms"];
    assert_eq!(timeout["type"], "integer");
    assert_eq!(timeout["minimum"], 10000);
    assert_eq!(timeout["maximum"], 3600000);
    assert_eq!(
        schema["parameters"]["properties"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(schema["parameters"]["required"], json!([]));
    for mode in [None, Some(Mode::OneShot), Some(Mode::Continuable)] {
        assert!(Tool::Wait.available(mode));
    }
    assert_eq!(Tool::ALL.len(), 7);
    assert!(!Tool::Report.available(None));
}

#[test]
fn configured_delegate_names_cannot_shadow_inbox_wait() {
    for slot in [0, 1] {
        let mut arguments = [json!({}), json!({})];
        arguments[slot] = json!({"toolName":"wait_agent"});
        assert!(Config::parse(
            &json!({}),
            &json!({}),
            &json!({}),
            &arguments[0],
            &arguments[1],
            &json!({})
        )
        .is_err());
    }
}

#[test]
fn catalog_keeps_unsupported_branches_visible_without_admitting_their_descriptors() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("sessions")).unwrap();
    let store = Store::open(home.path()).unwrap();
    let mut header = Header::child(
        "future-child".into(),
        "fixture-workspace".into(),
        1,
        "root".into(),
        None,
        1,
        0,
        Some("subagent".into()),
    );
    let descriptor = json!({"version":99,"mode":"future-mode","provider":"future"});
    store
        .create_seeded(
            &header,
            1,
            &[],
            &[
                ("turn/start", json!({"turn":1}), json!({})),
                ("subagent/descriptor", descriptor.clone(), json!({})),
            ],
        )
        .unwrap();
    assert_eq!(
        catalog(home.path(), "root", &HashSet::new()).unwrap(),
        vec![json!({"kind":"diagnostic","id":"future-child","reason":"unsupported"})]
    );
    assert!(Descriptor::decode(&descriptor).unwrap().is_none());
    assert!(child(home.path(), "future-child").is_err());

    header.id = "private-workflow".into();
    store
        .create_seeded(
            &header,
            1,
            &[],
            &[
                (
                    WORKFLOW_MEMBER,
                    json!({"runId":"private"}),
                    json!({"ignorable":true}),
                ),
                ("subagent/descriptor", descriptor, json!({})),
            ],
        )
        .unwrap();
    assert_eq!(
        catalog(home.path(), "root", &HashSet::new()).unwrap().len(),
        1
    );
}
