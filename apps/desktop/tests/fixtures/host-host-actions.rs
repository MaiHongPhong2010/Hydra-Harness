//! Exercise the Host directory capability and desktop-handoff refusal through public RPC.

use super::*;

async fn launch_actions(profile: &Path, web: &Path, home: &Path, max: usize) -> (Child, String) {
    fs::write(
        web.join("index.html"),
        "<title>Native Host actions fixture</title>",
    )
    .unwrap();
    private_document(
        &profile.join("settings.yaml"),
        &json!({"host-actions":{"kind":"auto","maxEntries":max}}).to_string(),
    );
    let (endpoint, _calls) = start_model().await;
    let mut command = host_command(profile, web, &endpoint);
    command
        .env("SSH_CONNECTION", "fixture-remote-client")
        .env_remove("SSH_TTY")
        .env("HOME", home)
        .env("USERPROFILE", home);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    start_command(command).await
}

#[tokio::test]
async fn host_directory_actions_browse_real_filesystem_and_report_typed_failures() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join(".hidden-dir")).unwrap();
    fs::create_dir(home.path().join("projects")).unwrap();
    fs::write(home.path().join("notes.txt"), "not a directory").unwrap();
    fs::create_dir(outside.path().join("destination")).unwrap();
    fs::create_dir(outside.path().join("gone")).unwrap();
    super::workspace_files::link_directory(
        &home.path().join("linked"),
        &outside.path().join("destination"),
    );
    super::workspace_files::link_directory(
        &home.path().join("broken"),
        &outside.path().join("gone"),
    );
    fs::remove_dir(outside.path().join("gone")).unwrap();
    let (child, origin) = launch_actions(profile.path(), web.path(), home.path(), 1000).await;
    let description = rpc(&origin, "host.describe", "describe", json!({})).await;
    assert_eq!(description["ok"], true, "{description}");
    assert_eq!(description["value"]["home"], json!(home.path()));
    assert!(description["value"]["canOpenPath"].is_boolean());
    assert_eq!(
        description["value"]["capabilities"],
        json!({"schedule":true,"agentTeams":true})
    );
    let unavailable = rpc(&origin, "host.pickDirectory", "pick", json!({})).await;
    assert_eq!(
        unavailable["error"]["code"], "directory-picker-unavailable",
        "{unavailable}"
    );
    assert_eq!(
        unavailable["error"]["details"],
        json!({"capability":"browse"})
    );
    let initial = rpc(&origin, "host.listDirectory", "home", json!({})).await;
    assert_eq!(initial["ok"], true, "{initial}");
    let listed = &initial["value"];
    assert_eq!(listed["path"], json!(home.path()));
    assert_eq!(listed["home"], json!(home.path()));
    assert_eq!(listed["truncated"], false);
    let entries = listed["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec![".hidden-dir", "linked", "projects"]
    );
    for entry in entries {
        let name = entry["name"].as_str().unwrap();
        assert_eq!(entry["path"], json!(home.path().join(name)));
        assert_eq!(entry["hidden"], name.starts_with('.'));
    }
    let crumbs = listed["crumbs"].as_array().unwrap();
    assert_eq!(crumbs.last().unwrap()["path"], json!(home.path()));
    assert_eq!(crumbs[0]["name"], crumbs[0]["path"]);
    assert!(crumbs.iter().all(|crumb| crumb["hidden"] == false));
    let elsewhere = rpc(
        &origin,
        "host.listDirectory",
        "outside",
        json!({"path":outside.path()}),
    )
    .await;
    assert_eq!(elsewhere["ok"], true, "{elsewhere}");
    assert_eq!(elsewhere["value"]["path"], json!(outside.path()));
    let created = rpc(
        &origin,
        "host.createDirectory",
        "create",
        json!({"path":home.path().join("linked"),"name":"fresh"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(
        created["value"]["path"],
        json!(home.path().join("linked").join("fresh"))
    );
    assert!(outside.path().join("destination").join("fresh").is_dir());
    let duplicate = rpc(
        &origin,
        "host.createDirectory",
        "duplicate",
        json!({"path":home.path().join("linked"),"name":"fresh"}),
    )
    .await;
    assert_eq!(duplicate["error"]["code"], "directory-exists");
    assert_eq!(
        duplicate["error"]["details"]["path"],
        created["value"]["path"]
    );
    let missing = rpc(
        &origin,
        "host.listDirectory",
        "missing",
        json!({"path":home.path().join("missing")}),
    )
    .await;
    assert_eq!(missing["error"]["code"], "directory-unreadable");
    let relative = rpc(
        &origin,
        "host.listDirectory",
        "relative",
        json!({"path":"relative"}),
    )
    .await;
    assert_eq!(relative["error"]["code"], "directory-unreadable");
    let no_parent = rpc(
        &origin,
        "host.createDirectory",
        "no-parent",
        json!({"path":home.path().join("missing"),"name":"child"}),
    )
    .await;
    assert_eq!(no_parent["error"]["code"], "directory-create-failed");
    assert!(!home.path().join("missing").exists());
    for name in [
        "",
        " ",
        "\u{feff}",
        ".",
        "..",
        "../escape",
        "nested/child",
        "nested\\child",
    ] {
        let result = rpc(
            &origin,
            "host.createDirectory",
            "bad-name",
            json!({"path":home.path(),"name":name}),
        )
        .await;
        assert_eq!(result["error"]["code"], "bad-request", "{result}");
    }
    let empty_open = rpc(&origin, "host.openPath", "empty-open", json!({"path":""})).await;
    assert_eq!(empty_open["error"]["code"], "bad-request");
    let absent_open = rpc(
        &origin,
        "host.openPath",
        "absent-open",
        json!({"path":home.path().join("absent-document.html")}),
    )
    .await;
    assert_eq!(absent_open["error"]["code"], "internal");
    let observed = json!({"capabilityRefusal":{"code":unavailable["error"]["code"],"details":unavailable["error"]["details"]},"listing":{"entries":entries.iter().map(|entry|json!({"name":entry["name"],"hidden":entry["hidden"]})).collect::<Vec<_>>(),"truncated":listed["truncated"]},"createdThroughDirectoryLink":outside.path().join("destination").join("fresh").is_dir(),"errors":{"exists":duplicate["error"]["code"],"missing":missing["error"]["code"],"relative":relative["error"]["code"],"missingParent":no_parent["error"]["code"],"emptyOpen":empty_open["error"]["code"],"absentOpen":absent_open["error"]["code"]}});
    stop(child).await;
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-host-actions.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        observed,
        expected,
        "ACTUAL native-host-actions.json\n{}\nEND ACTUAL native-host-actions.json",
        serde_json::to_string_pretty(&observed).unwrap()
    );
}

#[tokio::test]
async fn host_directory_listing_keeps_a_bounded_sorted_head_and_detects_exact_eof() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        fs::create_dir(home.path().join(name)).unwrap();
    }
    fs::create_dir(home.path().join("a").join("only")).unwrap();
    let (child, origin) = launch_actions(profile.path(), web.path(), home.path(), 1).await;
    let result = rpc(
        &origin,
        "host.listDirectory",
        "bounded",
        json!({"path":home.path()}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["value"]["entries"],
        json!([{"name":"a","path":home.path().join("a"),"hidden":false}])
    );
    assert_eq!(result["value"]["truncated"], true);
    let exact = rpc(
        &origin,
        "host.listDirectory",
        "exact",
        json!({"path":home.path().join("a")}),
    )
    .await;
    assert_eq!(exact["ok"], true, "{exact}");
    assert_eq!(exact["value"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(exact["value"]["truncated"], false);
    let empty = rpc(
        &origin,
        "host.listDirectory",
        "empty",
        json!({"path":home.path().join("b")}),
    )
    .await;
    assert_eq!(empty["value"]["entries"], json!([]));
    assert_eq!(empty["value"]["truncated"], false);
    stop(child).await;
}

#[tokio::test]
async fn native_directory_capability_refuses_browse_operations_without_showing_a_dialog() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native capability fixture</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"host-actions":{"kind":"native","maxEntries":1000}}).to_string(),
    );
    let (endpoint, _calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command
        .env("USERPROFILE", home.path())
        .env("HOME", home.path());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let (child, origin) = start_command(command).await;
    for (method, payload) in [
        ("host.pickDirectory", json!({})),
        ("host.openPath", json!({"path":home.path()})),
    ] {
        let response = reqwest::Client::new().post(format!("{origin}/api/{method}"))
            .json(&json!({"type":"client-request","method":method,"rpcId":"untrusted-native-action","payload":payload})).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::FORBIDDEN,
            "{method}"
        );
    }

    for (method, payload) in [
        ("host.listDirectory", json!({"path":home.path()})),
        (
            "host.createDirectory",
            json!({"path":home.path(),"name":"never-created"}),
        ),
    ] {
        let result = rpc(&origin, method, "unavailable", payload).await;
        assert_eq!(
            result["error"]["code"], "directory-picker-unavailable",
            "{result}"
        );
        assert_eq!(result["error"]["details"], json!({"capability":"native"}));
    }
    assert!(!home.path().join("never-created").exists());
    stop(child).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn host_open_path_hands_browser_documents_to_the_configured_native_browser() {
    use std::os::unix::fs::PermissionsExt;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let opener = home.path().join("fixture-browser");
    let receipt = home.path().join("opened-path");
    let document = home.path().join("page.html");
    fs::write(&document, "<title>Native open fixture</title>").unwrap();
    fs::write(
        &opener,
        format!(
            "#!/bin/sh\nprintf '%s\\n%s' \"$1\" \"${{HOST_ACTIONS_SECRET-unset}}\" > '{}'\n",
            receipt.to_string_lossy().replace('\'', "'\\''")
        ),
    )
    .unwrap();
    fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native open fixture</title>",
    )
    .unwrap();
    let (endpoint, _calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command
        .env("BROWSER", &opener)
        .env("DISPLAY", ":fixture")
        .env("HOST_ACTIONS_SECRET", "fixture-not-inherited")
        .env("SSH_CONNECTION", "fixture")
        .env_remove("WSL_DISTRO_NAME")
        .env_remove("WSL_INTEROP");
    let (child, origin) = start_command(command).await;
    let result = rpc(&origin, "host.openPath", "open", json!({"path":document})).await;
    assert_eq!(result, json!({"ok":true,"value":{"opened":true}}));
    assert_eq!(
        fs::read_to_string(receipt).unwrap(),
        format!("{}\nunset", document.display())
    );
    stop(child).await;
}
