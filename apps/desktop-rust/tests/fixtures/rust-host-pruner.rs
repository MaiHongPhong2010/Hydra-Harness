//! Exercise optional pruning through executable requests and persisted replacement pairs.

use super::*;

const MARKER: &str = "\n\n[... tool result middle pruned ...]\n\n";

fn configure(profile: &Path, endpoint: &str, enabled: bool, capacity: u64, prune: Value) {
    private_document(&profile.join("settings.yaml"), &json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":capacity}],"retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},
        "plugins":{"enabled":{"hydra-native:tool-result-pruner":enabled}},
        "compaction-basic":{"retainTokens":0,"maxTokens":64,"headroomTokens":0,"compactionRetries":0},
        "compaction-tool-result-pruner":prune,
    }).to_string());
}
fn budgets() -> Value {
    json!({"thresholdChars":128,"headChars":16,"tailChars":16})
}

async fn web(profile: &Path, assets: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, assets, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}
async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn browser_snapshot_selection_retains_rich_order_and_all_result_metadata_after_restart() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Pruning fixture</title>",
    )
    .unwrap();
    fs::write(work.path().join("bulk.txt"), "Seed.").unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, true, 1_000_000, budgets());
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    let id = "browser-prune";
    let workspace = rpc(
        &origin,
        "workspace.create",
        "workspace",
        json!({"path":work.path()}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "create",
            json!({"sessionId":id,"workspaceId":workspace["value"]["workspace"]["workspaceId"]})
        )
        .await["ok"],
        true
    );
    let mut mux = socket(&origin, "events.mux").await;
    let mut payload = prompt(id, "Establish browser-like tool results.");
    payload["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"image","data":PNG,"mediaType":"image/png"}));
    assert_eq!(
        rpc(&origin, "session.prompt", "seed", payload).await["ok"],
        true
    );
    let first = next_call(&mut calls).await;
    let batch:Vec<_>=(0..5).map(|index|json!({"index":index,"id":format!("snapshot-{index}"),"function":{"name":"read","arguments":"{\"file_path\":\"bulk.txt\"}"}})).collect();
    first
        .event(json!({"choices":[{"delta":{"tool_calls":batch},"finish_reason":"tool_calls"}]}))
        .await;
    first.send("data: [DONE]\n\n").await;
    drop(first);
    next_call(&mut calls).await.answer("Established.").await;
    ended(&mut mux).await;
    stop(child).await;
    let path = transcript_path(profile.path(), id);
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let mut rows: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let image = rows
        .iter()
        .find(|row| row["type"] == "user/message")
        .unwrap()["data"]["content"][1]
        .clone();
    let mut original_seqs = Vec::new();
    for (index, row) in rows
        .iter_mut()
        .filter(|row| row["type"] == "tool/result")
        .enumerate()
    {
        original_seqs.push(row["seq"].as_u64().unwrap());
        assert_ne!(
            row["data"]["message"]["content"][0]["isError"], true,
            "{row}"
        );
        row["data"]["message"]["content"][0]["content"] = json!([
            {"type":"text","text":"😀".repeat(20000)},image,{"type":"text","text":"尾".repeat(24)}]);
        row["data"]["meta"] = json!({"browser":{"tabId":if index<2{json!(1)}else if index<4{json!(2)}else{json!("invalid")},"revision":index,"hash":format!("hash-{index}")},"keep":{"future":[1,2]}});
        row["data"]["futureField"] = json!({"retained":true});
        if index == 3 {
            row["data"]["error"] = json!({"name":"FixtureError","code":"FIXTURE"});
            row["data"]["message"]["content"][0]["isError"] = json!(true);
        }
    }
    let last = rows.last().unwrap();
    let next_seq = last["seq"].as_u64().unwrap() + 1;
    rows.push(json!({
        "type":"image/offload","seq":next_seq,"time":last["time"],
        "data":{"targets":[{"seq":original_seqs[0],"imageIndexes":[0]}]},
    }));
    fs::write(
        &path,
        rows.iter()
            .cloned()
            .flat_map(checksummed_frame)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    configure(profile.path(), &endpoint, true, 25000, budgets());
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    for iteration in 0..2 {
        let continuation = rpc(
            &origin,
            "session.prompt",
            &format!("continue-{iteration}"),
            prompt(id, "Continue."),
        )
        .await;
        assert_eq!(continuation["ok"], true, "{continuation}");
        let call = next_call(&mut calls).await;
        assert!(!call.payload.to_string().contains("compaction engine"));
        let images = call.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .filter(|part| part["type"] == "image_url")
            .collect::<Vec<_>>();
        assert_eq!(images.len(), 5);
        let original = image::load_from_memory(&STANDARD.decode(PNG).unwrap())
            .unwrap()
            .to_rgba8();
        for part in images {
            let (mime, data) = part["image_url"]["url"]
                .as_str()
                .unwrap()
                .strip_prefix("data:")
                .unwrap()
                .split_once(";base64,")
                .unwrap();
            let bytes = STANDARD.decode(data).unwrap();
            let expected_mime = match image::guess_format(&bytes).unwrap() {
                image::ImageFormat::Png => "image/png",
                image::ImageFormat::WebP => "image/webp",
                image::ImageFormat::Jpeg => "image/jpeg",
                image::ImageFormat::Gif => "image/gif",
                other => panic!("Unexpected pruned request image: {other:?}"),
            };
            assert_eq!(mime, expected_mime);
            assert_eq!(
                image::load_from_memory(&bytes).unwrap().to_rgba8(),
                original
            );
        }
        let original_bytes = rpc(
            &origin,
            "session.attachment",
            &format!("source-image-{iteration}"),
            json!({"sessionId":id,"attachmentId":image["attachment"]["attachmentId"]}),
        )
        .await;
        assert_eq!(original_bytes["ok"], true, "{original_bytes}");
        assert_eq!(
            original_bytes["value"],
            json!({"attachment":image["attachment"],"data":NORMALIZED_PNG_WEBP})
        );
        let pruned = call.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["tool_call_id"] == "snapshot-0")
            .unwrap();
        assert!(pruned["content"].as_str().unwrap().contains(
            &super::super::pi_ai_image_budget::expected_mapped_placeholder(
                profile.path(),
                &image["attachment"]
            ),
        ));
        call.answer("Continued.").await;
        ended(&mut mux).await;
        let events = history_events(
            &rpc(
                &origin,
                "session.history",
                "history",
                json!({"sessionId":id,"limit":500}),
            )
            .await,
        );
        let claims = prunes(&events);
        assert_eq!(claims.len(), 4, "iteration {iteration}");
        assert_eq!(
            claims
                .iter()
                .map(|claim| claim["data"]["shadowedRange"]["start"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![
                original_seqs[0],
                original_seqs[2],
                original_seqs[3],
                original_seqs[4]
            ]
        );
        for claim in claims {
            let (_before, after) = verify_pair(&events, claim);
            let content = after["data"]["message"]["content"][0]["content"]
                .as_array()
                .unwrap();
            assert_eq!(content,json!([{"type":"text","text":format!("{}{MARKER}","😀".repeat(16))},image,{"type":"text","text":"尾".repeat(16)}]).as_array().unwrap());
        }
    }
    stop(child).await;
}

#[tokio::test]
async fn pruning_settings_validate_edits_without_changing_the_saved_document_on_rejection() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Pruning settings</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, true, 10000, budgets());
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    let description = rpc(&origin, "settings.describe", "describe", json!({})).await;
    let section = description["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["ns"] == "compaction-tool-result-pruner")
        .unwrap();
    assert_eq!(section["value"], budgets());
    let file = profile.path().join("settings.yaml");
    let original = fs::read(&file).unwrap();
    let rejected=rpc(&origin,"settings.update","invalid",json!({"ns":"compaction-tool-result-pruner","expectedRevision":section["revision"],"patch":{"thresholdChars":1}})).await;
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(fs::read(&file).unwrap(), original);
    let accepted=rpc(&origin,"settings.update","valid",json!({"ns":"compaction-tool-result-pruner","expectedRevision":section["revision"],"patch":{"headChars":8.0}})).await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    let pending = rpc(
        &origin,
        "pluginInventory/setEnabled",
        "disable-pruner",
        json!({"args":{"request":{"entryId":"hydra-native:tool-result-pruner","enabled":false}}}),
    )
    .await;
    assert_eq!(pending["value"]["restartRequired"], true, "{pending}");
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
    let description = rpc(&origin, "settings.describe", "reopened", json!({})).await;
    let section = description["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["ns"] == "compaction-tool-result-pruner")
        .unwrap();
    assert_eq!(section["value"]["headChars"].as_f64(), Some(8.0));
    let inventory = rpc(
        &origin,
        "pluginInventory/list",
        "inventory",
        json!({"args":{"request":{}}}),
    )
    .await;
    let entry = inventory["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["entryId"] == "hydra-native:tool-result-pruner")
        .unwrap();
    assert_eq!(entry["enabled"], false);
    assert_eq!(entry["restartRequired"], false);
    stop(child).await;
}
fn configured(profile: &Path, work: &Path) -> Command {
    let mut command = headless(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}
fn prunes(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| event["type"] == "compaction/prune")
        .collect()
}
fn verify_pair(events: &[Value], claim: &Value) -> (Value, Value) {
    let original_seq = claim["data"]["shadowedRange"]["start"].as_u64().unwrap();
    let original = &events[original_seq as usize];
    let replacement = &events[claim["seq"].as_u64().unwrap() as usize + 1];
    assert_eq!(claim["data"]["shadowedRange"]["end"], original_seq);
    assert_eq!(claim["data"]["shadowedSeqs"], json!([original_seq]));
    assert_eq!(replacement["type"], "tool/result");
    assert_eq!(
        replacement["surfaceOp"],
        json!({"op":"replace","start":original_seq,"end":original_seq})
    );
    assert_eq!(replacement["sourceEventSeqs"], json!([original_seq]));
    let mut retained = original["data"].clone();
    retained["message"]["content"][0]["content"] =
        replacement["data"]["message"]["content"][0]["content"].clone();
    assert_eq!(retained, replacement["data"]);
    (original.clone(), replacement.clone())
}

#[tokio::test]
async fn qualified_pressure_prunes_once_without_a_summary_and_below_pressure_leaves_output_whole() {
    for (enabled, pressure, expected) in [(true, true, 1), (true, false, 0), (false, false, 0)] {
        let mut capacity = 1_000_000;
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), &endpoint, enabled, capacity, budgets());
        fs::write(
            work.path().join("bulk.txt"),
            format!("{}TAIL_END", format!("{}\n", "😀A".repeat(50)).repeat(120)),
        )
        .unwrap();
        let child = configured(profile.path(), work.path())
            .arg("Read bulk.txt and finish.")
            .spawn()
            .unwrap();
        let first = next_call(&mut calls).await;
        if pressure {
            // Leave the assembled instructions and schemas room after the bulk result is pruned.
            let baseline = (first.payload.to_string().encode_utf16().count() as u64).div_ceil(4);
            capacity = (baseline + 1024) * 5 / 4 + 1;
            let path = profile.path().join("settings.yaml");
            let mut settings: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            settings["llm-pi-ai"]["providers"]["fixture"]["models"][0]["contextWindow"] =
                json!(capacity);
            private_document(&path, &settings.to_string());
        }
        mcp::tool_call(&first, "bulk", "read", json!({"file_path":"bulk.txt"})).await;
        let next = next_call(&mut calls).await;
        let input = next.payload["messages"].as_array().unwrap();
        assert!(
            !input.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("compaction engine"),
            "automatic summary after pruning with contextWindow={capacity}"
        );
        assert_eq!(input.last().unwrap()["role"], "tool");
        assert_eq!(
            input.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains(MARKER),
            expected == 1
        );
        next.answer("Pruned.").await;
        assert_eq!(finish(child).await.status.code(), Some(0));
        let events = saved_events(profile.path(), &endpoint).await;
        assert_eq!(prunes(&events).len(), expected);
        assert!(!events
            .iter()
            .any(|event| event["type"] == "compaction/summary"));
        if expected == 1 {
            let (original, replacement) = verify_pair(&events, prunes(&events)[0]);
            let before = original["data"]["message"]["content"][0]["content"][0]["text"]
                .as_str()
                .unwrap();
            let after = replacement["data"]["message"]["content"][0]["content"][0]["text"]
                .as_str()
                .unwrap();
            let points: Vec<_> = before.chars().collect();
            assert_eq!(
                after,
                format!(
                    "{}{MARKER}{}",
                    points[..16].iter().collect::<String>(),
                    points[points.len() - 16..].iter().collect::<String>()
                )
            );
            let observed = json!({"pruneCount":1,"originalRetained":before.contains("😀A"),"replacementText":after,"summaryCount":0,"finalText":events.iter().rev().find(|event|event["type"]=="assistant/message").unwrap()["data"]["message"]["content"][0]["text"]});
            assert_eq!(
                observed,
                serde_json::from_str::<Value>(include_str!(
                    "../snapshots/native-tool-result-pruning.json"
                ))
                .unwrap()
            );
        }
    }
}

#[tokio::test]
async fn overflow_summary_reads_pruned_input_and_pruning_progress_survives_summary_failure() {
    for failed_summary in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), &endpoint, true, 1_000_000, budgets());
        fs::write(work.path().join("bulk.txt"), "BULK_DETAIL ".repeat(2000)).unwrap();
        let child = configured(profile.path(), work.path())
            .arg(format!(
                "{}Read bulk.txt, record a todo and continue.",
                "PRUNE_BACKGROUND ".repeat(600)
            ))
            .spawn()
            .unwrap();
        let first = next_call(&mut calls).await;
        mcp::tool_call(&first, "bulk", "read", json!({"file_path":"bulk.txt"})).await;
        let second = next_call(&mut calls).await;
        mcp::tool_call(
            &second,
            "newest",
            "todo_write",
            json!({"todos":[{"content":"Keep the newest unit","status":"in_progress"}]}),
        )
        .await;
        let overflow = next_call(&mut calls).await;
        overflow
            .event(json!({"error":{"type":"context_length_exceeded","message":"private-overflow"}}))
            .await;
        drop(overflow);
        let summary = next_call(&mut calls).await;
        let serialized = summary.payload.to_string();
        assert!(
            serialized.contains("compaction engine")
                && serialized.contains("tool result middle pruned")
        );
        assert!(!serialized.contains("BULK_DETAIL BULK_DETAIL BULK_DETAIL"));
        assert!(!serialized.contains("Keep the newest unit"));
        if failed_summary {
            summary.event(json!({"error":{"type":"invalid_request_error","message":"private-summary-failure"}})).await;
            drop(summary);
        } else {
            summary.answer("The bulk file was read.").await;
        }
        let recovered = next_call(&mut calls).await;
        assert!(recovered
            .payload
            .to_string()
            .contains("Keep the newest unit"));
        assert_eq!(
            recovered
                .payload
                .to_string()
                .contains("tool result middle pruned"),
            failed_summary
        );
        recovered.answer("Recovered.").await;
        let output = finish(child).await;
        assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
        let events = saved_events(profile.path(), &endpoint).await;
        assert_eq!(prunes(&events).len(), 1);
        verify_pair(&events, prunes(&events)[0]);
        assert_eq!(
            events
                .iter()
                .filter(|event| event["type"] == "compaction/summary")
                .count(),
            usize::from(!failed_summary)
        );
        assert!(!events.iter().any(|event| event["type"] == "llm/retry"));
    }
}

