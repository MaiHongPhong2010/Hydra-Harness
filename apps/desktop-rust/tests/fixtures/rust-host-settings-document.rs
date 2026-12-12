//! Verify that the native document RPC addresses registered settings files only.

use super::*;

const OPEN: &str = "settings.openDocument";

async fn workspace(origin: &str, root: &Path) -> Value {
    let result = rpc(origin, "workspace.create", "project", json!({"path":root})).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["workspace"]["workspaceId"].clone()
}

#[tokio::test]
async fn settings_document_rejects_unknown_targets_links_and_cross_origin_requests() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Settings file</title>",
    )
    .unwrap();
    let secret = outside.path().join("settings.yaml");
    fs::write(&secret, "# fixture outside file\n").unwrap();
    let (endpoint, _) = start_model().await;
    let mut command = raw_host_command(profile.path(), web.path(), &endpoint);
    command.env("DISPLAY", ":fixture");
    let (child, origin) = start_command(command).await;
    let id = workspace(&origin, project.path()).await;
    let mut refused = Vec::new();
    for target in [
        json!({"workspaceId":"missing"}),
        json!({"layer":"shared"}),
        json!({"workspaceId":id,"layer":"other"}),
    ] {
        let response = rpc(&origin, OPEN, "invalid-target", target).await;
        assert_eq!(response["ok"], false, "{response}");
        refused.push(response["error"]["code"].clone());
    }
    for supplied_origin in [None, Some("http://example.invalid")] {
        let mut request = reqwest::Client::new()
            .post(format!("{origin}/api/{OPEN}"))
            .json(&json!({"type":"client-request","rpcId":"refused","method":OPEN,"payload":{}}));
        if let Some(origin) = supplied_origin {
            request = request.header("origin", origin);
        }
        assert_eq!(
            request.send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
    }
    let global = profile.path().join("settings.yaml");
    fs::hard_link(&secret, &global).unwrap();
    let response = rpc(&origin, OPEN, "linked-file", json!({})).await;
    assert_eq!(response["ok"], false, "{response}");
    assert_eq!(
        fs::read_to_string(&secret).unwrap(),
        "# fixture outside file\n"
    );
    refused.push(response["error"]["code"].clone());
    workspace_files::link_directory(&project.path().join(".hydra"), outside.path());
    let response = rpc(
        &origin,
        OPEN,
        "linked-directory",
        json!({"workspaceId":id,"layer":"shared"}),
    )
    .await;
    assert_eq!(response["ok"], false, "{response}");
    assert_eq!(
        fs::read_to_string(&secret).unwrap(),
        "# fixture outside file\n"
    );
    refused.push(response["error"]["code"].clone());
    assert_eq!(
        json!(refused),
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-settings-document-refusals.json"
        ))
        .unwrap()
    );
    stop(child).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn settings_document_materializes_selected_files_and_preserves_existing_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let opener = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Settings editor</title>",
    )
    .unwrap();
    let (endpoint, _) = start_model().await;
    let mut command = raw_host_command(profile.path(), web.path(), &endpoint);
    let observed = opener.path().join("opened.txt");
    let executable = opener.path().join("xdg-open");
    fs::write(
        &executable,
        "#!/bin/sh\n[ -z \"$HYDRA_TEST_EDITOR_TOKEN\" ] || exit 7\nprintf '%s\\n' \"$1\" >> \"$HYDRA_TEST_EDITOR_OUTPUT\"\n",
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    command
        .env("PATH", opener.path())
        .env("DISPLAY", ":fixture")
        .env("HYDRA_TEST_EDITOR_OUTPUT", &observed)
        .env("HYDRA_TEST_EDITOR_TOKEN", "fixture-editor-token")
        .env_remove("WSL_DISTRO_NAME")
        .env_remove("WSL_INTEROP");
    let (child, origin) = start_command(command).await;
    let id = workspace(&origin, project.path()).await;
    let global = profile.path().join("settings.yaml");
    assert!(!global.exists());
    let result = rpc(&origin, OPEN, "global", json!({})).await;
    assert_eq!(result["value"], json!({"opened":true}));
    assert_eq!(fs::read(&global).unwrap(), b"");
    fs::write(&global, "# malformed settings to repair\n[\n").unwrap();
    assert_eq!(rpc(&origin, OPEN, "repair", json!({})).await["ok"], true);
    assert_eq!(
        fs::read_to_string(&global).unwrap(),
        "# malformed settings to repair\n[\n"
    );
    for (request, expected) in [
        (json!({"workspaceId":id}), "local"),
        (json!({"workspaceId":id,"layer":"shared"}), "shared"),
    ] {
        let opened = rpc(&origin, OPEN, "project", request).await;
        assert_eq!(
            opened["value"],
            json!({"opened":true,"workspaceId":id,"layer":expected})
        );
    }
    let paths = fs::read_to_string(&observed).unwrap();
    assert_eq!(paths.lines().count(), 4);
    assert!(paths.contains(
        project
            .path()
            .join(".hydra/settings.local.yaml")
            .to_str()
            .unwrap()
    ));
    assert!(paths.contains(
        project
            .path()
            .join(".hydra/settings.yaml")
            .to_str()
            .unwrap()
    ));
    stop(child).await;
}
