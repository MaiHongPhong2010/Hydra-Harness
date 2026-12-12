//! Exercise the migration command against the published profile layout.

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn command(home: &Path, installation: &Path, overlay: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .args(["migrate", "--dry-run", "--home"])
        .arg(home)
        .arg("--installation")
        .arg(installation)
        .arg("--patch")
        .arg(overlay)
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .env("PATH", home.join("node-unavailable"));
    command
}

fn run(home: &Path, installation: &Path, overlay: &Path) -> Output {
    command(home, installation, overlay).output().unwrap()
}

fn run_agents(
    home: &Path,
    installation: &Path,
    overlay: &Path,
    agents: &[(&str, &Path)],
) -> Output {
    let mut command = command(home, installation, overlay);
    for (id, file) in agents {
        command
            .arg("--agent")
            .arg(format!("{id}={}", file.display()));
    }
    command.output().unwrap()
}

#[test]
fn migrate_reports_ordered_effective_plugins_without_evaluating_yaml_or_writing_the_profile() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let profile = home.join("profiles/web");
    let install = temp.path().join("install");
    let bundle = install.join("node_modules/@fixture/base");
    fs::create_dir_all(&profile).unwrap();
    fs::create_dir_all(&bundle).unwrap();
    fs::write(
        bundle.join("package.json"),
        r#"{"hydra":{"bundle":{"patch":"./cordis.patch.yml"}}}"#,
    )
    .unwrap();
    fs::write(
        bundle.join("cordis.patch.yml"),
        r#"
- insert:
  - id: storage
    name: '@hydraharness/harness-session-persistence-jsonl'
    pluginRequired: true
    config:
      root: !!js hydraHomePath('sessions')
  - id: group
    group: true
    config:
      - id: nested
        name: '@fixture/nested'
  - id: untouched
    name: '@fixture/untouched'
    disabled: !!js process.platform === 'win32'
    config:
      unrecognized: !!js '${"sensitive-payload-marker"}'
      string: "!!js not a tag"
"#,
    )
    .unwrap();
    let manifest = r#"{"dependencies":{"@fixture/extra":"1"},"hydra":{"profile":{"bundles":["@fixture/base"],"pluginEnablement":{"nested":false}}}}"#;
    fs::write(profile.join("package.json"), manifest).unwrap();
    let patch = "# Mentioning !!js in a comment does not mark an expression.\n- id: group\n  insert:\n    - id: inserted\n      name: '@fixture/inserted'\n";
    fs::write(profile.join("cordis.patch.yml"), patch).unwrap();
    fs::write(
        home.join("cordis.patch.yml"),
        "- id: inserted\n  disabled: true\n",
    )
    .unwrap();
    let overlay = temp.path().join("overlay.yml");
    fs::write(
        &overlay,
        "- id: inserted\n  disabled: false\n- id: missing\n  disabled: true\n",
    )
    .unwrap();

    let result = run(&home, &install, &overlay);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(!stdout.contains("sensitive-payload-marker"));
    assert!(!stdout.contains("not a tag"));
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["readyForCutover"], false);
    assert_eq!(report["composition"]["planCompiled"], false);
    assert_eq!(report["composition"]["fullyAnalyzed"], false);
    assert_eq!(report["composition"]["agentInputs"], "not-supplied");
    assert!(!report["composition"]["diagnostics"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(report["webRpcMethods"]["preview"]
        .as_array()
        .unwrap()
        .contains(&Value::from("workspace.create")));
    assert!(report["webRpcMethods"]["preview"]
        .as_array()
        .unwrap()
        .contains(&Value::from("settings.describe")));
    for method in [
        "settings.workspaceStatus",
        "settings.setWorkspaceTrust",
        "settings.readInstructions",
        "settings.writeInstructions",
        "settings.listMemories",
        "settings.removeMemory",
        "host.pickDirectory",
        "host.listDirectory",
        "host.createDirectory",
        "host.openPath",
        "session.search",
        "session.delete",
        "session.suggestions",
        "session.fork",
        "session.revise",
        "session.selectVersion",
        "subagent.list",
        "subagent.history",
        "subagent.prompt",
        "subagent.interrupt",
        "agentPreset.copy",
        "agentPreset.openDocument",
        "agentPreset.remove",
    ] {
        assert!(report["webRpcMethods"]["preview"]
            .as_array()
            .unwrap()
            .contains(&Value::from(method)));
    }
    assert!(report["webRpcMethods"]["pending"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(report["knownSessionEventTypes"].as_u64().unwrap() > 0);
    assert_eq!(
        report["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|layer| layer["source"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "bundle:@fixture/base",
            "profile",
            "home",
            "profile-enablement",
            "overlay:1"
        ]
    );
    assert_eq!(
        report["profileDependencies"],
        serde_json::json!(["@fixture/extra"])
    );
    let plugins = report["plugins"].as_array().unwrap();
    assert_eq!(
        plugins
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["storage", "group", "nested", "inserted", "untouched"]
    );
    assert_eq!(plugins[0]["migration"], "native-preview");
    assert_eq!(
        plugins[0]["expressions"][0]["translation"],
        "hydra-home-path"
    );
    assert_eq!(plugins[2]["activation"], "disabled");
    assert_eq!(plugins[3]["scope"], serde_json::json!(["group"]));
    assert_eq!(plugins[3]["activation"], "enabled");
    assert_eq!(plugins[4]["activation"], "conditional");
    assert_eq!(plugins[4]["expressions"].as_array().unwrap().len(), 2);
    assert_eq!(
        plugins[4]["expressions"][1]["translation"],
        "manual-conversion"
    );
    assert_eq!(report["findings"][0]["code"], "target-not-found");
    assert_eq!(
        fs::read_to_string(profile.join("package.json")).unwrap(),
        manifest
    );
    assert_eq!(
        fs::read_to_string(profile.join("cordis.patch.yml")).unwrap(),
        patch
    );
    assert!(!profile.join("cordis.yml").exists());
    assert!(!home.join("sessions").exists());
}

#[test]
fn migrate_refuses_duplicate_mapping_keys_without_printing_input_values() {
    let temp = tempfile::tempdir().unwrap();
    let overlay = temp.path().join("overlay.yml");
    fs::write(&overlay, "- id: secret-marker\n  id: second\n").unwrap();
    let result = run(temp.path(), temp.path(), &overlay);
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(error.contains("duplicate YAML patch mapping key"));
    assert!(!error.contains("secret-marker"));
}

#[test]
fn migrate_refuses_invalid_loader_metadata_without_disclosing_values_or_writing_profiles() {
    let temp = tempfile::tempdir().unwrap();
    let overlay = temp.path().join("overlay.yml");
    for metadata in [
        "inject: [private-value-marker, 42]",
        "isolate: {private-value-marker: false}",
        "intercept: private-value-marker",
    ] {
        let content =
            format!("- insert:\n  - id: service\n    name: '@fixture/service'\n    {metadata}\n");
        fs::write(&overlay, &content).unwrap();
        let result = run(temp.path(), temp.path(), &overlay);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let diagnostic = String::from_utf8(result.stderr).unwrap();
        assert!(diagnostic.contains("metadata"), "{diagnostic}");
        assert!(!diagnostic.contains("private-value-marker"));
        assert_eq!(fs::read_to_string(&overlay).unwrap(), content);
        assert!(!temp.path().join("profiles").exists());
        assert!(!temp.path().join("sessions").exists());
    }
}

fn empty_profile(root: &Path) -> Vec<u8> {
    let profile = root.join("profiles/web");
    fs::create_dir_all(&profile).unwrap();
    let manifest = br#"{"hydra":{"profile":{"bundles":[]}}}"#.to_vec();
    fs::write(profile.join("package.json"), &manifest).unwrap();
    manifest
}

#[test]
fn migrate_analyzes_only_explicit_agent_files_and_reports_redacted_plan_counts() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = empty_profile(temp.path());
    let overlay = temp.path().join("overlay.yml");
    let host = r#"
- insert:
  - {id: runtime, name: 'hydra-native:runtime'}
  - id: group
    name: cordis:group
    group: true
    config:
      - {id: todo, name: 'hydra-native:todo'}
  - id: subagents
    name: 'hydra-native:subagents'
    config:
      namespaces:
        subagent: {maxActivePerTree: 4, maxChildrenPerTree: 8}
        subagent-spawn-in-process: {providerName: worker}
        subagent-fork-in-process: {providerName: archiver}
"#;
    fs::write(&overlay, host).unwrap();
    let agent = temp.path().join("agent.cordis.yml");
    let entries = "- {id: todo, name: '@hydraharness/harness-tool-todo', config: {allowParallelInProgress: true}}\n- {id: delegate, name: '@hydraharness/harness-tool-subagent', config: {provider: worker, toolName: private-tool-marker}}\n";
    fs::write(&agent, entries).unwrap();
    let result = run_agents(temp.path(), temp.path(), &overlay, &[("reviewer", &agent)]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = String::from_utf8(result.stdout).unwrap();
    assert!(!output.contains("private-tool-marker"));
    let report: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["readyForCutover"], false);
    let analysis = &report["composition"];
    assert_eq!(analysis["planCompiled"], true, "{analysis}");
    assert_eq!(analysis["fullyAnalyzed"], false);
    assert_eq!(analysis["agentInputs"], "explicit-files");
    assert_eq!(analysis["agentGraphCount"], 1);
    assert_eq!(analysis["browserTransport"], "unavailable");
    assert_eq!(analysis["sealedClientArtifact"], "not-supplied");
    assert_eq!(analysis["summary"]["hostProviderCount"], 3);
    assert_eq!(analysis["summary"]["agentCount"], 1);
    assert_eq!(analysis["summary"]["staticToolCount"], 2);
    assert!(analysis["diagnostics"].as_array().unwrap().is_empty());
    assert!(analysis.get("settings").is_none() && analysis.get("plan").is_none());

    let result = run(temp.path(), temp.path(), &overlay);
    assert!(result.status.success());
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["composition"]["analysisScope"], "host-only");
    assert_eq!(report["composition"]["agentGraphCount"], 0);
    assert_eq!(report["composition"]["summary"]["agentCount"], 0);
    assert_eq!(report["composition"]["fullyAnalyzed"], false);
    assert_eq!(
        fs::read(temp.path().join("profiles/web/package.json")).unwrap(),
        manifest
    );
    assert_eq!(fs::read_to_string(&overlay).unwrap(), host);
    assert_eq!(fs::read_to_string(&agent).unwrap(), entries);
    assert!(!temp.path().join("settings.yaml").exists());
    assert!(!temp.path().join("sessions").exists());
    assert!(!temp.path().join("storages").exists());
}

#[test]
fn migrate_does_not_assume_a_browser_transport_or_sealed_client_from_installed_packages() {
    let temp = tempfile::tempdir().unwrap();
    empty_profile(temp.path());
    let installed = temp.path().join("node_modules/@fixture/client");
    fs::create_dir_all(&installed).unwrap();
    fs::write(
        installed.join("package.json"),
        r#"{"name":"@fixture/client"}"#,
    )
    .unwrap();
    fs::write(
        installed.join("client.js"),
        "throw new Error('must not execute')",
    )
    .unwrap();
    let overlay = temp.path().join("overlay.yml");
    fs::write(&overlay, "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: browser, name: 'hydra-native:browser'}\n  - {id: client, name: '@fixture/client'}\n").unwrap();
    let result = run(temp.path(), temp.path(), &overlay);
    assert!(result.status.success());
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["composition"]["planCompiled"], false);
    let codes = report["composition"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["code"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(codes.contains(&"provider-unavailable"));
    assert!(codes.contains(&"host-module-not-supported"));
    assert!(!temp.path().join("settings.yaml").exists());
}

#[test]
fn migrate_agent_input_read_and_parse_errors_do_not_become_empty_plans() {
    let temp = tempfile::tempdir().unwrap();
    empty_profile(temp.path());
    let overlay = temp.path().join("overlay.yml");
    fs::write(
        &overlay,
        "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n",
    )
    .unwrap();
    let agent = temp.path().join("private-path-marker.yml");
    let result = run_agents(temp.path(), temp.path(), &overlay, &[("reviewer", &agent)]);
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(!String::from_utf8(result.stderr)
        .unwrap()
        .contains("private-path-marker"));
    for content in [
        "- id: private-value-marker\n  config: [1\n",
        "- {id: tool, inject: [private-value-marker, 42]}\n",
    ] {
        fs::write(&agent, content).unwrap();
        let result = run_agents(temp.path(), temp.path(), &overlay, &[("reviewer", &agent)]);
        assert!(!result.status.success() && result.stdout.is_empty());
        assert!(!String::from_utf8(result.stderr)
            .unwrap()
            .contains("private-value-marker"));
    }
    fs::write(&agent, "[]\n").unwrap();
    let result = run_agents(
        temp.path(),
        temp.path(),
        &overlay,
        &[("reviewer", &agent), ("reviewer", &agent)],
    );
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(!temp.path().join("settings.yaml").exists());
    assert!(!temp.path().join("sessions").exists());
}
