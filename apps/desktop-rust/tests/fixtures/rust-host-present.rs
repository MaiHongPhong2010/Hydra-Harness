//! Declare real workspace files through direct tools and nested PTC without copying their contents.

use super::*;

const PRESENTED: &str = "deliverables/presented";
const PRIVATE_CONTENT: &str = "PRESENT_SECRET_RAW_BYTES";

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn names(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

async fn create(origin: &str, work: &Path, id: &str, preset: &str) {
    let workspace = request(origin, "workspace.create", json!({"path":work})).await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let created=request(origin,"session.create",json!({"sessionId":id,"workspaceId":workspace["value"]["workspace"]["workspaceId"],"agentPreset":preset})).await;
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["value"]["agentPreset"], preset);
}

async fn submit(origin: &str, id: &str, text: &str) {
    let submitted = request(origin, "session.prompt", prompt(id, text)).await;
    assert_eq!(submitted["ok"], true, "{submitted}");
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let response = request(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}

async fn completed(origin: &str, id: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            if let Some(end) = rows.iter().find(|row| row["type"] == "turn/end") {
                assert_eq!(end["data"]["reason"]["kind"], "completed");
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn declarations(rows: &[Value]) -> Vec<&Value> {
    rows.iter().filter(|row| row["type"] == PRESENTED).collect()
}

fn tool_result<'a>(rows: &'a [Value], call: &str) -> &'a Value {
    rows.iter()
        .find(|row| {
            row["type"] == "tool/result" && row["data"]["message"]["source"]["callId"] == call
        })
        .unwrap()
}

async fn live_declaration(mux: &mut WebSocketStream<TcpStream>, id: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(mux).await;
            if frame["type"] == "session/event"
                && frame["sessionId"] == id
                && frame["event"]["type"] == PRESENTED
            {
                return frame["event"].clone();
            }
        }
    })
    .await
    .unwrap()
}

fn same_file(value: &Value, expected: &Path) {
    let path = Path::new(value.as_str().expect("presented absolute path"));
    assert!(path.is_absolute(), "{path:?}");
    assert_eq!(
        path.canonicalize().unwrap(),
        expected.canonicalize().unwrap()
    );
}

fn no_contents(call: &ModelCall) {
    assert!(!call.payload.to_string().contains(PRIVATE_CONTENT));
}

fn open_url(origin: &str, id: &str, seq: u64, index: usize) -> reqwest::Url {
    let mut url = reqwest::Url::parse(&format!("{origin}/api/present.open")).unwrap();
    url.query_pairs_mut()
        .append_pair("sessionId", id)
        .append_pair("seq", &seq.to_string())
        .append_pair("index", &index.to_string());
    url
}

