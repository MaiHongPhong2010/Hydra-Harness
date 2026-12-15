//! Verify persona interpolation against the model request and its durable header.

use super::*;

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

fn preset(profile: &Path, id: &str, config: Value) {
    let directory = profile.join(".agent-presets").join(id);
    fs::create_dir_all(&directory).unwrap();
    private_document(
        &directory.join("agent.cordis.yml"),
        &json!([{"id":"persona","name":"@deepseek-ai/dsh-persona","config":config}]).to_string(),
    );
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "persona-history",
        json!({
            "sessionId":id,"maxMessages":1000
        }),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}

async fn ended(origin: &str, id: &str, turns: usize, reason: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, id).await;
            let ends: Vec<_> = events
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == turns {
                assert_eq!(
                    ends.last().unwrap()["data"]["reason"]["kind"],
                    reason,
                    "{events:#?}"
                );
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn system(call: &ModelCall) -> String {
    let rows: Vec<_> = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "system")
        .collect();
    assert_eq!(rows.len(), 1);
    rows[0]["content"].as_str().unwrap().to_owned()
}

fn logged_system(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .filter(|event| event["type"] == "request/header")
        .map(|event| event["data"]["header"]["system"].as_str().unwrap())
        .collect()
}

fn snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-persona.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn persona_suffix_and_effective_variables_are_logged_per_turn_and_survive_restart() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let changed = project.path().join("changed");
    fs::create_dir(&changed).unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Persona interpolation</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    preset(
        profile.path(),
        "persona-variables",
        json!({
            "prefix":"\u{feff}Persona {{provider}} / {{model}} in {{cwd}}.\u{feff}",
            "suffix":"  Final policy for {{model}}.  ","includeRuntimeContext":false
        }),
    );
    call(&origin, "session.create", json!({"sessionId":"persona-variables","cwd":project.path(),"agentPreset":"persona-variables"})).await;
    let mut sections = Vec::new();
    let mut systems = Vec::new();
    for (turn, directory) in [(1, project.path()), (2, changed.as_path())] {
        if turn == 2 {
            call(
                &origin,
                "session.setWorkingDirectory",
                json!({"sessionId":"persona-variables","cwd":directory}),
            )
            .await;
        }
        let cwd = call(
            &origin,
            "session.workingDirectory",
            json!({"sessionId":"persona-variables"}),
        )
        .await;
        let cwd = cwd["cwd"].as_str().unwrap();
        call(
            &origin,
            "session.prompt",
            prompt("persona-variables", "Use the current persona."),
        )
        .await;
        let model = next(&mut calls).await;
        let text = system(&model);
        let prefix = format!("Persona rust-chat-completions / {MODEL_ID} in {cwd}.");
        let suffix = format!("Final policy for {MODEL_ID}.");
        assert!(text.starts_with(&format!("{prefix}\n\n")), "{text}");
        assert!(text.ends_with(&format!("\n\n{suffix}")), "{text}");
        assert_eq!(text.matches(&prefix).count(), 1);
        assert_eq!(text.matches(&suffix).count(), 1);
        assert!(!text.contains("{{"));
        let events = history(&origin, "persona-variables").await;
        assert_eq!(logged_system(&events).last(), Some(&text.as_str()));
        sections.push(
            json!({"prefix":prefix.replace(cwd,"<cwd>"),"suffix":suffix,"loggedExactly":true}),
        );
        systems.push(text);
        model.answer("The current persona is active.").await;
        ended(&origin, "persona-variables", turn, "completed").await;
    }
    assert_ne!(systems[0], systems[1]);
    let recorded = history(&origin, "persona-variables").await;
    let transcript = transcript_path(profile.path(), "persona-variables");
    let bytes = fs::read(&transcript).unwrap();
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, "persona-variables").await, recorded);
    assert_eq!(fs::read(&transcript).unwrap(), bytes);
    call(
        &origin,
        "session.prompt",
        prompt("persona-variables", "Continue using the saved persona."),
    )
    .await;
    let model = next(&mut calls).await;
    assert_eq!(system(&model), systems[1]);
    model.answer("The saved persona remains active.").await;
    let settled = ended(&origin, "persona-variables", 3, "completed").await;
    assert_eq!(logged_system(&settled).first(), Some(&systems[0].as_str()));
    assert_eq!(logged_system(&settled).last(), Some(&systems[1].as_str()));
    snapshot(
        "variables",
        json!({"turns":sections,"resumedSystemUnchanged":true,"modelRequests":3}),
    );
    stop(child).await;
}

#[tokio::test]
async fn persona_complete_skips_invalid_suffix_and_errors_block_model_requests() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Persona template diagnostics</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    preset(
        profile.path(),
        "persona-complete",
        json!({"prefix":"Exact {{model}}.","suffix":"{{unknown}}","complete":true,"includeRuntimeContext":false}),
    );
    call(
        &origin,
        "session.create",
        json!({"sessionId":"persona-complete","cwd":web.path(),"agentPreset":"persona-complete"}),
    )
    .await;
    call(
        &origin,
        "session.prompt",
        prompt("persona-complete", "Confirm the complete persona."),
    )
    .await;
    let model = next(&mut calls).await;
    let complete = system(&model);
    assert_eq!(complete, format!("Exact {MODEL_ID}."));
    assert_eq!(
        logged_system(&history(&origin, "persona-complete").await),
        [complete.as_str()]
    );
    model.answer("The complete persona is active.").await;
    ended(&origin, "persona-complete", 1, "completed").await;
    let mut failures = Vec::new();
    for (id, config, reference, section) in [
        (
            "persona-unknown",
            json!({"prefix":"{{not_registered}}"}),
            "unknown prompt variable",
            "deployment:persona-prefix",
        ),
        (
            "persona-malformed",
            json!({"prefix":"Valid prefix.","suffix":"{{ model }}"}),
            "malformed prompt variable reference",
            "deployment:persona-suffix",
        ),
    ] {
        preset(profile.path(), id, config);
        call(
            &origin,
            "session.create",
            json!({"sessionId":id,"cwd":web.path(),"agentPreset":id}),
        )
        .await;
        call(
            &origin,
            "session.prompt",
            prompt(id, "This template must be diagnosed."),
        )
        .await;
        let events = ended(&origin, id, 1, "error").await;
        let errors = events
            .iter()
            .filter(|event| event["type"] == "turn/end")
            .map(Value::to_string)
            .collect::<String>();
        assert!(errors.contains(reference), "{errors}");
        assert!(errors.contains(section), "{errors}");
        assert!(logged_system(&events).is_empty());
        assert!(!events.iter().any(|event| event["type"] == "llm/request"));
        assert!(calls.try_recv().is_err());
        failures.push(
            json!({"diagnostic":reference,"section":section,"modelRequests":0,"requestHeaders":0}),
        );
    }
    snapshot(
        "diagnostics",
        json!({"completeSystem":complete,"failures":failures}),
    );
    stop(child).await;
}
