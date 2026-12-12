//! Activate a smaller proposed route only after durable compaction succeeds.

use super::*;

const SMALL: &str = "switch-small";
const KEY: &str = "HYDRA_SWITCH_COMPACTION_KEY";
const TRIGGER: &str = "Original queued switch prompt.";
const RECOVERY: &str = "Recover on the previous larger model.";
const CHECKPOINT: &str = "Preserve the task, previous decisions, and recent conversation.";

fn configure(profile: &Path, endpoint: &str) {
    private_document(
        &profile.join(".env"),
        &format!("{KEY}=fixture-switch-key\n"),
    );
    private_document(&profile.join("settings.yaml"), &json!({
        "llm-deepseek":{"baseURL":endpoint,"apiKeyEnv":KEY,"maxTokens":128,
            "models":[{"id":MODEL_ID,"contextWindow":1000000},{"id":SMALL,"contextWindow":12000}],
            "retryPolicy":{"mode":"normal","maxRetries":0}},
        "agent-default-model":{"provider":"deepseek-official","model":MODEL_ID},
        "compaction-basic":{"auto":true,"maxTokens":256,"retainTokens":200,"compactionRetries":0,
            "modelPolicies":[{"provider":"deepseek-official","model":SMALL,"thresholdRatio":0.8,
                "headroomTokens":0,"retainTokens":200}]},
        "plugins":{"enabled":{"hydra-native:time-context":false}}
    }).to_string());
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>Proposed route compaction</title>",
    )
    .unwrap();
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove(KEY)
        .env_remove("DEEPSEEK_BASE_URL");
    start_command(command).await
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"].clone()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let page = request(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(page["hasMore"], false);
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn ended(origin: &str, id: &str, count: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            if rows.iter().filter(|row| row["type"] == "turn/end").count() == count {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>, model: &str) -> ModelCall {
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.payload["model"], model, "{}", call.payload);
    assert_eq!(
        call.authorization.as_deref(),
        Some("Bearer fixture-switch-key")
    );
    call
}

async fn submit(origin: &str, id: &str, text: &str) {
    request(origin, "session.prompt", prompt(id, text)).await;
}

async fn select(origin: &str, id: &str, model: &str) {
    let result = request(
        origin,
        "session.selectModel",
        json!({"sessionId":id,"provider":"deepseek-official","model":model}),
    )
    .await;
    assert_eq!(result["selected"]["model"], model);
}

async fn current(origin: &str, id: &str) -> Value {
    request(origin, "session.models", json!({"sessionId":id})).await["current"].clone()
}

fn texts(call: &ModelCall) -> String {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| {
            if let Some(text) = message["content"].as_str() {
                return vec![text];
            }
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part["text"].as_str())
                .collect()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn latest_route(rows: &[Value]) -> &Value {
    &rows
        .iter()
        .rev()
        .find(|row| row["type"] == "request/header")
        .unwrap()["data"]["header"]["config"]
}

fn has_prompt(rows: &[Value], text: &str) -> bool {
    rows.iter().any(|row| {
        row["type"] == "user/message"
            && row["data"]["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["text"] == text))
    })
}

fn terminal(rows: &[Value]) -> &Value {
    &rows
        .iter()
        .rev()
        .find(|row| row["type"] == "turn/end")
        .unwrap()["data"]["reason"]
}

#[tokio::test]
async fn chat_switches_between_small_providers_with_the_same_model_id_and_keeps_the_transcript() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    let (first, mut left) = start_model().await;
    let (second, mut right) = start_model().await;
    let route = |url: &str, key: &str| {
        json!({"baseURL":url,"apiKeyEnv":key,"api":"openai-completions",
            "models":[{"id":MODEL_ID,"contextWindow":32768,"maxTokens":128}],
            "retryPolicy":{"mode":"normal","maxRetries":0}})
    };
    private_document(
        &profile.path().join(".env"),
        "HYDRA_SWITCH_LEFT=fixture-left\nHYDRA_SWITCH_RIGHT=fixture-right\n",
    );
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({
            "llm-pi-ai":{"providers":{
                "left":route(&first,"HYDRA_SWITCH_LEFT"),
                "right":route(&second,"HYDRA_SWITCH_RIGHT")
            }},
            "agent-default-model":{"provider":"left","model":MODEL_ID},
            "plugins":{"enabled":{"hydra-native:session-title-first-prompt-llm":false,
                "hydra-native:session-title-all-prompts-llm":false}}
        })
        .to_string(),
    );
    let (child, origin) = start(profile.path(), assets.path()).await;
    let id = "small-provider-switch";
    request(
        &origin,
        "session.create",
        json!({"sessionId":id,"cwd":assets.path(),"agentPreset":"chat"}),
    )
    .await;
    let mut observed = Vec::new();
    for (index, provider) in ["left", "right", "left"].into_iter().enumerate() {
        let selected = request(
            &origin,
            "session.selectModel",
            json!({"sessionId":id,"provider":provider,"model":MODEL_ID}),
        )
        .await;
        assert_eq!(selected["selected"]["provider"], provider);
        submit(&origin, id, &format!("Remember turn {}.", index + 1)).await;
        let calls = if provider == "left" {
            &mut left
        } else {
            &mut right
        };
        let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
        assert_eq!(
            call.authorization.as_deref().unwrap_or_default(),
            format!("Bearer fixture-{provider}")
        );
        let prompt = texts(&call);
        for turn in 1..=index + 1 {
            assert!(prompt.contains(&format!("Remember turn {turn}.")));
        }
        call.answer(&format!("Saved turn {}.", index + 1)).await;
        let rows = ended(&origin, id, index + 1).await;
        observed.push(json!({"provider":latest_route(&rows)["provider"],
            "reason":terminal(&rows)["kind"],"turn":index+1}));
    }
    assert!(left.try_recv().is_err() && right.try_recv().is_err());
    stop(child).await;
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-small-provider-switch.json"
    ))
    .unwrap();
    assert_eq!(json!(observed), expected);
}

