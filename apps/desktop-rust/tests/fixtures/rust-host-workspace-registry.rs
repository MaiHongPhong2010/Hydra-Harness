//! Verify native workspace mutations through the serialized Host RPCs.

use super::*;

async fn apply(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, method, payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn next_registry_update(socket: &mut WebSocketStream<TcpStream>) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(socket).await;
            if matches!(
                frame["type"].as_str(),
                Some(
                    "host/workspace-changed"
                        | "host/workspace-order-changed"
                        | "host/workspace-removed"
                        | "host/archived-sessions-changed"
                )
            ) {
                return frame;
            }
        }
    })
    .await
    .unwrap()
}

async fn save_chat(
    origin: &str,
    project: &Value,
    session: &str,
    mux: &mut WebSocketStream<TcpStream>,
    calls: &mut mpsc::Receiver<ModelCall>,
) {
    apply(
        origin,
        "session.create",
        json!({"workspaceId":project,"sessionId":session}),
    )
    .await;
    apply(
        origin,
        "session.prompt",
        prompt(session, "Save a workspace chat"),
    )
    .await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    call.event(json!({"choices":[{"delta":{"content":"Workspace chat saved."}}]}))
        .await;
    call.finish().await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_workspace_mutations_keep_order_files_and_chat_history_across_restart() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let projects = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace registry</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut ids = Vec::new();
    for name in ["first", "second", "third"] {
        let path = projects.path().join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("note.txt"), name).unwrap();
        ids.push(
            apply(&origin, "workspace.create", json!({"path":path})).await["workspace"]
                ["workspaceId"]
                .clone(),
        );
    }
    let (first, second, third) = (&ids[0], &ids[1], &ids[2]);
    let mut mux = socket(&origin, "events.mux").await;
    save_chat(&origin, first, "first-chat", &mut mux, &mut calls).await;
    save_chat(&origin, first, "second-chat", &mut mux, &mut calls).await;
    let history = apply(
        &origin,
        "session.history",
        json!({"sessionId":"first-chat"}),
    )
    .await["events"]
        .clone();
    let mut updates = socket(&origin, "events.host").await;
    let registry_file = profile.path().join("storages").join("workspace.json");

    let title = apply(
        &origin,
        "workspace.rename",
        json!({"workspaceId":first,"title":" \u{feff} Reopened project \t"}),
    )
    .await;
    assert_eq!(title["workspace"]["title"], "Reopened project");
    assert_eq!(
        title["workspace"]["sessionIds"],
        json!(["second-chat", "first-chat"])
    );
    assert_eq!(
        next_registry_update(&mut updates).await,
        json!({"type":"host/workspace-changed","workspace":title["workspace"]})
    );
    let committed = fs::read(&registry_file).unwrap();
    assert_eq!(
        apply(
            &origin,
            "workspace.rename",
            json!({"workspaceId":first,"title":"Reopened project"})
        )
        .await,
        title
    );
    assert_eq!(fs::read(&registry_file).unwrap(), committed);

    let conflict = rpc(
        &origin,
        "workspace.rename",
        "duplicate",
        json!({"workspaceId":second,"title":"Reopened project"}),
    )
    .await;
    assert_eq!(conflict["error"]["code"], "workspace-name-conflict");
    assert_eq!(
        conflict["error"]["details"],
        json!({"name":"Reopened project"})
    );
    let blank = rpc(
        &origin,
        "workspace.rename",
        "blank-title",
        json!({"workspaceId":first,"title":" \t "}),
    )
    .await;
    assert_eq!(blank["ok"], false);
    let missing = rpc(
        &origin,
        "workspace.insertBefore",
        "missing-anchor",
        json!({"workspaceId":first,"beforeWorkspaceId":"missing"}),
    )
    .await;
    assert_eq!(missing["error"]["code"], "workspace-not-found");
    assert_eq!(
        missing["error"]["details"],
        json!({"workspaceId":"missing"})
    );
    let null_anchor = rpc(
        &origin,
        "workspace.insertBefore",
        "null-anchor",
        json!({"workspaceId":first,"beforeWorkspaceId":null}),
    )
    .await;
    assert_eq!(null_anchor["error"]["code"], "bad-request");
    let invalid = rpc(
        &origin,
        "workspace.insertSessionBefore",
        "foreign-anchor",
        json!({"workspaceId":first,"sessionId":"first-chat","beforeSessionId":"outside"}),
    )
    .await;
    assert_eq!(invalid["error"]["code"], "workspace-move-invalid");
    assert_eq!(
        invalid["error"]["details"],
        json!({"workspaceId":first,"sessionId":"first-chat","beforeSessionId":"outside"})
    );
    assert_eq!(fs::read(&registry_file).unwrap(), committed);

    let (rename_second, rename_third) = tokio::join!(
        rpc(
            &origin,
            "workspace.rename",
            "rename-second",
            json!({"workspaceId":second,"title":"Shared title"})
        ),
        rpc(
            &origin,
            "workspace.rename",
            "rename-third",
            json!({"workspaceId":third,"title":"Shared title"})
        ),
    );
    let (winner, loser) = if rename_second["ok"] == true {
        (&rename_second, &rename_third)
    } else {
        (&rename_third, &rename_second)
    };
    assert_eq!(winner["value"]["workspace"]["title"], "Shared title");
    assert_eq!(loser["error"]["code"], "workspace-name-conflict");
    assert_eq!(
        next_registry_update(&mut updates).await["workspace"],
        winner["value"]["workspace"]
    );

    let moved = apply(
        &origin,
        "workspace.insertBefore",
        json!({"workspaceId":first,"beforeWorkspaceId":third}),
    )
    .await;
    assert_eq!(moved["workspaceIds"], json!([first, third, second]));
    assert_eq!(
        next_registry_update(&mut updates).await,
        json!({"type":"host/workspace-order-changed","workspaceIds":moved["workspaceIds"]})
    );
    let moved = apply(
        &origin,
        "workspace.insertBefore",
        json!({"workspaceId":third}),
    )
    .await;
    assert_eq!(moved["workspaceIds"], json!([first, second, third]));
    assert_eq!(
        next_registry_update(&mut updates).await,
        json!({"type":"host/workspace-order-changed","workspaceIds":moved["workspaceIds"]})
    );
    let committed = fs::read(&registry_file).unwrap();
    assert_eq!(
        apply(
            &origin,
            "workspace.insertBefore",
            json!({"workspaceId":third,"beforeWorkspaceId":third})
        )
        .await,
        moved
    );
    assert_eq!(fs::read(&registry_file).unwrap(), committed);

    apply(
        &origin,
        "workspace.archiveSession",
        json!({"sessionId":"first-chat"}),
    )
    .await;
    assert_eq!(
        next_registry_update(&mut updates).await["archivedSessionIds"],
        json!(["first-chat"])
    );
    let moved = apply(
        &origin,
        "workspace.insertSessionBefore",
        json!({"workspaceId":first,"sessionId":"first-chat","beforeSessionId":"second-chat"}),
    )
    .await;
    assert_eq!(
        moved["workspace"]["sessionIds"],
        json!(["first-chat", "second-chat"])
    );
    assert_eq!(
        next_registry_update(&mut updates).await,
        json!({"type":"host/workspace-changed","workspace":moved["workspace"]})
    );
    let registry_before = apply(&origin, "workspace.list", json!({})).await;
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(
        apply(&origin, "workspace.list", json!({})).await,
        registry_before
    );
    let mut updates = socket(&origin, "events.host").await;
    apply(
        &origin,
        "workspace.unarchiveSession",
        json!({"sessionId":"first-chat"}),
    )
    .await;
    assert_eq!(
        next_registry_update(&mut updates).await["archivedSessionIds"],
        json!([])
    );
    let moved = apply(
        &origin,
        "workspace.insertSessionBefore",
        json!({"workspaceId":first,"sessionId":"first-chat"}),
    )
    .await;
    assert_eq!(
        moved["workspace"]["sessionIds"],
        json!(["second-chat", "first-chat"])
    );
    assert_eq!(
        next_registry_update(&mut updates).await["workspace"],
        moved["workspace"]
    );
    assert_eq!(
        apply(&origin, "workspace.delete", json!({"workspaceId":first})).await,
        json!({"deleted":true})
    );
    assert_eq!(
        next_registry_update(&mut updates).await,
        json!({"type":"host/workspace-removed","workspaceId":first})
    );
    let missing = rpc(
        &origin,
        "workspace.delete",
        "delete-again",
        json!({"workspaceId":first}),
    )
    .await;
    assert_eq!(missing["error"]["code"], "workspace-not-found");
    assert_eq!(
        fs::read_to_string(projects.path().join("first/note.txt")).unwrap(),
        "first"
    );
    assert_eq!(
        apply(
            &origin,
            "session.history",
            json!({"sessionId":"first-chat"})
        )
        .await["events"],
        history
    );
    let gone = apply(&origin, "workspace.list", json!({})).await;
    assert_eq!(
        gone["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| &item["workspaceId"])
            .collect::<Vec<_>>(),
        [second, third]
    );
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(apply(&origin, "workspace.list", json!({})).await, gone);
    assert_eq!(
        apply(
            &origin,
            "session.history",
            json!({"sessionId":"first-chat"})
        )
        .await["events"],
        history
    );
    let registered = apply(
        &origin,
        "workspace.create",
        json!({"path":projects.path().join("first")}),
    )
    .await;
    assert_ne!(registered["workspace"]["workspaceId"], *first);
    assert_eq!(registered["workspace"]["sessionIds"], json!([]));
    stop(child).await;
}