#[tokio::test]
async fn malformed_pruning_settings_fail_before_a_model_request() {
    for invalid in [
        json!({"extra":1}),
        json!({"thresholdChars":0}),
        json!({"thresholdChars":10}),
        json!({"headChars":-1}),
        json!({"tailChars":0.5}),
        json!({"thresholdChars":null}),
        json!({"headChars":9_007_199_254_740_992u64}),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), &endpoint, true, 10000, invalid);
        let output = configured(profile.path(), work.path())
            .arg("Must not spend.")
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).is_empty());
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn deepseek_pruner_presets_apply_defaults_scoped_override_and_explicit_host_opt_out() {
    let mut observed = Vec::new();
    for (preset, opt_out, scoped) in [
        ("standard", false, false),
        ("code", false, false),
        ("cordis", false, false),
        ("standard", true, false),
        ("pruner-scoped", false, true),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        fs::write(
            assets.path().join("index.html"),
            "<title>Scoped pruning</title>",
        )
        .unwrap();
        fs::write(
            work.path().join("bulk.txt"),
            "UNICODE_DETAIL 😀\n".repeat(1800),
        )
        .unwrap();
        let (endpoint, mut calls) = start_model().await;
        configure(profile.path(), &endpoint, true, 1_000_000, json!({}));
        let settings_file = profile.path().join("settings.yaml");
        let mut settings: Value =
            serde_json::from_slice(&fs::read(&settings_file).unwrap()).unwrap();
        settings["plugins"]["enabled"]
            .as_object_mut()
            .unwrap()
            .remove("hydra-native:tool-result-pruner");
        if opt_out {
            settings["plugins"]["enabled"]["hydra-native:tool-result-pruner"] = json!(false);
        }
        private_document(&settings_file, &settings.to_string());
        let (child, origin) = web(profile.path(), assets.path(), &endpoint).await;
        if scoped {
            let copied = rpc(
                &origin,
                "agentPreset.copy",
                "copy-pruner",
                json!({"from":"standard","agentPreset":preset,"name":"Scoped pruner"}),
            )
            .await;
            assert_eq!(copied["ok"], true, "{copied}");
            let path = profile
                .path()
                .join(".agent-presets")
                .join(preset)
                .join("agent.cordis.yml");
            let mut rows: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            rows.retain(|row| {
                !row["name"]
                    .as_str()
                    .is_some_and(|name| name.contains("tool-result-pruner"))
            });
            rows.push(json!({"id":"scoped-pruner","name":"@deepseek-ai/dsh-compaction-tool-result-pruner","config":budgets()}));
            private_document(&path, &serde_json::to_string(&rows).unwrap());
        }
        let workspace = rpc(
            &origin,
            "workspace.create",
            "pruner-workspace",
            json!({"path":work.path()}),
        )
        .await;
        assert_eq!(workspace["ok"], true, "{workspace}");
        let opened = rpc(
            &origin,
            "session.create",
            "create-pruner",
            json!({"sessionId":"pruner-matrix","workspaceId":workspace["value"]["workspace"]["workspaceId"],"agentPreset":preset}),
        )
        .await;
        assert_eq!(opened["ok"], true, "{preset}: {opened}");
        let mut mux = socket(&origin, "events.mux").await;
        assert_eq!(
            rpc(
                &origin,
                "session.prompt",
                "prompt-pruner",
                prompt("pruner-matrix", "Read the large result and finish.")
            )
            .await["ok"],
            true
        );
        let first = next_call(&mut calls).await;
        let baseline = (first.payload.to_string().encode_utf16().count() as u64).div_ceil(4);
        settings["llm-pi-ai"]["providers"]["fixture"]["models"][0]["contextWindow"] =
            json!((baseline + 2048) * 5 / 4 + 1);
        private_document(&settings_file, &settings.to_string());
        let tool = if preset == "code" { "run_code" } else { "read" };
        let args = if preset == "code" {
            json!({"code":"console.log('UNICODE_DETAIL 😀 '.repeat(2400));","description":"Produce large text for pruning"})
        } else {
            json!({"file_path":"bulk.txt"})
        };
        mcp::tool_call(&first, "pruner-bulk", tool, args).await;
        let next = next_call(&mut calls).await;
        if next.payload.to_string().contains("compaction engine") {
            assert!(opt_out, "{preset} compacted despite the pruned budget");
            next.answer("The large result is available.").await;
            next_call(&mut calls).await.answer("Finished.").await;
        } else {
            next.answer("Finished.").await;
        }
        ended(&mut mux).await;
        let history = rpc(
            &origin,
            "session.history",
            "pruner-history",
            json!({"sessionId":"pruner-matrix","limit":1000}),
        )
        .await;
        let events = history_events(&history);
        let claims = prunes(&events);
        assert_eq!(claims.len(), usize::from(!opt_out), "{preset}");
        let (head, tail) = if scoped { (16, 16) } else { (4096, 1024) };
        if let Some(claim) = claims.first() {
            let (before, after) = verify_pair(&events, claim);
            let original = before["data"]["message"]["content"][0]["content"][0]["text"]
                .as_str()
                .unwrap();
            let replacement = after["data"]["message"]["content"][0]["content"][0]["text"]
                .as_str()
                .unwrap();
            let points: Vec<_> = original.chars().collect();
            assert_eq!(
                replacement,
                format!(
                    "{}{MARKER}{}",
                    points[..head].iter().collect::<String>(),
                    points[points.len() - tail..].iter().collect::<String>()
                )
            );
        }
        observed.push(json!({"preset":preset,"tool":tool,"explicitOptOut":opt_out,"prunes":claims.len(),"headChars":if opt_out {0}else{head},"tailChars":if opt_out {0}else{tail}}));
        stop(child).await;
    }
    assert_eq!(
        json!(observed),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-pruner-presets.json"))
            .unwrap()
    );
}
