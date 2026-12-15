//! Claude and Codex synchronous command hooks on the native managed process runtime.

use super::{policy::Preset, process, shell};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, sync::watch};

/// Supported bridge events with native interception points.
pub(super) const EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Stop",
    "SubagentStart",
    "SubagentStop",
];

/// A validated synchronous command with its dialect's matcher and environment roots.
#[derive(Clone, Debug)]
pub(super) struct Hook {
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
    pub timeout_ms: u64,
    pub dialect: String,
    plugin_root: Option<PathBuf>,
    project_dir: Option<PathBuf>,
    regex: Option<Regex>,
}

impl Hook {
    /// Compare executable settings, including the roots resolved by the owning record.
    pub fn same_definition(&self, other: &Self) -> bool {
        self.event == other.event
            && self.matcher == other.matcher
            && self.command == other.command
            && self.timeout_ms == other.timeout_ms
            && self.dialect == other.dialect
            && self.plugin_root == other.plugin_root
            && self.project_dir == other.project_dir
    }

    /// Match a tool, session source or subagent name using the declaring dialect.
    pub fn matches(&self, subject: &str) -> bool {
        match self.matcher.as_deref() {
            None | Some("") | Some("*") => true,
            Some(pattern) if self.dialect == "claude-code" && literal(pattern) => {
                pattern.split('|').any(|part| part == subject)
            }
            Some(_) => self
                .regex
                .as_ref()
                .is_some_and(|regex| regex.is_match(subject)),
        }
    }
}

fn literal(pattern: &str) -> bool {
    pattern
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'|')
}

/// Parse wrapped or bare bridge definitions before registering any executable commands.
/// Unsupported events, asynchronous hooks and non-command hooks do not register listeners.
pub(super) fn parse(
    raw: &Value,
    dialect: &str,
    plugin_root: Option<&Path>,
    project_dir: Option<&Path>,
    default_timeout_ms: u64,
) -> Result<Vec<Hook>, String> {
    if !matches!(dialect, "claude-code" | "codex") {
        return Err("unknown hook dialect".into());
    }
    if default_timeout_ms == 0 || default_timeout_ms > 2_147_483_647 {
        return Err("hook default timeout must be a positive integer at most 2147483647 ms".into());
    }
    let Some(root) = raw.as_object() else {
        return Ok(Vec::new());
    };
    let map = root.get("hooks").and_then(Value::as_object).unwrap_or(root);
    let mut result = Vec::new();
    for event in EVENTS {
        let Some(groups) = map.get(event).and_then(Value::as_array) else {
            continue;
        };
        for group in groups {
            let Some(commands) = group.get("hooks").and_then(Value::as_array) else {
                continue;
            };
            for definition in commands {
                if definition
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("command")
                    != "command"
                    || definition.get("async").and_then(Value::as_bool) == Some(true)
                {
                    continue;
                }
                let Some(command) = definition.get("command").and_then(Value::as_str) else {
                    continue;
                };
                if command.trim().is_empty() || command.contains('\0') {
                    return Err(format!(
                        "{event} hook command must be nonempty and contain no NUL"
                    ));
                }
                let timeout = definition.get("timeout").or_else(|| {
                    (dialect == "codex")
                        .then(|| definition.get("timeoutSec"))
                        .flatten()
                });
                let timeout_ms = match timeout {
                    None => default_timeout_ms,
                    Some(value) => {
                        let seconds = value
                            .as_f64()
                            .filter(|value| {
                                value.is_finite() && *value > 0.0 && *value <= 2_147_483.647
                            })
                            .ok_or_else(|| format!("invalid {event} hook timeout"))?;
                        (seconds * 1000.0).ceil() as u64
                    }
                };
                let matcher = if matches!(event, "UserPromptSubmit" | "Stop") {
                    None
                } else {
                    group
                        .get("matcher")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                };
                let regex = match matcher.as_deref() {
                    None | Some("") | Some("*") => None,
                    Some(pattern) if dialect == "claude-code" && literal(pattern) => None,
                    Some(pattern) => Some(Regex::new(pattern).map_err(|error| {
                        format!("invalid {dialect} matcher on {event}: {error}")
                    })?),
                };
                result.push(Hook {
                    event: event.into(),
                    matcher,
                    command: command.to_owned(),
                    timeout_ms,
                    dialect: dialect.into(),
                    plugin_root: plugin_root.map(Path::to_path_buf),
                    project_dir: project_dir.map(Path::to_path_buf),
                    regex,
                });
            }
        }
    }
    Ok(result)
}

