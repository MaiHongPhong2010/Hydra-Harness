//! Read the real dynamic registry and synchronize browser-owned inspect manifests over public Remote RPC.

use super::*;

fn manifest(id: &str) -> Value {
    json!({"id":id,"description":"Read live fixture Client state","methods":[{"name":"read","description":"Return this provider's current JSON data","inputSchema":{"type":"object","properties":{"root":{"type":"string"}},"additionalProperties":false},"outputSchema":{"description":"Provider-owned JSON data"}}]})
}

async fn launch_inspection() -> (tempfile::TempDir, tempfile::TempDir, Child, String) {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native inspect fixture</title>",
    )
    .unwrap();
    let (endpoint, _calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let (child, origin) = start_command(command).await;
    (profile, web, child, origin)
}

#[tokio::test]
async fn native_cordis_inspection_preserves_real_vacant_dynamic_inventory_and_validates_complete_manifests(
) {
    let (_profile, _web, child, origin) = launch_inspection().await;
    let native = rpc(
        &origin,
        "pluginInventory/list",
        "native",
        json!({"args":{"request":{}}}),
    )
    .await;
    assert_eq!(native["ok"], true, "{native}");
    assert!(!native["value"]["entries"].as_array().unwrap().is_empty());
    let initial = rpc(
        &origin,
        "dynamicCordisRunner/inventory",
        "initial",
        json!({"args":{}}),
    )
    .await;
    assert_eq!(initial, json!({"ok":true,"value":[]}));
    let mut slots = manifest("Slots");
    slots["unknownMetadata"] = json!({"ignored":true});
    slots["methods"][0]["unknownMetadata"] = json!(true);
    let accepted = rpc(
        &origin,
        "dynamicCordisRunner/syncInspectManifest",
        "sync",
        json!({"args":{"providers":[slots,manifest("Theme")]}}),
    )
    .await;
    assert_eq!(accepted, json!({"ok":true,"value":null}));
    let mut invalid_method = manifest("Broken");
    invalid_method["methods"][0]["inputSchema"] = json!({"type":"object","patternProperties":{}});
    let mut duplicate_method = manifest("Duplicated");
    let repeated_method = duplicate_method["methods"][0].clone();
    duplicate_method["methods"]
        .as_array_mut()
        .unwrap()
        .push(repeated_method);
    let mut errors = Vec::new();
    for providers in [
        json!([manifest("Slots"), manifest("Slots")]),
        json!([manifest("\u{feff}")]),
        json!([{"id":"missing-fields"}]),
        json!([invalid_method]),
        json!([duplicate_method]),
    ] {
        let result = rpc(
            &origin,
            "dynamicCordisRunner/syncInspectManifest",
            "invalid",
            json!({"args":{"providers":providers}}),
        )
        .await;
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["error"]["code"], "internal");
        errors.push(result["error"]["code"].clone());
    }
    let replaced = rpc(
        &origin,
        "dynamicCordisRunner/syncInspectManifest",
        "replace",
        json!({"args":{"providers":[manifest("New complete snapshot")]}}),
    )
    .await;
    assert_eq!(replaced, json!({"ok":true,"value":null}));
    let cleared = rpc(
        &origin,
        "dynamicCordisRunner/syncInspectManifest",
        "clear",
        json!({"args":{"providers":[]}}),
    )
    .await;
    assert_eq!(cleared, json!({"ok":true,"value":null}));
    let final_inventory = rpc(
        &origin,
        "dynamicCordisRunner/inventory",
        "final",
        json!({"args":{}}),
    )
    .await;
    assert_eq!(final_inventory, initial);
    let observed = json!({"initialInventory":initial,"manifestAccepted":accepted,"invalidManifestCodes":errors,"replacementAccepted":replaced,"explicitEmptyManifestAccepted":cleared,"finalInventory":final_inventory,"nativeInventoryRemainsSeparate":!native["value"]["entries"].as_array().unwrap().is_empty()});
    stop(child).await;
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-inspection.json");
    let expected: Value = serde_json::from_str(&fs::read_to_string(golden).unwrap()).unwrap();
    assert_eq!(
        observed,
        expected,
        "ACTUAL native-inspection.json\n{}\nEND ACTUAL native-inspection.json",
        serde_json::to_string_pretty(&observed).unwrap()
    );
}

#[tokio::test]
async fn native_cordis_remote_named_arguments_and_uncomposed_methods_refuse_explicitly() {
    let (_profile, _web, child, origin) = launch_inspection().await;
    for payload in [
        json!({}),
        json!({"args":[]}),
        json!({"args":{},"extra":true}),
        json!({"args":{"extra":true}}),
    ] {
        let result = rpc(
            &origin,
            "dynamicCordisRunner/inventory",
            "invalid-args",
            payload,
        )
        .await;
        assert_eq!(result["error"]["code"], "bad-request", "{result}");
    }
    for payload in [
        json!({"args":{}}),
        json!({"args":{"providers":null}}),
        json!({"args":{"providers":[],"extra":true}}),
    ] {
        let result = rpc(
            &origin,
            "dynamicCordisRunner/syncInspectManifest",
            "invalid-manifest-args",
            payload,
        )
        .await;
        assert_eq!(result["ok"], false, "{result}");
    }
    for method in [
        "runHostHalf",
        "getClientCode",
        "resolveRequestRun",
        "settleUserRun",
        "stopFromPanel",
        "reportRenderFailure",
        "reportClientGuardFailure",
        "invoke",
        "undefineFromPanel",
    ] {
        let result = rpc(
            &origin,
            &format!("dynamicCordisRunner/{method}"),
            "unavailable",
            json!({"args":{}}),
        )
        .await;
        assert_eq!(
            result["error"]["code"], "method-unavailable",
            "{method}: {result}"
        );
    }
    let malformed = rpc(
        &origin,
        "dynamicCordisRunner/resolveInspectQuery",
        "invalid-inspect-resolution",
        json!({"args":{}}),
    )
    .await;
    assert_eq!(malformed["error"]["code"], "bad-request", "{malformed}");
    stop(child).await;
}
