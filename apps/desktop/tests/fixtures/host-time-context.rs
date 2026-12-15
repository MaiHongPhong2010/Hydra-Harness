//! Exercise durable model-visible clock readings through real native Host requests and replay.

use super::*;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;

const RESOLVED_UTC: &str = "Browser time zone for this request: UTC. Interpret otherwise-unqualified dates and times in this zone.";
const RESOLVED_NEW_YORK: &str = "Browser time zone for this request: America/New_York. Interpret otherwise-unqualified dates and times in this zone.";
const MIXED: &str = "Browser time zone for this request: mixed [\"America/New_York\",\"Asia/Tokyo\"]. Ask the user to clarify otherwise-unqualified dates and times.";
const MISSING: &str = "Browser time zone for this request: unavailable. Ask the user to clarify otherwise-unqualified dates and times.";

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    result["value"].clone()
}

async fn create(origin: &str, work: &Path, session: &str, preset: &str) {
    let value = call(
        origin,
        "session.create",
        json!({"sessionId":session,"cwd":work,"agentPreset":preset}),
    )
    .await;
    assert_eq!(value["sessionId"], session);
    assert_eq!(value["agentPreset"], preset);
}

async fn submit(origin: &str, session: &str, text: &str, zone: Option<&str>, steer: bool) {
    let mut input = prompt(session, text);
    match zone {
        Some(zone) => {
            input["clientTimeZone"] = json!(zone);
        }
        None => {
            input.as_object_mut().unwrap().remove("clientTimeZone");
        }
    }
    input["mode"] = json!(if steer { "steer" } else { "queue" });
    call(origin, "session.prompt", input).await;
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "time-context-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["hasMore"], false);
    history_events(&result)
}

async fn ended(origin: &str, session: &str, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, session).await;
            let ends: Vec<_> = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect();
            if ends.len() == turns {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn clock_events(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "time-context"
        })
        .cloned()
        .collect()
}

fn clock_text(event: &Value) -> &str {
    event["data"]["source"]["sections"][0]["text"]
        .as_str()
        .unwrap()
}

fn clock_frame(event: &Value) -> String {
    format!(
        "<system-reminder>\n{}\n</system-reminder>",
        clock_text(event)
    )
}

fn wire_clocks(call: &ModelCall) -> Vec<&str> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .filter(|content| {
            content.starts_with("<system-reminder>\nTime sampled while preparing turn ")
        })
        .collect()
}

fn assert_wire(call: &ModelCall, readings: &[Value]) {
    assert_eq!(
        wire_clocks(call),
        readings.iter().map(clock_frame).collect::<Vec<_>>()
    );
    assert!(!call.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Time sampled while preparing turn "));
}

fn headers(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| event["type"] == "request/header")
        .cloned()
        .collect()
}

fn assert_clock(
    event: &Value,
    turn: u64,
    step: u64,
    zone: &str,
    policy: &str,
    previous: Option<i64>,
) {
    let now = event["time"].as_i64().unwrap();
    let zone_value: Tz = zone.parse().unwrap();
    let timestamp = DateTime::<Utc>::from_timestamp_millis(now)
        .unwrap()
        .with_timezone(&zone_value)
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string();
    let elapsed = match previous {
        None => "unavailable".to_owned(),
        Some(previous) => {
            let seconds = now.saturating_sub(previous).max(0) / 1000;
            let mut parts = Vec::new();
            if seconds >= 86400 {
                parts.push(format!("{}d", seconds / 86400));
            }
            if seconds % 86400 >= 3600 {
                parts.push(format!("{}h", seconds % 86400 / 3600));
            }
            if seconds % 3600 >= 60 {
                parts.push(format!("{}m", seconds % 3600 / 60));
            }
            parts.push(format!("{}s", seconds % 60));
            parts.join(" ")
        }
    };
    let baseline = if step == 1 {
        "model-visible message"
    } else {
        "step context"
    };
    let text = format!("Time sampled while preparing turn {turn}, step {step}: {timestamp}[{zone}]\n{policy}\nElapsed since the preceding {baseline}: {elapsed}.");
    assert_eq!(event["surfaceOp"], "append");
    assert_eq!(event["data"]["role"], "user");
    assert_eq!(
        event["data"]["source"],
        json!({"kind":"time-context","form":"snapshot","sections":[{"name":"time-context","text":text}]})
    );
    assert_eq!(
        event["data"]["content"],
        json!([{"type":"text","text":format!("<system-reminder>\n{text}\n</system-reminder>")} ])
    );
}

fn snapshot(name: &str, value: Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    assert_eq!(
        value,
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        "{}",
        serde_json::to_string_pretty(&value).unwrap()
    );
}

fn setup(profile: &Path, work: &Path, interval: Option<u64>) {
    fs::write(
        work.join("index.html"),
        "<title>Native Time Context</title>",
    )
    .unwrap();
    let interval = interval
        .map(|value| format!("  refreshIntervalMs: {value}\n"))
        .unwrap_or_default();
    private_document(
        &profile.join("settings.yaml"),
        &format!("time-context:\n  timeZone: UTC\n{interval}"),
    );
}

