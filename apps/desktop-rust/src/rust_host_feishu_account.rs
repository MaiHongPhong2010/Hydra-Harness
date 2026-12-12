//! Feishu default-app authorization through bounded native lark-cli commands.

use super::cli_account_executor::{self, CommandResult, Stream};
use serde::Deserialize;
use std::{path::Path, time::Duration};
use tokio::sync::watch;

const USER_TIMEOUT: Duration = Duration::from_secs(600);
const ID_BYTES: usize = 256;
const NAME_BYTES: usize = 512;

/// Account operations owned by the Feishu connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Check,
    LinkApp,
    SignIn,
    SignOut,
}

/// Each transition withdraws any authorization link from the preceding phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Configuring,
    Authorizing,
    Verifying,
    SigningOut,
    Checking,
}

/// Credential-free default-account state observed by a completed status check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum State {
    Unconfigured,
    SignedOut {
        app_id: String,
    },
    Unverified {
        app_id: String,
    },
    Connected {
        app_id: String,
        user_name: Option<String>,
    },
}

/// Sanitized failure and the authoritative account state from a failed verification.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub code: &'static str,
    pub command: &'static str,
    pub exit_code: Option<i32>,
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

/// Run an account operation and verify the default identity after device authorization.
///
/// Paths and arguments belong to the Host. Status and logout use `timeout`; app setup
/// and sign-in wait up to ten minutes. `offer` returns whether the registry accepted a
/// link. Each command is reaped before a subsequent command or final result is admitted.
pub(super) async fn perform(
    kind: Kind,
    executable: &Path,
    cwd: &Path,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
    mut set_stage: impl FnMut(Stage),
    mut offer: impl FnMut(&str) -> bool,
) -> Result<State, Failure> {
    let command = match kind {
        Kind::Check => "auth-status",
        Kind::LinkApp => "config-init",
        Kind::SignIn => "auth-login",
        Kind::SignOut => "auth-logout",
    };
    cancelled(cancel, command)?;
    match kind {
        Kind::Check => {
            set_stage(Stage::Checking);
            Ok(check(executable, cwd, timeout, cancel).await?.state)
        }
        Kind::LinkApp => {
            set_stage(Stage::Configuring);
            cancelled(cancel, command)?;
            let args = ["config", "init", "--new"].map(str::to_owned);
            let mut offered = false;
            let result = cli_account_executor::run_with_stream(
                executable,
                &args,
                cwd,
                USER_TIMEOUT,
                cancel,
                |stream, line| {
                    if stream == Stream::Stderr && !offered {
                        if let Some(url) = standalone_link(line) {
                            offered = offer(url);
                        }
                    }
                },
            )
            .await;
            let result = command_result(result, cancel, command)?;
            successful(&result, command)?;
            set_stage(Stage::Checking);
            let found = check(executable, cwd, timeout, cancel).await?;
            if found.state == State::Unconfigured {
                return Err(Failure {
                    code: "app-not-configured",
                    command: "auth-status",
                    exit_code: found.exit_code,
                    state: Some(found.state),
                });
            }
            Ok(found.state)
        }
        Kind::SignIn => {
            set_stage(Stage::Authorizing);
            cancelled(cancel, command)?;
            let args = ["auth", "login", "--json"].map(str::to_owned);
            let mut login = Login::default();
            let result = cli_account_executor::run_with_stream(
                executable,
                &args,
                cwd,
                USER_TIMEOUT,
                cancel,
                |stream, line| {
                    if stream == Stream::Stdout {
                        login.observe(line, &mut offer);
                    }
                },
            )
            .await;
            let result = command_result(result, cancel, command)?;
            let complete = login.completed(result.exit_code)?;
            set_stage(Stage::Verifying);
            let found = check(executable, cwd, timeout, cancel).await?;
            if !matches!(found.state, State::Connected { .. })
                || found.open_id.as_deref() != Some(complete.open_id.as_str())
            {
                return Err(Failure {
                    code: "authorization-not-confirmed",
                    command: "auth-status",
                    exit_code: found.exit_code,
                    state: Some(found.state),
                });
            }
            Ok(found.state)
        }
        Kind::SignOut => {
            set_stage(Stage::SigningOut);
            cancelled(cancel, command)?;
            let args = ["auth", "logout", "--json"].map(str::to_owned);
            let result = cli_account_executor::run_with_stream(
                executable,
                &args,
                cwd,
                timeout,
                cancel,
                |_, _| {},
            )
            .await;
            successful(&command_result(result, cancel, command)?, command)?;
            set_stage(Stage::Checking);
            Ok(check(executable, cwd, timeout, cancel).await?.state)
        }
    }
}

fn command_result(
    result: Result<CommandResult, cli_account_executor::Failure>,
    cancel: &watch::Receiver<bool>,
    command: &'static str,
) -> Result<CommandResult, Failure> {
    cancelled(cancel, command)?;
    result.map_err(|error| failure(error.code, command, error.exit_code))
}

fn successful(result: &CommandResult, command: &'static str) -> Result<(), Failure> {
    if result.exit_code == Some(0) {
        Ok(())
    } else {
        Err(failure("command-failed", command, result.exit_code))
    }
}