/// Trusted invocation facts supplied by the owning native session.
pub(super) struct RunOptions<'a> {
    pub payload: &'a Value,
    pub cwd: &'a Path,
    pub profile: &'a Path,
    pub session: &'a str,
    pub env: &'a BTreeMap<String, String>,
    pub shell: &'a shell::Config,
    pub cancel: &'a watch::Receiver<bool>,
}

/// Decoded protocol fields and independent process termination facts for session logging.
pub(super) struct RunResult {
    pub output: Value,
    pub duration_ms: u64,
}

/// Decode only clean complete stdout. A matching discriminator gates event-specific fields.
pub(super) fn decode(exit_code: Option<i32>, stdout: &str, stderr: &str, event: &str) -> Value {
    let mut output = json!({"stdout":stdout.trim(),"stderr":stderr.trim()});
    if let Some(code) = exit_code {
        output["exitCode"] = json!(code);
    }
    if exit_code == Some(2) {
        output["decision"] = json!("block");
        if !stderr.trim().is_empty() {
            output["reason"] = json!(stderr.trim());
        }
    }
    if exit_code != Some(0) {
        return output;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(stdout.trim()) else {
        return output;
    };
    if let Some(value) = parsed.get("continue").and_then(Value::as_bool) {
        output["continue"] = json!(value);
    }
    for key in ["stopReason", "systemMessage", "reason"] {
        if let Some(value) = parsed.get(key).and_then(Value::as_str) {
            output[key] = json!(value);
        }
    }
    if let Some(decision @ ("approve" | "block")) = parsed.get("decision").and_then(Value::as_str) {
        output["decision"] = json!(decision);
    }
    let Some(specific) = parsed.get("hookSpecificOutput").and_then(Value::as_object) else {
        return output;
    };
    let event_name = specific.get("hookEventName").and_then(Value::as_str);
    if let Some(value) = event_name {
        output["hookEventName"] = json!(value);
    }
    if event_name != Some(event) {
        return output;
    }
    if let Some(decision @ ("allow" | "deny" | "ask")) =
        specific.get("permissionDecision").and_then(Value::as_str)
    {
        output["decision"] = json!(decision);
    }
    for (source, target) in [
        ("permissionDecisionReason", "reason"),
        ("additionalContext", "additionalContext"),
    ] {
        if let Some(value) = specific.get(source).and_then(Value::as_str) {
            output[target] = json!(value);
        }
    }
    if let Some(value) = specific
        .get("updatedInput")
        .filter(|value| value.is_object())
    {
        output["updatedInput"] = value.clone();
    }
    output
}

/// Execute an explicitly enabled hook and await process-tree reaping on every completion path.
pub(super) async fn run(hook: &Hook, options: RunOptions<'_>) -> RunResult {
    let start = Instant::now();
    let output = match execute(hook, &options).await {
        Ok(output) => output,
        Err(error) => decode(None, "", &error.to_string(), &hook.event),
    };
    RunResult {
        output,
        duration_ms: start.elapsed().as_millis().min(u64::MAX as u128) as u64,
    }
}

async fn execute(hook: &Hook, options: &RunOptions<'_>) -> io::Result<Value> {
    let mut signal = options.cancel.clone();
    if *signal.borrow() {
        return Ok(
            json!({"stdout":"","stderr":"","cancelled":true,"timedOut":false,"truncated":false}),
        );
    }
    let mut command = hook.command.clone();
    if cfg!(windows) {
        for variable in [
            "PLUGIN_ROOT",
            "CLAUDE_PLUGIN_ROOT",
            "PLUGIN_DATA",
            "CLAUDE_PLUGIN_DATA",
            "CLAUDE_PROJECT_DIR",
        ] {
            command = command.replace(&format!("${{{variable}}}"), &format!("${{env:{variable}}}"));
        }
    }
    let request = shell::Request::parse(&json!({"command":command,"description":"Run an explicitly enabled command hook","timeoutMs":hook.timeout_ms}).to_string())?;
    let mut resolved = shell::resolve(
        options.shell,
        options.cwd,
        options.cwd,
        options.profile,
        options.session,
        request,
        Preset::DangerFullAccess,
    )?;
    if !resolved.spec.program.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "hook shell executable must be absolute",
        ));
    }
    resolved.spec.env.extend(options.env.clone());
    if let Some(root) = &hook.plugin_root {
        resolved
            .spec
            .env
            .insert("PLUGIN_ROOT".into(), root.to_string_lossy().into_owned());
        resolved.spec.env.insert(
            "CLAUDE_PLUGIN_ROOT".into(),
            root.to_string_lossy().into_owned(),
        );
    }
    resolved.spec.env.insert(
        "CLAUDE_PROJECT_DIR".into(),
        hook.project_dir
            .as_deref()
            .unwrap_or(options.cwd)
            .to_string_lossy()
            .into_owned(),
    );
    let (process, mut stdin) = process::spawn_interactive(resolved.spec)?;
    let work = async {
        let mut input = serde_json::to_vec(options.payload)?;
        if hook.dialect == "claude-code" {
            input.push(b'\n');
        }
        // Some hooks exit without reading stdin. Their exit and captured output remain authoritative.
        match stdin.write_all(&input).await {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
            Err(error) => return Err(error),
        }
        drop(stdin);
        process.done().await
    };
    let mut timed_out = false;
    let mut cancelled = false;
    let completion = tokio::select! {
        biased;
        _ = signal.changed() => { cancelled = true; process.cancel(); process.done().await },
        result = tokio::time::timeout(Duration::from_millis(hook.timeout_ms.min(options.shell.max_timeout_ms)), work) => match result {
            Ok(result) => result,
            Err(_) => { timed_out = true; process.cancel(); process.done().await },
        },
    };
    let captured = process.read().await;
    let cleanup = process.shutdown().await;
    let exit = completion?;
    let captured = captured?;
    cleanup?;
    let truncated = captured.stdout.dropped_bytes > 0
        || captured.stderr.dropped_bytes > 0
        || captured.stdout.pipe_truncated
        || captured.stderr.pipe_truncated
        || captured.stdout.error.is_some()
        || captured.stderr.error.is_some();
    let clean = !timed_out && !cancelled && !truncated;
    let mut output = decode(
        if clean { exit.code } else { None },
        &captured.stdout.text,
        &captured.stderr.text,
        &hook.event,
    );
    if let Some(code) = exit.code {
        output["exitCode"] = json!(code);
    }
    if let Some(signal) = exit.signal {
        output["signal"] = json!(signal);
    }
    output["timedOut"] = json!(timed_out);
    output["cancelled"] = json!(cancelled);
    output["truncated"] = json!(truncated);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn invoke(
        command: &str,
        timeout_ms: u64,
        config: &shell::Config,
        cancel: &watch::Receiver<bool>,
    ) -> RunResult {
        let directory = tempfile::tempdir().unwrap();
        let hooks = parse(
            &json!({"UserPromptSubmit":[{"hooks":[{"command":command}]}]}),
            "claude-code",
            None,
            None,
            timeout_ms,
        )
        .unwrap();
        let env = BTreeMap::from([("HOOK_PROBE".into(), "trusted".into())]);
        run(
            &hooks[0],
            RunOptions {
                payload: &json!({"probe":"stdin"}),
                cwd: directory.path(),
                profile: directory.path(),
                session: "hook-test",
                env: &env,
                shell: config,
                cancel,
            },
        )
        .await
    }

    #[tokio::test]
    async fn managed_hook_reads_stdin_and_preserves_structured_context() {
        let command = if cfg!(windows) {
            "$value = [Console]::In.ReadToEnd() | ConvertFrom-Json; if ($value.probe -ne 'stdin' -or $env:HOOK_PROBE -ne 'trusted') { exit 2 }; Write-Output '{\"hookSpecificOutput\":{\"hookEventName\":\"UserPromptSubmit\",\"additionalContext\":\"verified stdin\"}}'"
        } else {
            "read -r value; case \"$value\" in *stdin*) ;; *) exit 2;; esac; test \"$HOOK_PROBE\" = trusted || exit 2; printf '%s' '{\"hookSpecificOutput\":{\"hookEventName\":\"UserPromptSubmit\",\"additionalContext\":\"verified stdin\"}}'"
        };
        let (_sender, cancel) = watch::channel(false);
        let result = invoke(command, 30000, &shell::Config::default(), &cancel).await;
        assert_eq!(result.output["exitCode"], 0, "{}", result.output);
        assert_eq!(result.output["additionalContext"], "verified stdin");
        assert_eq!(result.output["timedOut"], false);
        assert_eq!(result.output["cancelled"], false);
        assert_eq!(result.output["truncated"], false);
    }

    #[tokio::test]
    async fn deadlines_and_cancellation_discard_partial_decisions() {
        let command = if cfg!(windows) {
            "Write-Output '{\"decision\":\"approve\"}'; Start-Sleep -Seconds 60"
        } else {
            "printf '%s' '{\"decision\":\"approve\"}'; sleep 60"
        };
        let (sender, cancel) = watch::channel(false);
        let timed = invoke(command, 200, &shell::Config::default(), &cancel).await;
        assert_eq!(timed.output["timedOut"], true, "{}", timed.output);
        assert!(timed.output.get("decision").is_none());
        let config = shell::Config::default();
        let running = invoke(command, 30000, &config, &cancel);
        let signal = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            sender.send_replace(true);
        };
        let (cancelled, ()) = tokio::join!(running, signal);
        assert_eq!(cancelled.output["cancelled"], true, "{}", cancelled.output);
        assert!(cancelled.output.get("decision").is_none());
        let before_spawn = invoke(command, 30000, &config, &cancel).await;
        assert_eq!(before_spawn.output["cancelled"], true);
        assert!(before_spawn.output.get("exitCode").is_none());
    }

    #[tokio::test]
    async fn capped_output_and_missing_shell_are_nonblocking_errors() {
        let command = if cfg!(windows) {
            "Write-Output ('x' * 1000); Write-Output '{\"decision\":\"approve\"}'"
        } else {
            "printf '%01000d' 0; printf '%s' '{\"decision\":\"approve\"}'"
        };
        let (_sender, cancel) = watch::channel(false);
        let config = shell::Config {
            max_output_bytes: 64,
            ..shell::Config::default()
        };
        let result = invoke(command, 30000, &config, &cancel).await;
        assert_eq!(result.output["truncated"], true, "{}", result.output);
        assert!(result.output.get("decision").is_none());
        let config = shell::Config {
            bash_path: Some("relative-shell".into()),
            pwsh_path: Some("relative-shell".into()),
            ..shell::Config::default()
        };
        let missing = invoke("echo ok", 30000, &config, &cancel).await;
        assert!(missing.output.get("exitCode").is_none());
        assert!(missing.output["stderr"]
            .as_str()
            .unwrap()
            .contains("absolute"));
    }

    #[test]
    fn dialect_matchers_and_substitutions_preserve_their_own_semantics() {
        let raw = json!({"hooks":{"PreToolUse":[{"matcher":"Read|Write","hooks":[{"type":"command","command":"echo ${CLAUDE_PLUGIN_ROOT}","timeoutSec":0.5}]}]}});
        let claude = parse(
            &raw,
            "claude-code",
            Some(Path::new("/plugin")),
            None,
            600000,
        )
        .unwrap();
        assert!(claude[0].matches("Read"));
        assert!(!claude[0].matches("ReadFile"));
        assert_eq!(claude[0].command, "echo ${CLAUDE_PLUGIN_ROOT}");
        assert_eq!(claude[0].timeout_ms, 600000);
        let codex = parse(&raw, "codex", None, None, 600000).unwrap();
        assert!(codex[0].matches("ReadFile"));
        assert_eq!(codex[0].command, "echo ${CLAUDE_PLUGIN_ROOT}");
        assert_eq!(codex[0].timeout_ms, 500);
    }

    #[test]
    fn parsers_reject_invalid_runnable_commands_before_registration() {
        for definition in [
            json!({"command":""}),
            json!({"command":"echo x","timeout":0}),
            json!({"command":"echo x","timeout":"1"}),
        ] {
            assert!(parse(
                &json!({"PreToolUse":[{"hooks":[definition]}]}),
                "codex",
                None,
                None,
                1000
            )
            .is_err());
        }
        assert!(parse(
            &json!({"PreToolUse":[{"matcher":"[","hooks":[{"command":"echo x"}]}]}),
            "codex",
            None,
            None,
            1000
        )
        .is_err());
        assert!(parse(
            &json!({"Stop":[{"matcher":"[","hooks":[{"command":"echo x"}]}]}),
            "codex",
            None,
            None,
            1000
        )
        .is_ok());
        let skipped = json!({"PreToolUse":[{"matcher":"[","hooks":[{"type":"prompt","command":"x"},{"command":"x","async":true}]}],"Unknown":[{"hooks":[{"command":"x"}]}]});
        assert!(parse(&skipped, "codex", None, None, 1000)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn codec_preserves_exit_blocking_and_guards_event_specific_fields() {
        let payload = json!({"decision":"block","reason":"top","hookSpecificOutput":{"hookEventName":"PostToolUse","permissionDecision":"allow","additionalContext":"context","updatedInput":{"x":1}}});
        let wrong = decode(Some(0), &payload.to_string(), "", "PreToolUse");
        assert_eq!(wrong["decision"], "block");
        assert!(wrong.get("additionalContext").is_none());
        let matching = decode(Some(0), &payload.to_string(), "", "PostToolUse");
        assert_eq!(matching["decision"], "allow");
        assert_eq!(matching["updatedInput"]["x"], 1);
        let failed = decode(Some(2), &payload.to_string(), "denied", "PostToolUse");
        assert_eq!(failed["decision"], "block");
        assert_eq!(failed["reason"], "denied");
        assert!(failed.get("updatedInput").is_none());
        assert!(decode(Some(0), "{\"decision\":\"deny\"}", "", "Stop")
            .get("decision")
            .is_none());
        assert!(decode(Some(0), "{bad json", "", "Stop")
            .get("decision")
            .is_none());
    }
}