#[tokio::test]
async fn proposed_model_compaction_commits_destination_after_summary_and_recovers_queued_input_on_failure(
) {
    let old_text = "Previous durable context. ".repeat(3000);
    let recent_text = "Recent context. ".repeat(100);
    let mut observed = Vec::new();
    for case in [
        "success",
        "empty-summary",
        "oversized-summary",
        "no-safe-range",
    ] {
        let profile = tempfile::tempdir().unwrap();
        let assets = tempfile::tempdir().unwrap();
        let (endpoint, mut calls) = start_model_with_ids(&[MODEL_ID, SMALL]).await;
        configure(profile.path(), &endpoint);
        let (child, origin) = start(profile.path(), assets.path()).await;
        let id = format!("switch-{}", case);
        request(
            &origin,
            "session.create",
            json!({"sessionId":id,"cwd":assets.path()}),
        )
        .await;
        submit(&origin, &id, &old_text).await;
        let old = next(&mut calls, MODEL_ID).await;
        assert!(texts(&old).contains(&old_text));
        assert!(texts(&old).contains(&working_directory_context(assets.path())));
        if case == "no-safe-range" {
            old.finish().await;
        } else {
            old.answer("Recorded the previous context.").await;
        }
        let mut turns = 1;
        let mut before = ended(&origin, &id, turns).await;
        if case != "no-safe-range" {
            submit(&origin, &id, &recent_text).await;
            next(&mut calls, MODEL_ID)
                .await
                .answer("Recorded the recent context.")
                .await;
            turns += 1;
            before = ended(&origin, &id, turns).await;
        } else {
            assert_eq!(terminal(&before)["kind"], "error");
            assert_eq!(
                before
                    .iter()
                    .filter(|row| row["type"] == "user/message")
                    .count(),
                2
            );
            assert_eq!(
                before
                    .iter()
                    .filter(|row| {
                        row["type"] == "user/message"
                            && row["data"]["source"]["sections"].as_array().is_some_and(
                                |sections| {
                                    sections.iter().any(|section| {
                                        section["name"] == "working-directory:current"
                                    })
                                },
                            )
                    })
                    .count(),
                1
            );
        }
        assert_eq!(latest_route(&before)["model"], MODEL_ID);
        select(&origin, &id, SMALL).await;
        assert_eq!(current(&origin, &id).await["model"], SMALL);
        assert_eq!(
            history(&origin, &id).await,
            before,
            "selection must not activate the route or call a model"
        );
        assert!(calls.try_recv().is_err());
        submit(&origin, &id, TRIGGER).await;
        if case != "no-safe-range" {
            let summary = next(&mut calls, MODEL_ID).await;
            assert_eq!(summary.payload["max_tokens"], 256);
            assert!(texts(&summary).contains(&old_text));
            assert!(!texts(&summary).contains(TRIGGER));
            let during = history(&origin, &id).await;
            assert_eq!(latest_route(&during)["model"], MODEL_ID);
            assert!(!has_prompt(&during, TRIGGER));
            assert_eq!(
                during
                    .iter()
                    .filter(|row| row["type"] == "step/start")
                    .count(),
                before
                    .iter()
                    .filter(|row| row["type"] == "step/start")
                    .count()
            );
            match case {
                "success" => summary.answer(CHECKPOINT).await,
                "empty-summary" => summary.finish().await,
                "oversized-summary" => summary.answer(&old_text.repeat(2)).await,
                _ => unreachable!(),
            }
        }
        turns += 1;
        if case == "success" {
            let destination = next(&mut calls, SMALL).await;
            let content = texts(&destination);
            assert!(content.contains(CHECKPOINT));
            assert!(content.contains(TRIGGER));
            assert!(content.contains(&recent_text));
            assert!(!content.contains(&old_text));
            destination
                .answer("The smaller model accepted the compacted conversation.")
                .await;
        }
        let after = ended(&origin, &id, turns).await;
        let summaries: Vec<_> = after
            .iter()
            .filter(|row| row["type"] == "compaction/summary")
            .collect();
        let successful = case == "success";
        if successful {
            assert_eq!(terminal(&after)["kind"], "completed");
            assert_eq!(summaries.len(), 1);
            assert_eq!(summaries[0]["data"]["model"], MODEL_ID);
            let previous_seq = before.last().unwrap()["seq"].as_u64().unwrap();
            let started = after
                .iter()
                .find(|row| {
                    row["type"] == "turn/start" && row["seq"].as_u64().unwrap() > previous_seq
                })
                .unwrap();
            let compacting = after
                .iter()
                .find(|row| {
                    row["type"] == "compaction/start" && row["seq"].as_u64().unwrap() > previous_seq
                })
                .unwrap();
            let step = after
                .iter()
                .find(|row| {
                    row["type"] == "step/start" && row["seq"].as_u64().unwrap() > previous_seq
                })
                .unwrap();
            assert_eq!(compacting["data"]["turn"], started["data"]["turn"]);
            assert!(started["seq"].as_u64().unwrap() < compacting["seq"].as_u64().unwrap());
            assert!(summaries[0]["seq"].as_u64().unwrap() < step["seq"].as_u64().unwrap());
            let destination = after
                .iter()
                .find(|row| {
                    row["type"] == "request/header"
                        && row["data"]["header"]["config"]["model"] == SMALL
                })
                .unwrap();
            assert!(summaries[0]["seq"].as_u64().unwrap() < destination["seq"].as_u64().unwrap());
            assert_eq!(latest_route(&after)["model"], SMALL);
            assert!(has_prompt(&after, TRIGGER));
        } else {
            assert_eq!(terminal(&after)["kind"], "error");
            assert_eq!(
                terminal(&after)["error"]["code"],
                "MODEL_SWITCH_COMPACTION_FAILED",
                "{}",
                terminal(&after)
            );
            assert!(summaries.is_empty());
            assert_eq!(latest_route(&after)["model"], MODEL_ID);
            assert!(!has_prompt(&after, TRIGGER));
            assert_eq!(
                after
                    .iter()
                    .filter(|row| row["type"] == "step/start")
                    .count(),
                before
                    .iter()
                    .filter(|row| row["type"] == "step/start")
                    .count()
            );
            assert_eq!(
                current(&origin, &id).await["model"],
                SMALL,
                "proposed selection remains available for retry"
            );
            assert!(calls.try_recv().is_err());
        }
        stop(child).await;
        let (child, origin) = start(profile.path(), assets.path()).await;
        assert_eq!(history(&origin, &id).await, after);
        assert_eq!(
            current(&origin, &id).await["model"],
            if successful { SMALL } else { MODEL_ID },
            "restart resumes the durable request route"
        );
        if !successful {
            select(&origin, &id, MODEL_ID).await;
            submit(&origin, &id, RECOVERY).await;
            let recovered = next(&mut calls, MODEL_ID).await;
            let content = texts(&recovered);
            assert!(
                content.contains(TRIGGER),
                "failed switch must preserve its queued prompt"
            );
            assert!(
                !content.contains(RECOVERY),
                "next-turn inputs are claimed one turn at a time"
            );
            recovered
                .answer("Recovered the original queued prompt on the larger model.")
                .await;
            let following = next(&mut calls, MODEL_ID).await;
            assert!(texts(&following).contains(RECOVERY));
            following
                .answer("Processed the following queued recovery turn.")
                .await;
            let recovered = ended(&origin, &id, turns + 2).await;
            assert_eq!(terminal(&recovered)["kind"], "completed");
            assert!(has_prompt(&recovered, TRIGGER));
            assert!(has_prompt(&recovered, RECOVERY));
            assert_eq!(latest_route(&recovered)["model"], MODEL_ID);
        }
        stop(child).await;
        observed.push(json!({"case":case,"selectionDeferred":true,"summaryUsesPreviousModel":case != "no-safe-range",
            "destinationActivated":successful,"summaryBeforeDestination":successful,"previousHeaderPreserved":!successful,
            "queuedPromptRecovered":!successful,"restartUnchanged":true}));
    }
    assert_eq!(
        json!(observed),
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-model-switch-compaction.json"
        ))
        .unwrap()
    );
}
