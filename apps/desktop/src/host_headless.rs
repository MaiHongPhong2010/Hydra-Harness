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
use tokio::sync::{watch, Semaphore};
use uuid::Uuid;

use super::{
    chat::{Chat, Surface},
    model::Model,
    process,
    session_log::Store,
    shell, shell_sandbox, workspace,
};

pub(super) fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let matches = Command::new("hydra-harness --profile headless")
        .about("Answer one task, print the final assistant message, and exit.")
        .no_binary_name(true)
        .arg(
            Arg::new("verify")
                .long("verify")
                .value_name("COMMAND")
                .help("Run a trusted shell check in the original directory after a completed turn. Exit 2 if it fails."),
        )
        .arg(
            Arg::new("task")
                .value_name("TASK")
                .help("The task text, with multiple arguments joined by spaces")
                .num_args(1..)
                .required(true),
        )
        .try_get_matches_from(args);
    let matches = match matches {
        Ok(matches) => matches,
        Err(error) => {
            let exit = error.use_stderr().then_some(ExitCode::FAILURE);
            let _ = error.print();
            return exit.unwrap_or(ExitCode::SUCCESS);
        }
    };
    let task = matches
        .get_many::<String>("task")
        .expect("task is required")
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    if task.trim().is_empty() {
        eprintln!("hydra: a task is required");
        return ExitCode::FAILURE;
    }
    match run_task(
        &task,
        matches.get_one::<String>("verify").map(String::as_str),
    ) {
        Ok(exit) => exit,
        Err(error) => {
            eprintln!("hydra: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_task(task: &str, command: Option<&str>) -> io::Result<ExitCode> {
    let request = command
        .map(|command| {
            shell::Request::parse(
                &json!({"command": command, "description": "Check the final workspace"})
                    .to_string(),
            )
        })
        .transpose()?;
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
            let outcome = Box::pin(submit(&chat, &profile, &cwd, task, request)).await;
            chat.shutdown().await;
            let (outcome, check) = outcome?;
            let exit = outcome.report()?;
            if let Some(check) = check.filter(|_| exit == ExitCode::SUCCESS) {
                return verify(check).await;
            }
            Ok(exit)
        })
}

async fn submit(
    chat: &Arc<Chat>,
    profile: &Path,
    cwd: &str,
    task: &str,
    request: Option<shell::Request>,
) -> io::Result<(Outcome, Option<shell::Resolved>)> {
    let id = format!("session-{}", Uuid::new_v4());
    checked(&Box::pin(chat.create(&json!({"sessionId":id,"cwd":cwd}))).await)?;
    let check = match request {
        Some(request) => Some(chat.headless_check(&id, request).await?),
        None => None,
    };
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
    Ok((Outcome::from_events(transcript.events, interrupted)?, check))
}

/// The caller owns this command. Its output and exit status never enter the model conversation.
async fn verify(mut check: shell::Resolved) -> io::Result<ExitCode> {
    let root = check.spec.cwd.clone();
    if root.canonicalize()? != root {
        return Err(io::Error::other(
            "verification directory changed during the turn",
        ));
    }
    shell_sandbox::wrap(&mut check.spec, check.mode, &root)?;
    let process = process::spawn(check.spec)?;
    let (cancel, signal) = watch::channel(false);
    let running = shell::run(process.clone(), check.timeout, &signal, check.mode);
    tokio::pin!(running);
    let result = tokio::select! {
        biased;
        result = &mut running => result,
        interrupt = tokio::signal::ctrl_c() => {
            cancel.send_replace(true);
            let result = running.await;
            interrupt.and(result)
        }
    };
    process.shutdown().await?;
    let output = result?;
    let (status, exit) = verification_status(&output);
    let mut receipt = json!({"status":status,"exitCode":output.value["exitCode"]});
    if exit != ExitCode::SUCCESS {
        // Spill files belong to the reaped process. Only the bounded stream tails remain available.
        for stream in ["stdout", "stderr"] {
            let captured = &output.value[stream];
            receipt[stream] = json!({"text":captured["text"],"truncated":captured["truncated"]});
        }
    }
    writeln!(io::stderr().lock(), "hydra: verification {receipt}")?;
    Ok(exit)
}

fn verification_status(output: &shell::Output) -> (&'static str, ExitCode) {
    if output.aborted {
        ("cancelled", ExitCode::from(130))
    } else if output.failed {
        ("error", ExitCode::FAILURE)
    } else if output.value["timedOut"] == true {
        ("timeout", ExitCode::from(2))
    } else if output.value["exitCode"] == 0 {
        ("passed", ExitCode::SUCCESS)
    } else {
        ("failed", ExitCode::from(2))
    }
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
