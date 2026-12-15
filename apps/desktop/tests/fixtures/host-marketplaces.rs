//! Exercise the Settings marketplace RPCs against a disposable native Host and its persistent profile.

use super::*;

async fn call(origin: &str, method: &str, args: Value) -> Value {
    let name = format!("pluginInventory/{method}");
    let result = rpc(origin, &name, "marketplace", json!({"args":args})).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

fn fixture(root: &Path, manifest: &str, catalog: &str, name: &str, source: Value) {
    let bundle = root.join("plugins").join(name);
    fs::create_dir_all(bundle.join(manifest)).unwrap();
    fs::write(
        bundle.join(manifest).join("plugin.json"),
        json!({"name":name,"version":"1.2.0"}).to_string(),
    )
    .unwrap();
    fs::create_dir_all(bundle.join("skills").join(name)).unwrap();
    fs::write(
        bundle.join("skills").join(name).join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Fixture skill\n---\nTest instructions.\n"),
    )
    .unwrap();
    fs::create_dir_all(root.join(catalog).parent().unwrap()).unwrap();
    fs::write(
        root.join(catalog),
        json!({"plugins":[
            {"name":name,"source":source},
            {"name":"unavailable","source":{"source":"command","command":"never-run"}},
            {"name":"outside","source":"../outside"}
        ]})
        .to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn marketplace_sources_install_disabled_and_cascade_across_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let claude = tempfile::tempdir().unwrap();
    let codex = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Marketplace</title>").unwrap();
    fixture(
        claude.path(),
        ".claude-plugin",
        ".claude-plugin/marketplace.json",
        "writing",
        json!("./plugins/writing"),
    );
    fixture(
        codex.path(),
        ".codex-plugin",
        ".agents/plugins/api_marketplace.json",
        "review",
        json!({"source":"local","path":"./plugins/review"}),
    );
    fs::write(
        codex.path().join(".agents/plugins/marketplace.json"),
        json!({"plugins":[{"name":"main","source":"./plugins/main"}]}).to_string(),
    )
    .unwrap();
    let (endpoint, _calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(
        call(&origin, "listMarketplaces", json!({})).await,
        json!({"marketplaces":[]})
    );
    for path in [claude.path(), codex.path()] {
        call(
            &origin,
            "addMarketplace",
            json!({"request":{"source":path}}),
        )
        .await;
    }
    let sources = call(&origin, "listMarketplaces", json!({})).await;
    let rows = &sources["marketplaces"];
    assert_eq!(rows.as_array().unwrap().len(), 2);
    let mut installed = Vec::new();
    for (index, name) in ["writing", "review"].into_iter().enumerate() {
        let view = call(
            &origin,
            "importPlugin",
            json!({"source":{"source":rows[index]["source"],"plugin":name}}),
        )
        .await;
        let entry = view["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap();
        installed.push(json!({"name":entry["name"],"status":entry["lifecycle"],"version":entry["version"],"kind":entry["source"]["kind"],"skills":entry["skills"]}));
    }
    for name in ["outside", "unavailable", "missing"] {
        let result = rpc(
            &origin,
            "pluginInventory/importPlugin",
            "rejected",
            json!({"args":{"source":{"source":rows[0]["source"],"plugin":name}}}),
        )
        .await;
        assert_eq!(result["ok"], false);
    }
    let source = &rows[0]["source"];
    for state in [false, true] {
        call(
            &origin,
            "setMarketplaceEnabled",
            json!({"request":{"source":source,"enabled":state}}),
        )
        .await;
        let inventory = call(&origin, "infoPlugin", json!({"identityOrName":"writing"})).await;
        assert_eq!(inventory["enabled"], state);
    }
    stop(child).await;
    fs::remove_file(claude.path().join(".claude-plugin/marketplace.json")).unwrap();
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let restarted = call(&origin, "listMarketplaces", json!({})).await;
    let enabled = call(&origin, "infoPlugin", json!({"identityOrName":"writing"})).await;
    let unchanged = call(&origin, "infoPlugin", json!({"identityOrName":"review"})).await;
    call(&origin, "removeMarketplace", json!({"source":source})).await;
    let retained = call(&origin, "listImportedPlugins", json!({})).await;
    assert_eq!(retained["plugins"].as_array().unwrap().len(), 1);
    let removed = call(&origin, "removePlugin", json!({"identityOrName":"review"})).await;
    let actual = json!({
        "catalogs":[rows[0]["pluginNames"],rows[1]["pluginNames"]],
        "installed":installed,
        "restart":[restarted["marketplaces"][0]["status"],restarted["marketplaces"][1]["status"]],
        "enabledAtRestart":[enabled["initialEnabled"],unchanged["initialEnabled"]],
        "afterSourceRemoval":retained["plugins"][0]["name"],
        "afterUninstall":removed["plugins"],
    });
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-marketplaces.json"))
            .unwrap()
    );
    stop(child).await;
}
