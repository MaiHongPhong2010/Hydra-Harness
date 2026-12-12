//! Run one durable chat turn without opening a Web server.

use clap::{Arg, Command};
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    io::{self, Write},
    path::Path,
    process::ExitCode,
    sync::Arc,
};
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::{
    chat::{Chat, Surface},
    model::Model,
    session_log::Store,
    workspace,
};

pub(super) fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let matches = Command::new("hydra-host-rust --profile headless")
        .about("Answer one task, print the final assistant message, and exit.")
        .no_binary_name(true)
        .arg(
            Arg::new("task")
                .value_name("TASK")
                .help("The task text, with multiple arguments joined by spaces")
                .num_args(1..)
                .required(true),
        )
        .try_get_matches_from(args);
    let task = match matches {
        Ok(matches) => matches
            .get_many::<String>("task")
            .expect("task is required")
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        Err(error) => {
            let exit = error.use_stderr().then_some(ExitCode::FAILURE);
            let _ = error.print();
            return exit.unwrap_or(ExitCode::SUCCESS);
        }
    };
    if task.trim().is_empty() {
        eprintln!("hydra: a task is required");
        return ExitCode::FAILURE;
    }
    match run_task(&task) {
        Ok(exit) => exit,
        Err(error) => {
            eprintln!("hydra: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_task(task: &str) -> io::Result<ExitCode> {
    let profile = super::cli::profile()?
        .ok_or_else(|| io::Error::other("Headless requires an absolute HYDRA_HOME"))?;
    let cwd = workspace::canonical_directory(&env::current_dir()?)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let chat = Chat::open(
                profile.clone(),
                Model::configured()?,
                true,
                None,
                Surface::Headless,
            )?;
            let outcome = Box::pin(submit(&chat, &profile, &cwd, task)).await;
            chat.shutdown().await;
            outcome?.report()
        })
}

async fn submit(chat: &Arc<Chat>, profile: &Path, cwd: &str, task: &str) -> io::Result<Outcome> {
    let id = format!("session-{}", Uuid::new_v4());
    checked(&Box::pin(chat.create(&json!({"sessionId":id,"cwd":cwd}))).await)?;
    let permit = Arc::new(Semaphore::new(1))
        .try_acquire_owned()
        .expect("the one-shot runner has one prompt permit");
    let request_id = Uuid::new_v4().to_string();
    let prompt = json!({"sessionId":id,"mode":"queue","content":[{"type":"text","text":task}]});
    checked(&Box::pin(chat.prompt(prompt, &request_id, permit)).await)?;

    let idle = chat.wait_for_automation_idle(&id);
    tokio::pin!(idle);
    let interrupted = tokio::select! {
        biased;
        result = &mut idle => {
            result?;
            false
        }
        signal = tokio::signal::ctrl_c() => {
            checked(&chat.cancel(&json!({"sessionId":id})))?;
            idle.await?;
            signal?;
            true
        }
    };
    let store = Store::open(profile)?;
    let artifact = store
        .artifacts(Some(&id))?
        .pop()
        .ok_or_else(|| io::Error::other("the admitted task has no transcript"))?;
    let transcript = store.read_owned(&artifact)?;
    Outcome::from_events(transcript.events, interrupted)
}

fn checked(result: &Value) -> io::Result<()> {
    if result["ok"] == true {
        Ok(())
    } else {
        let error = &result["error"];
        Err(io::Error::other(format!(
            "{}: {}",
            error["code"].as_str().unwrap_or("internal"),
            error["message"].as_str().unwrap_or("chat request failed")
        )))
    }
}

struct Outcome {
    text: String,
    reason: Value,
    interrupted: bool,
}

impl Outcome {
    fn from_events(events: Vec<Value>, interrupted: bool) -> io::Result<Self> {
        let mut text = String::new();
        let mut reason = None;
        for event in events {
            let data = &event["data"];
            match event["type"].as_str() {
                Some("assistant/message") => {
                    let content = data["message"]["content"]
                        .as_array()
                        .ok_or_else(|| io::Error::other("assistant message content is missing"))?;
                    let joined = content
                        .iter()
                        .filter(|part| part["type"] == "text")
                        .filter_map(|part| part["text"].as_str())
                        .collect::<String>();
                    if !joined.is_empty() {
                        text = joined;
                    }
                }
                Some("turn/end") => reason = Some(data["reason"].clone()),
                _ => {}
            }
        }
        let reason =
            reason.ok_or_else(|| io::Error::other("the task has no recorded turn outcome"))?;
        Ok(Self {
            text,
            reason,
            interrupted,
        })
    }

    fn report(self) -> io::Result<ExitCode> {
        writeln!(io::stdout().lock(), "{}", self.text)?;
        let kind = self.reason["kind"].as_str();
        if kind == Some("error") {
            let error = &self.reason["error"];
            eprintln!(
                "hydra: {}: {}",
                error["code"].as_str().unwrap_or("UNKNOWN"),
                error["message"].as_str().unwrap_or("task failed")
            );
        }
        Ok(if self.interrupted {
            ExitCode::from(130)
        } else if kind == Some("completed") {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }
}