struct Checked {
    state: State,
    open_id: Option<String>,
    exit_code: Option<i32>,
}

async fn check(
    executable: &Path,
    cwd: &Path,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Checked, Failure> {
    cancelled(cancel, "auth-status")?;
    let args = ["auth", "status", "--verify", "--json"].map(str::to_owned);
    let result =
        cli_account_executor::run_with_stream(executable, &args, cwd, timeout, cancel, |_, _| {})
            .await;
    let result = command_result(result, cancel, "auth-status")?;
    parse_status(&result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    app_id: String,
    identities: Identities,
}

#[derive(Deserialize)]
struct Identities {
    user: User,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    status: String,
    available: bool,
    verified: Option<bool>,
    user_name: Option<String>,
    open_id: Option<String>,
}

#[derive(Deserialize)]
struct NotConfigured {
    ok: bool,
    error: ConfigurationError,
}

#[derive(Deserialize)]
struct ConfigurationError {
    subtype: String,
}

fn bounded(value: &str, limit: usize, required: bool) -> bool {
    (!required || !value.is_empty()) && value.len() <= limit && !value.chars().any(char::is_control)
}

fn parse_status(result: &CommandResult) -> Result<Checked, Failure> {
    let invalid = || failure("invalid-account-result", "auth-status", result.exit_code);
    if result.exit_code != Some(0) {
        let parsed = serde_json::from_str::<NotConfigured>(&result.stderr)
            .map_err(|_| failure("command-failed", "auth-status", result.exit_code))?;
        if !parsed.ok && parsed.error.subtype == "not_configured" {
            return Ok(Checked {
                state: State::Unconfigured,
                open_id: None,
                exit_code: result.exit_code,
            });
        }
        return Err(failure("command-failed", "auth-status", result.exit_code));
    }
    let status = serde_json::from_str::<Status>(&result.stdout).map_err(|_| invalid())?;
    let user = status.identities.user;
    if !bounded(&status.app_id, ID_BYTES, true)
        || !bounded(&user.status, ID_BYTES, false)
        || user
            .user_name
            .as_ref()
            .is_some_and(|name| !bounded(name, NAME_BYTES, false))
        || user
            .open_id
            .as_ref()
            .is_some_and(|id| !bounded(id, ID_BYTES, false))
    {
        return Err(invalid());
    }
    let state = if user.available && user.verified == Some(true) {
        State::Connected {
            app_id: status.app_id,
            user_name: user.user_name.filter(|name| !name.trim().is_empty()),
        }
    } else if matches!(
        user.status.as_str(),
        "missing" | "not_configured" | "needs_refresh"
    ) {
        State::SignedOut {
            app_id: status.app_id,
        }
    } else {
        State::Unverified {
            app_id: status.app_id,
        }
    };
    Ok(Checked {
        state,
        open_id: user.open_id,
        exit_code: result.exit_code,
    })
}

fn standalone_link(line: &str) -> Option<&str> {
    let url = line.trim();
    (url.starts_with("https://")
        && url.len() <= 4096
        && !url
            .chars()
            .any(|character| character.is_whitespace() || character.is_control()))
    .then_some(url)
}

#[derive(Deserialize)]
#[serde(tag = "event")]
enum LoginEvent {
    #[serde(rename = "device_authorization")]
    Link { verification_uri_complete: String },
    #[serde(rename = "authorization_complete")]
    Complete {
        user_open_id: String,
        missing: Vec<String>,
    },
}

struct Complete {
    open_id: String,
    missing: bool,
}

#[derive(Default)]
struct Login {
    complete: Option<Complete>,
    invalid: bool,
}

impl Login {
    fn observe(&mut self, line: &str, offer: &mut impl FnMut(&str) -> bool) {
        if !line.starts_with('{') {
            return;
        }
        let value = match serde_json::from_str::<serde_json::Value>(line) {
            Ok(value) => value,
            Err(_) => {
                self.invalid = true;
                return;
            }
        };
        match serde_json::from_value::<LoginEvent>(value) {
            Ok(LoginEvent::Link {
                verification_uri_complete,
            }) => {
                if let Some(url) = standalone_link(&verification_uri_complete) {
                    offer(url);
                }
            }
            Ok(LoginEvent::Complete {
                user_open_id,
                missing,
            }) => {
                if !bounded(&user_open_id, ID_BYTES, true)
                    || missing.len() > 1024
                    || missing.iter().any(|scope| !bounded(scope, 1024, false))
                {
                    self.invalid = true;
                    return;
                }
                self.complete = Some(Complete {
                    open_id: user_open_id,
                    missing: !missing.is_empty(),
                });
            }
            Err(_) => (),
        }
    }

    fn completed(self, exit_code: Option<i32>) -> Result<Complete, Failure> {
        let invalid = || failure("authorization-incomplete", "auth-login", exit_code);
        let complete = self.complete.ok_or_else(invalid)?;
        if self.invalid || !(exit_code == Some(0) || exit_code == Some(3) && complete.missing) {
            return Err(invalid());
        }
        Ok(complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn result(stdout: &str, stderr: &str, exit_code: i32) -> CommandResult {
        CommandResult {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code: Some(exit_code),
        }
    }

    fn status(status: &str, available: bool, verified: Option<bool>) -> String {
        let mut user = json!({"status":status,"available":available,"userName":"Fixture User","openId":"private-user-id"});
        if let Some(verified) = verified {
            user["verified"] = json!(verified);
        }
        json!({"appId":"app-fixture","identities":{"user":user}}).to_string()
    }

    #[test]
    fn status_distinguishes_configuration_authorization_and_verification() {
        let found = parse_status(&result(&status("present", true, Some(true)), "", 0)).unwrap();
        assert_eq!(
            found.state,
            State::Connected {
                app_id: "app-fixture".into(),
                user_name: Some("Fixture User".into())
            }
        );
        assert_eq!(found.open_id.as_deref(), Some("private-user-id"));
        let empty_name = status("present", true, Some(true)).replace("Fixture User", "");
        assert_eq!(
            parse_status(&result(&empty_name, "", 0)).unwrap().state,
            State::Connected {
                app_id: "app-fixture".into(),
                user_name: None
            }
        );
        for name in ["missing", "not_configured", "needs_refresh"] {
            assert_eq!(
                parse_status(&result(&status(name, false, None), "", 0))
                    .unwrap()
                    .state,
                State::SignedOut {
                    app_id: "app-fixture".into()
                }
            );
        }
        assert_eq!(
            parse_status(&result(&status("present", true, None), "", 0))
                .unwrap()
                .state,
            State::Unverified {
                app_id: "app-fixture".into()
            }
        );
        assert_eq!(
            parse_status(&result(
                "",
                r#"{"ok":false,"error":{"subtype":"not_configured"}}"#,
                1
            ))
            .unwrap()
            .state,
            State::Unconfigured
        );
        assert!(parse_status(&result(
            "",
            r#"{"ok":true,"error":{"subtype":"not_configured"}}"#,
            1
        ))
        .is_err());
    }

    #[test]
    fn invalid_status_metadata_never_enters_an_account_view() {
        for raw in [
            "",
            "null",
            "{broken}",
            r#"{"appId":"","identities":{"user":{"status":"missing","available":false}}}"#,
        ] {
            assert_eq!(
                parse_status(&result(raw, "", 0)).err().unwrap().code,
                "invalid-account-result"
            );
        }
        let mut raw: serde_json::Value =
            serde_json::from_str(&status("present", true, Some(true))).unwrap();
        raw["identities"]["user"]["userName"] = json!("secret\0name");
        assert!(parse_status(&result(&raw.to_string(), "", 0)).is_err());
        let observed = parse_status(&result("PRIVATE", "PRIVATE", 7))
            .err()
            .unwrap();
        assert_eq!(observed, failure("command-failed", "auth-status", Some(7)));
    }

    #[test]
    fn login_requires_completion_and_scopes_for_partial_permission_exit() {
        let make = |missing| {
            let mut login = Login::default();
            login.observe(&json!({"event":"authorization_complete","user_open_id":"user-one","missing":missing}).to_string(), &mut |_| false);
            login
        };
        assert_eq!(
            make(json!([])).completed(Some(0)).unwrap().open_id,
            "user-one"
        );
        assert!(make(json!([])).completed(Some(3)).is_err());
        assert!(make(json!(["scope-one"])).completed(Some(3)).is_ok());
        assert!(make(json!(["scope-one"])).completed(Some(7)).is_err());
        assert!(Login::default().completed(Some(0)).is_err());
        let mut invalid = make(json!([]));
        invalid.observe("{broken}", &mut |_| false);
        assert!(invalid.completed(Some(0)).is_err());
    }

    #[test]
    fn complete_lines_offer_only_device_urls_and_keep_identity_private() {
        let mut login = Login::default();
        let mut links = Vec::new();
        let mut offer = |url: &str| {
            links.push(url.to_owned());
            true
        };
        login.observe(r#"{"event":"device_authorization","verification_uri_complete":"https://accounts.feishu.cn/fixture"}"#, &mut offer);
        login.observe(r#"{"event":"device_authorization","verification_uri_complete":"http://accounts.feishu.cn/fixture"}"#, &mut offer);
        login.observe(r#"{"event":"progress","value":"PRIVATE"}"#, &mut offer);
        assert_eq!(links, ["https://accounts.feishu.cn/fixture"]);
        assert!(standalone_link("prefix https://accounts.feishu.cn/fixture").is_none());
        assert!(standalone_link("https://accounts.feishu.cn/has space").is_none());
    }

    #[test]
    fn cancellation_precedes_command_errors_and_stage_work() {
        let (sender, receiver) = watch::channel(true);
        let failed = Err(cli_account_executor::Failure {
            code: "process-failed",
            exit_code: Some(7),
        });
        assert_eq!(
            command_result(failed, &receiver, "auth-login")
                .err()
                .unwrap()
                .code,
            "cancelled"
        );
        drop(sender);
        assert!(cancelled(&receiver, "auth-status").is_err());
    }
}