#[tokio::test]
async fn present_direct_tools_commit_only_valid_complete_declarations_and_replay_them() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Presented files</title>",
    )
    .unwrap();
    fs::write(work.path().join("report.txt"), PRIVATE_CONTENT).unwrap();
    fs::write(work.path().join("asset.bin"), [0xff, 0, 0xc3, 0x80]).unwrap();
    fs::write(outside.path().join("outside.txt"), "outside content").unwrap();
    fs::create_dir(work.path().join("folder")).unwrap();
    super::workspace_files::link_directory(&work.path().join("linked"), outside.path());
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        work.path().join("report.txt"),
        work.path().join("symbolic.txt"),
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let mut saved = Vec::new();
    let mut surfaces = Vec::new();
    let mut schema = None;
    let mut rejection_names = Vec::new();
    let mut coordinates = Vec::new();
    for preset in ["standard", "cordis"] {
        let id = format!("present-{preset}");
        create(&origin, work.path(), &id, preset).await;
        submit(
            &origin,
            &id,
            "Declare the final report and binary asset without reading their contents.",
        )
        .await;
        let first = next(&mut calls).await;
        no_contents(&first);
        assert_eq!(
            names(&first)
                .iter()
                .filter(|name| **name == "present")
                .count(),
            1
        );
        surfaces.push(json!({"preset":preset,"directPresent":true}));
        let actual_schema = first.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == "present")
            .unwrap()["function"]
            .clone();
        if let Some(expected) = &schema {
            assert_eq!(&actual_schema, expected);
        } else {
            schema = Some(actual_schema);
        }
        let call_id = format!("present-{preset}-success");
        mcp::tool_call(&first,&call_id,"present",json!({"files":[{"path":"report.txt","description":"Final report"},{"path":work.path().join("asset.bin")}]})).await;
        let mut call = next(&mut calls).await;
        no_contents(&call);
        let rows = history(&origin, &id).await;
        let presented = declarations(&rows);
        assert_eq!(presented.len(), 1);
        let event = presented[0];
        assert_eq!(event["data"]["turn"], 1);
        assert_eq!(event["data"]["callId"], call_id);
        coordinates.push((id.clone(), event["seq"].as_u64().unwrap()));
        let files = event["data"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        same_file(&files[0]["path"], &work.path().join("report.txt"));
        same_file(&files[1]["path"], &work.path().join("asset.bin"));
        assert_eq!(files[0]["description"], "Final report");
        assert!(files[1].get("description").is_none());
        assert_eq!(
            event["data"],
            json!({"turn":1,"callId":call_id,"files":[{"path":files[0]["path"],"description":"Final report"},{"path":files[1]["path"]}]})
        );
        let expected_render = files
            .iter()
            .map(|file| format!("Presented {}", file["path"].as_str().unwrap()))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(result(&call, &call_id), expected_render);
        let succeeded = tool_result(&rows, &call_id);
        assert_eq!(succeeded["data"]["message"]["content"][0]["isError"], false);
        assert!(succeeded["seq"].as_u64().unwrap() < event["seq"].as_u64().unwrap());
        assert_eq!(live_declaration(&mut mux, &id).await, *event);
        if preset == "standard" {
            let invalid = [
                ("missing", json!({"files":[{"path":"missing.txt"}]})),
                ("directory", json!({"files":[{"path":"folder"}]})),
                (
                    "mixed",
                    json!({"files":[{"path":"report.txt"},{"path":"missing.txt"}]}),
                ),
                (
                    "outside",
                    json!({"files":[{"path":outside.path().join("outside.txt")}]}),
                ),
                ("linked", json!({"files":[{"path":"linked/outside.txt"}]})),
                ("empty", json!({"files":[]})),
                (
                    "too-many",
                    json!({"files":vec![json!({"path":"report.txt"});9]}),
                ),
                ("blank-path", json!({"files":[{"path":"   "}]})),
            ];
            for (name, args) in invalid {
                let error_id = format!("present-reject-{name}");
                mcp::tool_call(&call, &error_id, "present", args).await;
                call = next(&mut calls).await;
                no_contents(&call);
                assert!(!result(&call, &error_id).is_empty());
                let rows = history(&origin, &id).await;
                assert_eq!(
                    tool_result(&rows, &error_id)["data"]["message"]["content"][0]["isError"],
                    true
                );
                assert_eq!(declarations(&rows), presented);
                rejection_names.push(json!(name));
            }
            #[cfg(unix)]
            {
                mcp::tool_call(
                    &call,
                    "present-reject-symbolic",
                    "present",
                    json!({"files":[{"path":"symbolic.txt"}]}),
                )
                .await;
                call = next(&mut calls).await;
                let rows = history(&origin, &id).await;
                assert_eq!(
                    tool_result(&rows, "present-reject-symbolic")["data"]["message"]["content"][0]
                        ["isError"],
                    true
                );
                assert_eq!(declarations(&rows), presented);
            }
        }
        call.answer("The final files are declared; invalid targets were not published.")
            .await;
        let rows = completed(&origin, &id).await;
        assert_eq!(declarations(&rows), presented);
        saved.push((id, rows));
    }
    let id = "present-minimal";
    create(&origin, work.path(), id, "minimal").await;
    submit(
        &origin,
        id,
        "Report whether this Minimal agent has a declaration tool.",
    )
    .await;
    let minimal = next(&mut calls).await;
    assert!(!names(&minimal).contains(&"present"));
    surfaces.push(json!({"preset":"minimal","directPresent":false}));
    minimal
        .answer("Minimal does not mount the present tool.")
        .await;
    assert!(declarations(&completed(&origin, id).await).is_empty());
    assert_eq!(
        fs::read_to_string(work.path().join("report.txt")).unwrap(),
        PRIVATE_CONTENT
    );
    assert_eq!(
        fs::read(work.path().join("asset.bin")).unwrap(),
        [0xff, 0, 0xc3, 0x80]
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap();
    let host = client
        .get(format!("{origin}/api/present.host"))
        .send()
        .await
        .unwrap();
    assert_eq!(host.status(), 200);
    assert!(host.json::<Value>().await.is_ok());
    for (id, seq) in &coordinates {
        for index in 0..2 {
            let available = client
                .get(open_url(&origin, id, *seq, index))
                .send()
                .await
                .unwrap();
            assert_eq!(available.status(), 200);
            assert_eq!(available.json::<Value>().await.unwrap(), json!([]));
        }
    }
    let (delivered_id, seq) = &coordinates[0];
    for (id, seq, index) in [
        ("present-missing", *seq, 0),
        ("present-minimal", *seq, 0),
        (delivered_id.as_str(), 0, 0),
        (delivered_id.as_str(), *seq, 2),
    ] {
        let unavailable = client
            .get(open_url(&origin, id, seq, index))
            .send()
            .await
            .unwrap();
        assert_eq!(unavailable.status(), 404);
    }
    for origin_header in [None, Some("http://localhost:1")] {
        let mut opening = client.post(open_url(&origin, delivered_id, *seq, 0));
        if let Some(value) = origin_header {
            opening = opening.header("Origin", value);
        }
        assert_eq!(opening.send().await.unwrap().status(), 403);
    }
    let invalid = client
        .post(open_url(&origin, "present-minimal", *seq, 0))
        .header("Origin", &origin)
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 404);
    fs::remove_file(work.path().join("asset.bin")).unwrap();
    for (id, seq) in &coordinates {
        assert_eq!(
            client
                .get(open_url(&origin, id, *seq, 1))
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
    stop(child).await;
    let (child, reopened) = start_host(profile.path(), work.path(), &endpoint).await;
    for (id, rows) in &saved {
        assert_eq!(history(&reopened, id).await, *rows);
    }
    stop(child).await;
    let observed = json!({"tool":"present","fileArgumentRequired":schema.unwrap()["parameters"]["required"],"surfaces":surfaces,
        "fileOrder":["report.txt","asset.bin"],"descriptions":["Final report",null],"rejected":rejection_names,
        "afterSuccessfulResult":true,"mixedCallPublishesNothing":true,"sourceContentsUnchanged":true,"sourceContentsNotInModel":true,"liveMatchesDurable":true,"restartReplaysExactEvents":true,
        "openPreflight":{"valid":200,"value":[],"unknownSession":404,"foreignSession":404,"wrongEvent":404,"wrongIndex":404,"deletedSource":404,"postWithoutMatchingOrigin":403,"invalidPost":404}});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-present.json")).unwrap();
    assert_eq!(
        observed, expected,
        "Observed present transcript: {observed:#}"
    );
}

#[tokio::test]
async fn nested_ptc_present_commits_before_enclosing_program_failure() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>PTC presented files</title>",
    )
    .unwrap();
    fs::write(work.path().join("report.txt"), PRIVATE_CONTENT).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let id = "present-code";
    create(&origin, work.path(), id, "code").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin,id,"Declare a file from nested Code Mode and retain successful declarations if the program later fails.").await;
    let first = next(&mut calls).await;
    assert!(!names(&first).contains(&"present"));
    assert!(names(&first).contains(&"run_code"));
    mcp::tool_call(&first,"present-code-success","run_code",json!({"code":"const value = await tools.present({files:[{path:'report.txt',description:'Nested report'}]}); return value;","description":"Declare a final report through the SDK"})).await;
    let call = next(&mut calls).await;
    no_contents(&call);
    let value: Value = serde_json::from_str(result(&call, "present-code-success")).unwrap();
    assert_eq!(value["turn"], 1);
    assert_eq!(value["files"].as_array().unwrap().len(), 1);
    same_file(&value["files"][0]["path"], &work.path().join("report.txt"));
    assert_eq!(value["files"][0]["description"], "Nested report");
    let first_event = live_declaration(&mut mux, id).await;
    assert_eq!(first_event["data"]["files"], value["files"]);
    mcp::tool_call(&call,"present-code-fails","run_code",json!({"code":"await tools.present({files:[{path:'report.txt',description:'Retained after program error'}]}); throw new Error('PRESENT_ENCLOSING_FAILURE');","description":"Retain an already completed file declaration"})).await;
    let call = next(&mut calls).await;
    no_contents(&call);
    assert!(result(&call, "present-code-fails").contains("PRESENT_ENCLOSING_FAILURE"));
    let second_event = live_declaration(&mut mux, id).await;
    let rows = history(&origin, id).await;
    assert!(!json!(rows).to_string().contains(PRIVATE_CONTENT));
    let events = declarations(&rows);
    assert_eq!(events, vec![&first_event, &second_event]);
    for (root, event) in [
        ("present-code-success", &first_event),
        ("present-code-fails", &second_event),
    ] {
        let dispatched = rows
            .iter()
            .find(|row| {
                row["type"] == "tool/code-dispatch"
                    && row["data"]["rootCallId"] == root
                    && row["data"]["name"] == "present"
            })
            .unwrap();
        assert_eq!(dispatched["data"]["isError"], false);
        assert_eq!(event["data"]["callId"], dispatched["data"]["subCallId"]);
        assert!(dispatched["seq"].as_u64().unwrap() < event["seq"].as_u64().unwrap());
        assert_eq!(event["data"]["turn"], 1);
    }
    let failed = tool_result(&rows, "present-code-fails");
    assert_eq!(failed["data"]["message"]["content"][0]["isError"], true);
    assert!(second_event["seq"].as_u64().unwrap() < failed["seq"].as_u64().unwrap());
    call.answer("Both completed file declarations remain available.")
        .await;
    assert_eq!(declarations(&completed(&origin, id).await), events);
    stop(child).await;
    let observed = json!({"presentation":"code","directPresent":false,"sdkPresent":true,"structuredTurn":value["turn"],
        "descriptions":events.iter().map(|event|event["data"]["files"][0]["description"].clone()).collect::<Vec<_>>(),
        "nestedCallIdentityMatches":true,"eventAfterNestedSuccess":true,"eventBeforeEnclosingFailure":true,"enclosingFailureRevokesDelivery":false,"sourceContentsNotInModel":true});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-present-code.json")).unwrap();
    assert_eq!(
        observed, expected,
        "Observed nested present transcript: {observed:#}"
    );
}
