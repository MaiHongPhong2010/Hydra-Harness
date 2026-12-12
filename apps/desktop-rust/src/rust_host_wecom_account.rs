//! WeCom CLI account status and QR-code binding through the managed command owner.

use super::cli_account_executor::{self, CommandResult, Stream};
use std::{path::Path, time::Duration};
use tokio::sync::watch;

const AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(600);
const BOT_ID_BYTES: usize = 256;

/// The two account operations owned by the WeCom connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Check,
    Connect,
}

/// The active phase determines whether a QR-code link can still authorize the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Authorizing,
    Checking,
}

/// Credential-free authorization observed from `wecom-cli auth show`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    pub connected: bool,
    pub bot_id: Option<String>,
}

/// Failure fields can be exposed without retaining the CLI's output or arguments.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub code: &'static str,
    pub command: &'static str,
    pub exit_code: Option<i32>,
    /// A completed post-binding check remains authoritative even when it is unauthorized.
    pub state: Option<State>,
}

fn failure(code: &'static str, command: &'static str, exit_code: Option<i32>) -> Failure {
    Failure {
        code,
        command,
        exit_code,
        state: None,
    }
}

fn cancelled(cancel: &watch::Receiver<bool>, command: &'static str) -> Result<(), Failure> {
    if *cancel.borrow() || cancel.has_changed().is_err() {
        Err(failure("cancelled", command, None))
    } else {
        Ok(())
    }
}

/// Run a WeCom account operation and confirm the authorization after QR-code binding.
///
/// `executable` and `cwd` are trusted absolute Host paths. `timeout` applies to status
/// checks. Binding waits up to ten minutes. `set_stage` withdraws the preceding phase's
/// link. `offer` receives complete HTTPS lines from stdout for the registry's URL policy.
/// Each command releases its managed process before the next phase starts or this returns.
pub(super) async fn perform(
    kind: Kind,
    executable: &Path,
    cwd: &Path,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
    mut set_stage: impl FnMut(Stage),
    mut offer: impl FnMut(&str),
) -> Result<State, Failure> {
    let command = match kind {
        Kind::Check => "auth-status",
        Kind::Connect => "auth-init",
    };
    cancelled(cancel, command)?;
    if kind == Kind::Connect {
        set_stage(Stage::Authorizing);
        cancelled(cancel, command)?;
        let args = ["auth", "init", "--noninteractive", "--no-browser"].map(str::to_owned);
        let result = cli_account_executor::run_with_stream(
            executable,
            &args,
            cwd,
            AUTHORIZATION_TIMEOUT,
            cancel,
            |stream, line| {
                if stream == Stream::Stdout {
                    if let Some(url) = authorization_link(line) {
                        offer(url);
                    }
                }
            },
        )
        .await;
        cancelled(cancel, command)?;
        let result = result.map_err(|error| failure(error.code, command, error.exit_code))?;
        successful(&result, command)?;
    }
    cancelled(cancel, "auth-status")?;
    set_stage(Stage::Checking);
    cancelled(cancel, "auth-status")?;
    let args = ["auth", "show"].map(str::to_owned);
    let result =
        cli_account_executor::run_with_stream(executable, &args, cwd, timeout, cancel, |_, _| {})
            .await;
    cancelled(cancel, "auth-status")?;
    let result = result.map_err(|error| failure(error.code, "auth-status", error.exit_code))?;
    successful(&result, "auth-status")?;
    let state = parse_status(&result.stdout)
        .map_err(|()| failure("invalid-account-result", "auth-status", result.exit_code))?;
    if kind == Kind::Connect && !state.connected {
        return Err(Failure {
            code: "authorization-not-confirmed",
            command: "auth-status",
            exit_code: result.exit_code,
            state: Some(state),
        });
    }
    Ok(state)
}

fn successful(result: &CommandResult, command: &'static str) -> Result<(), Failure> {
    match result.exit_code {
        Some(0) => Ok(()),
        exit_code => Err(failure("command-failed", command, exit_code)),
    }
}

fn authorization_link(line: &str) -> Option<&str> {
    let value = line.trim();
    (value.starts_with("https://")
        && value.len() <= 4096
        && !value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control()))
    .then_some(value)
}