#[tokio::test]
async fn default_refresh_is_preset_scoped_and_replay_keeps_the_clock_and_request_prefix() {
    let profile = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let work = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    setup(profile.path(), work.path(), None);
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let settings = call(&origin, "settings.describe", json!({})).await;
    let configured = settings["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|namespace| namespace["ns"] == "time-context")
        .unwrap();
    assert_eq!(configured["value"]["refreshIntervalMs"], 600000);
    let session = "clock-standard-default";
    create(&origin, work.path(), session, "standard").await;
    submit(
        &origin,
        session,
        "Inspect the durable preparation clock.",
        Some("Etc/UTC"),
        false,
    )
    .await;
    let first = next(&mut calls).await;
    let initial = history(&origin, session).await;
    let readings = clock_events(&initial);
    assert_eq!(readings.len(), 1);
    assert_clock(&readings[0], 1, 1, "UTC", RESOLVED_UTC, None);
    assert_wire(&first, &readings);
    let mut request_clock_counts = vec![wire_clocks(&first).len()];
    let human = initial
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap();
    assert_eq!(human["data"]["source"]["clientTimeZone"], "UTC");
    let first_messages = first.payload["messages"].as_array().unwrap().clone();
    let first_headers = headers(&initial);
    assert_eq!(first_headers.len(), 1);
    mcp::tool_call(
        &first,
        "clock-default-todo",
        "todo_write",
        json!({"todos":[{"content":"Inspect the recorded clock","status":"completed"}]}),
    )
    .await;
    let second = next(&mut calls).await;
    assert_wire(&second, &readings);
    request_clock_counts.push(wire_clocks(&second).len());
    assert!(second.payload["messages"]
        .as_array()
        .unwrap()
        .starts_with(&first_messages));
    assert_eq!(clock_events(&history(&origin, session).await), readings);
    second
        .answer("The earlier clock remains in the durable request prefix.")
        .await;
    let committed = ended(&origin, session, 1).await;
    assert_eq!(headers(&committed), first_headers);
    let physical = transcript_path(profile.path(), session);
    let original_bytes = fs::read(&physical).unwrap();
    stop(child).await;

    let (restarted, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, committed);
    assert_eq!(fs::read(&physical).unwrap(), original_bytes);
    assert!(calls.try_recv().is_err());
    submit(
        &origin,
        session,
        "Continue without replacing the earlier clock.",
        Some("UTC"),
        false,
    )
    .await;
    let third = next(&mut calls).await;
    assert_wire(&third, &readings);
    request_clock_counts.push(wire_clocks(&third).len());
    assert!(third.payload["messages"]
        .as_array()
        .unwrap()
        .starts_with(&first_messages));
    third
        .answer("The same clock and source survived reopening.")
        .await;
    let resumed = ended(&origin, session, 2).await;
    assert_eq!(clock_events(&resumed), readings);
    assert_eq!(headers(&resumed), first_headers);

    let mut preset_counts = json!({"standard":clock_events(&resumed).len()});
    for (preset, session, expected) in [
        ("code", "clock-ptc-default", 1),
        ("minimal", "clock-minimal-default", 0),
    ] {
        create(&origin, work.path(), session, preset).await;
        submit(
            &origin,
            session,
            "Observe this preset's preparation context.",
            Some("UTC"),
            false,
        )
        .await;
        let request = next(&mut calls).await;
        let events = history(&origin, session).await;
        let clocks = clock_events(&events);
        assert_eq!(clocks.len(), expected);
        assert_wire(&request, &clocks);
        if let Some(event) = clocks.first() {
            assert_clock(event, 1, 1, "UTC", RESOLVED_UTC, None);
        }
        request
            .answer("The selected preset's preparation context is recorded.")
            .await;
        ended(&origin, session, 1).await;
        preset_counts[preset] = json!(clocks.len());
    }
    snapshot(
        "native-time-context-default.json",
        json!({"refreshIntervalMs":configured["value"]["refreshIntervalMs"],"presets":preset_counts,
        "standardRequestClockCounts":request_clock_counts,
        "source":{"kind":readings[0]["data"]["source"]["kind"],"form":readings[0]["data"]["source"]["form"],"sectionNames":readings[0]["data"]["source"]["sections"].as_array().unwrap().iter().map(|section|section["name"].clone()).collect::<Vec<_>>()},
        "promptSourceZone":human["data"]["source"]["clientTimeZone"],"earlierClockPreserved":clock_events(&resumed)==readings,"requestHeaders":headers(&resumed).len()}),
    );
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
}

#[tokio::test]
async fn zero_refresh_records_each_step_and_browser_zone_policy_without_rewriting_replay() {
    let profile = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let work = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    setup(profile.path(), work.path(), Some(0));
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let session = "clock-every-step";
    create(&origin, work.path(), session, "standard").await;
    submit(
        &origin,
        session,
        "Use the browser zone for this turn.",
        Some("America/New_York"),
        false,
    )
    .await;
    let first = next(&mut calls).await;
    let first_readings = clock_events(&history(&origin, session).await);
    assert_eq!(first_readings.len(), 1);
    assert_clock(
        &first_readings[0],
        1,
        1,
        "America/New_York",
        RESOLVED_NEW_YORK,
        None,
    );
    assert_wire(&first, &first_readings);
    let mut request_clock_counts = vec![wire_clocks(&first).len()];
    tokio::time::sleep(Duration::from_millis(1100)).await;
    mcp::tool_call(
        &first,
        "clock-second-step",
        "todo_write",
        json!({"todos":[{"content":"Observe the second clock","status":"completed"}]}),
    )
    .await;
    let second = next(&mut calls).await;
    let second_readings = clock_events(&history(&origin, session).await);
    assert_eq!(second_readings.len(), 2);
    assert_eq!(second_readings[0], first_readings[0]);
    assert_clock(
        &second_readings[1],
        1,
        2,
        "America/New_York",
        RESOLVED_NEW_YORK,
        first_readings[0]["time"].as_i64(),
    );
    assert_wire(&second, &second_readings);
    request_clock_counts.push(wire_clocks(&second).len());
    submit(
        &origin,
        session,
        "A second browser reports another zone in the same turn.",
        Some("Asia/Tokyo"),
        true,
    )
    .await;
    mcp::tool_call(
        &second,
        "clock-mixed-step",
        "todo_write",
        json!({"todos":[{"content":"Clarify mixed browser zones","status":"completed"}]}),
    )
    .await;
    let third = next(&mut calls).await;
    let readings = clock_events(&history(&origin, session).await);
    assert_eq!(readings.len(), 3);
    assert_eq!(&readings[..2], &second_readings);
    assert_clock(
        &readings[2],
        1,
        3,
        "UTC",
        MIXED,
        second_readings[1]["time"].as_i64(),
    );
    assert_wire(&third, &readings);
    request_clock_counts.push(wire_clocks(&third).len());
    third
        .answer("The model must clarify mixed browser zones.")
        .await;
    let committed = ended(&origin, session, 1).await;
    assert_eq!(headers(&committed).len(), 1);

    let missing_session = "clock-browser-missing";
    create(&origin, work.path(), missing_session, "standard").await;
    submit(
        &origin,
        missing_session,
        "No browser zone was supplied for this request.",
        None,
        false,
    )
    .await;
    let missing_request = next(&mut calls).await;
    let missing_readings = clock_events(&history(&origin, missing_session).await);
    assert_eq!(missing_readings.len(), 1);
    assert_clock(&missing_readings[0], 1, 1, "UTC", MISSING, None);
    assert_wire(&missing_request, &missing_readings);
    missing_request
        .answer("The browser zone must be clarified.")
        .await;
    let missing_committed = ended(&origin, missing_session, 1).await;
    let mut invalid = prompt(
        missing_session,
        "An invalid browser zone must not enter the log.",
    );
    invalid["clientTimeZone"] = json!("Mars/Olympus");
    let refused = rpc(&origin, "session.prompt", "clock-invalid-zone", invalid).await;
    assert_eq!(refused["ok"], false);
    assert_eq!(refused["error"]["code"], "invalid-time-zone");
    assert_eq!(history(&origin, missing_session).await, missing_committed);
    assert!(calls.try_recv().is_err());
    stop(child).await;

    let (restarted, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, committed);
    assert_eq!(history(&origin, missing_session).await, missing_committed);
    assert!(calls.try_recv().is_err());
    let previous_message = committed
        .iter()
        .rev()
        .find(|event| event["type"] == "assistant/message")
        .unwrap();
    submit(
        &origin,
        session,
        "Start another turn with one explicit browser zone.",
        Some("UTC"),
        false,
    )
    .await;
    let fourth = next(&mut calls).await;
    let resumed_readings = clock_events(&history(&origin, session).await);
    assert_eq!(resumed_readings.len(), 4);
    assert_eq!(&resumed_readings[..3], &readings);
    assert_clock(
        &resumed_readings[3],
        2,
        1,
        "UTC",
        RESOLVED_UTC,
        previous_message["time"].as_i64(),
    );
    assert_wire(&fourth, &resumed_readings);
    request_clock_counts.push(wire_clocks(&fourth).len());
    fourth
        .answer("The new turn uses its unique browser zone and the durable preceding message.")
        .await;
    let resumed = ended(&origin, session, 2).await;
    assert_eq!(headers(&resumed), headers(&committed));
    let policies: Vec<_> = resumed_readings
        .iter()
        .map(|event| {
            let lines: Vec<_> = clock_text(event).lines().collect();
            json!({"policy":lines[1],"elapsedBaseline":lines[2].split(':').next().unwrap()})
        })
        .collect();
    snapshot(
        "native-time-context-every-step.json",
        json!({"refreshIntervalMs":0,"modelRequestClockCounts":request_clock_counts,
        "readings":policies,"missingPolicy":clock_text(&missing_readings[0]).lines().nth(1).unwrap(),"invalidZoneCode":refused["error"]["code"],
        "replayedClockEventsPreserved":clock_events(&resumed)[..3]==readings,"requestHeaders":headers(&resumed).len()}),
    );
    stop(restarted).await;
}