fn field<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    line.strip_prefix(label)
        .map(|value| value.trim_matches([' ', '\t']))
}

fn parse_status(stdout: &str) -> Result<State, ()> {
    let connected = stdout
        .lines()
        .find_map(|line| match field(line, "Status:") {
            Some("authorized") => Some(true),
            Some("unauthorized") => Some(false),
            _ => None,
        })
        .ok_or(())?;
    let bot_id = if connected {
        let value = stdout.lines().find_map(|line| {
            field(line, "Bot ID:")
                .filter(|value| !value.is_empty() && !value.chars().any(char::is_whitespace))
        });
        match value {
            Some(value) if value.len() > BOT_ID_BYTES || value.chars().any(char::is_control) => {
                return Err(())
            }
            value => value.map(str::to_owned),
        }
    } else {
        None
    };
    Ok(State { connected, bot_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reads_exact_vendor_fields_and_ignores_surrounding_output() {
        assert_eq!(
            parse_status("CLI version 1.3.4\r\nStatus:\t authorized \t\r\nBot ID: bot-123\r\n"),
            Ok(State {
                connected: true,
                bot_id: Some("bot-123".into())
            })
        );
        assert_eq!(
            parse_status("Status: unauthorized\nBot ID: private-stale-value\n"),
            Ok(State {
                connected: false,
                bot_id: None
            })
        );
        assert_eq!(
            parse_status("Status: authorized\n"),
            Ok(State {
                connected: true,
                bot_id: None
            })
        );
        assert_eq!(
            parse_status("Status: unknown\nStatus: authorized\nBot ID: bot-456\n"),
            Ok(State {
                connected: true,
                bot_id: Some("bot-456".into())
            })
        );
    }

    #[test]
    fn unknown_status_and_oversized_identity_cannot_be_published() {
        for output in [
            "",
            "authorized",
            " Status: authorized",
            "Status: Authorized",
            "Status: authorized later",
            "Status: authorized\0",
        ] {
            assert_eq!(parse_status(output), Err(()));
        }
        assert_eq!(
            parse_status(&format!(
                "Status: authorized\nBot ID: {}",
                "a".repeat(BOT_ID_BYTES + 1)
            )),
            Err(())
        );
        assert_eq!(parse_status("Status: authorized\nBot ID: bot\0id"), Err(()));
        assert_eq!(
            parse_status("Status: authorized\nBot ID: words with spaces"),
            Ok(State {
                connected: true,
                bot_id: None
            })
        );
    }

    #[test]
    fn authorization_offer_requires_one_complete_https_line() {
        let expected = "https://work.weixin.qq.com/qr?code=one";
        assert_eq!(
            authorization_link(&format!("  {expected}\t")),
            Some(expected)
        );
        for value in [
            "http://work.weixin.qq.com/",
            "Open https://work.weixin.qq.com/",
            "https://work.weixin.qq.com/ has spaces",
            "https://work.weixin.qq.com/\nother",
            "{\"authorizationUrl\":\"https://work.weixin.qq.com/\"}",
        ] {
            assert!(authorization_link(value).is_none());
        }
        assert!(
            authorization_link(&format!("https://work.weixin.qq.com/{}", "a".repeat(4096)))
                .is_none()
        );
    }

    #[test]
    fn failed_exit_and_closed_or_cancelled_operation_keep_safe_failure_fields() {
        let result = CommandResult {
            stdout: "private failure output".into(),
            stderr: String::new(),
            exit_code: Some(7),
        };
        assert_eq!(
            successful(&result, "auth-init"),
            Err(failure("command-failed", "auth-init", Some(7)))
        );
        let (cancel, receiver) = watch::channel(false);
        assert_eq!(cancelled(&receiver, "auth-status"), Ok(()));
        cancel.send_replace(true);
        assert_eq!(
            cancelled(&receiver, "auth-status"),
            Err(failure("cancelled", "auth-status", None))
        );
        let (cancel, receiver) = watch::channel(false);
        drop(cancel);
        assert_eq!(
            cancelled(&receiver, "auth-status"),
            Err(failure("cancelled", "auth-status", None))
        );
    }
}
