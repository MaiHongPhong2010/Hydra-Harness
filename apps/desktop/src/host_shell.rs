//! Native shell requests, validated deployment settings and model-facing execution results.

use super::{documents::invalid, policy::Preset, process};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    env, io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::{watch, Mutex};

pub(super) const NAMESPACE: &str = "shell";

#[derive(Clone, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub timeout_ms: u64,
    pub max_timeout_ms: u64,
    pub max_output_bytes: usize,
    pub max_spill_bytes: u64,
    pub grace_ms: u64,
    pub bash_path: Option<String>,
    pub pwsh_path: Option<String>,
    pub enable_run_in_background: bool,
    pub max_retained_runs: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timeout_ms: 120_000,
            max_timeout_ms: 600_000,
            max_output_bytes: 64_000,
            max_spill_bytes: 64 * 1024 * 1024,
            grace_ms: 3_000,
            bash_path: None,
            pwsh_path: None,
            enable_run_in_background: true,
            max_retained_runs: 16,
        }
    }
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value.clone())
            .map_err(|_| invalid("invalid shell settings fields"))?;
        if config.timeout_ms == 0
            || config.max_timeout_ms == 0
            || config.timeout_ms > config.max_timeout_ms
            || config.max_timeout_ms > 2_147_483_647
            || config.max_output_bytes == 0
            || config.max_output_bytes > 16 * 1024 * 1024
            || config.max_spill_bytes == 0
            || config.max_spill_bytes > 2 * 1024 * 1024 * 1024
            || config.grace_ms == 0
            || config.grace_ms > 2_147_483_647
            || config.max_retained_runs == 0
            || config.max_retained_runs > 1024
            || [&config.bash_path, &config.pwsh_path]
                .into_iter()
                .flatten()
                .any(|path| path.trim().is_empty() || path.contains('\0'))
        {
            return Err(invalid(
                "invalid shell deadlines, output budgets or executable paths",
            ));
        }
        Ok(config)
    }

    pub fn defaults() -> Value {
        let config = Self::default();
        json!({"timeoutMs":config.timeout_ms,"maxTimeoutMs":config.max_timeout_ms,
            "maxOutputBytes":config.max_output_bytes,"maxSpillBytes":config.max_spill_bytes,
            "graceMs":config.grace_ms,"enableRunInBackground":config.enable_run_in_background,
            "maxRetainedRuns":config.max_retained_runs})
    }

    pub fn schema() -> Value {
        let number = json!({"type":"number"});
        json!({"timeoutMs":number,"maxTimeoutMs":number,"maxOutputBytes":number,
            "maxSpillBytes":number,"graceMs":number,"bashPath":{"type":"string"},
            "pwshPath":{"type":"string"},"enableRunInBackground":{"type":"boolean"},
            "maxRetainedRuns":number})
    }
}

/// Agent-scoped settings for the owner-isolated interactive shell tool.
#[derive(Clone)]
pub(super) struct PersistentConfig {
    pub timeout_ms: u64,
    pub max_output_chars: usize,
    pub description: String,
}

impl Default for PersistentConfig {
    fn default() -> Self {
        let dialect = if cfg!(windows) { "PowerShell" } else { "bash" };
        Self {
            timeout_ms: 300_000,
            max_output_chars: 16_000,
            description: format!("Run commands in a persistent {dialect} shell. State, including the current directory and exported environment variables, persists across calls for this agent."),
        }
    }
}

impl PersistentConfig {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("persistent shell settings must be an object"))?;
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "backendType" | "timeoutMs" | "maxOutputChars" | "description"
            )
        }) {
            return Err(invalid("unknown persistent shell settings field"));
        }
        if fields
            .get("backendType")
            .is_some_and(|value| value.as_str() != Some("shell"))
        {
            return Err(invalid("persistent shell backendType must be shell"));
        }
        let defaults = Self::default();
        let integer = |name: &str, fallback: u64| -> io::Result<u64> {
            let Some(value) = fields.get(name) else {
                return Ok(fallback);
            };
            let error = || {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("persistent shell {name} must be a positive safe integer"),
                )
            };
            let value = value.as_f64().ok_or_else(error)?;
            if !value.is_finite()
                || value <= 0.0
                || value.fract() != 0.0
                || value > 9_007_199_254_740_991.0
            {
                return Err(error());
            }
            Ok(value as u64)
        };
        let timeout_ms = integer("timeoutMs", defaults.timeout_ms)?;
        let max_output_chars =
            usize::try_from(integer("maxOutputChars", defaults.max_output_chars as u64)?).map_err(
                |_| invalid("persistent shell maxOutputChars exceeds this platform's capacity"),
            )?;
        let description =
            fields
                .get("description")
                .map_or(Ok(defaults.description.as_str()), |value| {
                    value.as_str().ok_or_else(|| {
                        invalid("persistent shell description must be a non-empty string")
                    })
                })?;
        if description.trim().is_empty() {
            return Err(invalid(
                "persistent shell description must be a non-empty string",
            ));
        }
        Ok(Self {
            timeout_ms,
            max_output_chars,
            description: description.into(),
        })
    }

    pub fn defaults() -> Value {
        let config = Self::default();
        json!({"backendType":"shell","timeoutMs":config.timeout_ms,
            "maxOutputChars":config.max_output_chars,"description":config.description})
    }

    pub fn schema(&self) -> Value {
        let dialect = if cfg!(windows) { "PowerShell" } else { "bash" };
        json!({"name":name(),"description":self.description,
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{"command":{"type":"string","description":format!("The {dialect} command to run. Relative path is preferred in the command.")}},
                "required":["command"]}})
    }
}

/// Parse the persistent tool's command-only input; deployment settings own its deadline.
pub(super) fn persistent_command(arguments: &str) -> io::Result<String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Command {
        command: String,
    }
    let request: Command = serde_json::from_str(arguments)
        .map_err(|_| invalid("persistent shell requires only a command string"))?;
    if request.command.trim().is_empty() || request.command.contains('\0') {
        return Err(invalid("command must be a non-empty string without NUL"));
    }
    Ok(request.command)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub command: String,
    pub description: String,
    #[serde(rename = "timeoutMs")]
    timeout_ms: Option<f64>,
    workdir: Option<String>,
    #[serde(default)]
    pub run_in_background: bool,
    #[serde(default)]
    changed_paths: Vec<String>,
}

impl Request {
    pub fn parse(arguments: &str) -> io::Result<Self> {
        let request: Self =
            serde_json::from_str(arguments).map_err(|_| invalid("invalid shell request fields"))?;
        if request.command.trim().is_empty()
            || request.command.contains('\0')
            || request.description.trim().is_empty()
            || request
                .timeout_ms
                .is_some_and(|value| !value.is_finite() || value <= 0.0)
            || request
                .workdir
                .as_ref()
                .is_some_and(|path| path.is_empty() || path.contains('\0'))
            || request
                .changed_paths
                .iter()
                .any(|path| path.is_empty() || path.contains('\0'))
        {
            return Err(invalid(
                "shell requires a command, description and positive timeout",
            ));
        }
        Ok(request)
    }
}

pub(super) fn name() -> &'static str {
    if cfg!(windows) {
        "pwsh"
    } else {
        "bash"
    }
}

pub(super) fn instruction(mode: Preset) -> &'static str {
    match mode {
        Preset::ReadOnly => "Shell commands use the session's read-only write policy. A denied file operation is a policy refusal; do not retry it another way.",
        Preset::WorkspaceWrite => "Shell commands may write within this workspace and their private temporary directory. A denied outside write is a policy refusal; do not retry it another way.",
        Preset::DangerFullAccess => "Shell commands have local access under this session's danger-full-access permission preset.",
    }
}

pub(super) fn schema(background: bool) -> Value {
    let mut fields = json!({
        "command":{"type":"string","minLength":1},
        "description":{"type":"string","minLength":1},
        "timeoutMs":{"type":"number","exclusiveMinimum":0},
        "workdir":{"type":"string","description":"Working directory, relative to the session's current directory or an absolute path inside its workspace."},
        "changed_paths":{"type":"array","items":{"type":"string","minLength":1}}
    });
    if background {
        fields["run_in_background"] = json!({"type":"boolean"});
    }
    json!({"name":name(),"description":format!(
        "Execute a {} command in a fresh shell. Nonzero exit codes are reported as results. {} Current HYDRA_* environment facts are rebuilt for this session; ambient credentials are removed.",
        name(), if background { "Set run_in_background to return a job id; use job_output, job_list and job_kill to manage it. Background jobs have no command timeout." } else { "This deployment permits foreground execution only." }),
        "parameters":{"type":"object","additionalProperties":false,"properties":fields,
            "required":["command","description"]}})
}

pub(super) struct Resolved {
    pub spec: process::Spec,
    pub timeout: Duration,
    pub background: bool,
    pub label: String,
    pub mode: Preset,
    pub changed_paths: Vec<PathBuf>,
}

/// Resolve the current directory before spawning while retaining the original workspace grant.
pub(super) fn resolve(
    config: &Config,
    root: &Path,
    directory: &Path,
    profile: &Path,
    session: &str,
    request: Request,
    mode: Preset,
) -> io::Result<Resolved> {
    if request.run_in_background && !config.enable_run_in_background {
        return Err(invalid("background shell execution is disabled"));
    }
    let root = root.canonicalize()?;
    let directory = confined_directory(&root, directory)?;
    let cwd = request
        .workdir
        .as_ref()
        .map_or_else(|| directory.clone(), |path| directory.join(path))
        .canonicalize()?;
    if !cwd.is_dir() || !inside(&root, &cwd) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "shell directory is outside its workspace",
        ));
    }
    let hint_directory = PathBuf::from(super::workspace::canonical_directory(&cwd)?);
    let program = executable(config)?;
    let args = if cfg!(windows) {
        let directory = super::workspace::canonical_directory(&cwd)?.replace('\'', "''");
        vec!["-NoLogo".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into(),
            format!("Set-Location -LiteralPath '{directory}' -ErrorAction Stop; if ($ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage') {{ [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false) }}; {}", request.command)]
    } else {
        vec!["-c".into(), request.command.clone()]
    };
    let timeout_ms = request
        .timeout_ms
        .unwrap_or(config.timeout_ms as f64)
        .min(config.max_timeout_ms as f64)
        .ceil() as u64;
    Ok(Resolved {
        changed_paths: request
            .changed_paths
            .iter()
            .map(|path| hint_directory.join(path))
            .collect(),
        spec: command_spec(config, program, args, cwd, profile, session),
        timeout: Duration::from_millis(timeout_ms),
        background: request.run_in_background,
        label: request.command,
        mode,
    })
}

/// Keep the agent's shell alive in its bound workspace without a human input prompt.
pub(super) fn persistent_spec(
    config: &Config,
    root: &Path,
    directory: &Path,
    profile: &Path,
    session: &str,
) -> io::Result<process::Spec> {
    let root = root.canonicalize()?;
    let cwd = confined_directory(&root, directory)?;
    // Validate platform path normalization before handing the workspace to the sandbox worker.
    super::workspace::canonical_directory(&cwd)?;
    let args = if cfg!(windows) {
        // PSReadLine redraws framed input and tries to save it to the user's history.
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-NoExit".into(),
        ]
    } else {
        vec!["--noprofile".into(), "--norc".into(), "-i".into()]
    };
    Ok(command_spec(
        config,
        executable(config)?,
        args,
        cwd,
        profile,
        session,
    ))
}

fn confined_directory(root: &Path, directory: &Path) -> io::Result<PathBuf> {
    let directory = directory.canonicalize()?;
    if !directory.is_dir() || !inside(root, &directory) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "shell directory is outside its workspace",
        ));
    }
    Ok(directory)
}

fn command_spec(
    config: &Config,
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    profile: &Path,
    session: &str,
) -> process::Spec {
    process::Spec {
        program,
        args,
        cwd,
        env: environment(profile, session),
        limits: process::Limits {
            tail_bytes: config.max_output_bytes,
            max_spill_bytes: config.max_spill_bytes,
        },
        grace_ms: config.grace_ms,
        resource: None,
    }
}

fn environment(profile: &Path, session: &str) -> BTreeMap<String, String> {
    let mut environment = BTreeMap::from([
        ("NO_COLOR".into(), "1".into()),
        ("PAGER".into(), "cat".into()),
        ("GIT_PAGER".into(), "cat".into()),
        ("HYDRA_HOME".into(), profile.to_string_lossy().into_owned()),
        ("HYDRA_SHELL".into(), name().into()),
        ("HYDRA_SESSION_ID".into(), session.into()),
        (
            "HYDRA_SESSION_JSONL".into(),
            profile
                .join("sessions")
                .join(session)
                .join("session.jsonl")
                .to_string_lossy()
                .into_owned(),
        ),
    ]);
    if !cfg!(windows) {
        environment.insert("TERM".into(), "dumb".into());
    }
    environment
}

fn executable(config: &Config) -> io::Result<PathBuf> {
    if cfg!(windows) {
        if let Some(path) = &config.pwsh_path {
            return Ok(path.into());
        }
        let mut paths = vec![PathBuf::from(
            env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()),
        )
        .join(r"PowerShell\7\pwsh.exe")];
        if let Some(path) = env::var_os("PATH") {
            paths.extend(
                env::split_paths(&path)
                    .filter(|path| path.is_absolute())
                    .map(|path| path.join("pwsh.exe")),
            );
        }
        paths.push(
            PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        );
        paths
            .into_iter()
            .find(|path| path.is_file())
            .ok_or_else(|| invalid("PowerShell executable is unavailable"))
    } else {
        Ok(config
            .bash_path
            .as_ref()
            .map_or_else(|| PathBuf::from("/bin/bash"), PathBuf::from))
    }
}

fn inside(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut parts = path
            .components()
            .map(|part| part.as_os_str().to_string_lossy().to_uppercase());
        root.components()
            .map(|part| part.as_os_str().to_string_lossy().to_uppercase())
            .all(|part| parts.next().as_ref() == Some(&part))
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

pub(super) struct Output {
    pub text: String,
    pub value: Value,
    pub aborted: bool,
    pub failed: bool,
}

#[derive(Default)]
pub(super) struct Runtime {
    runs: Mutex<(bool, VecDeque<Retained>)>,
}

struct Retained {
    id: uuid::Uuid,
    process: process::Process,
    consumed: bool,
}

impl Runtime {
    /// Retain bounded foreground spill files until eviction or Host shutdown.
    pub async fn spawn(
        &self,
        spec: process::Spec,
        limit: usize,
    ) -> io::Result<(uuid::Uuid, process::Process)> {
        let mut runs = self.runs.lock().await;
        if runs.0 {
            return Err(io::Error::other("shell is shutting down"));
        }
        while runs.1.len() >= limit {
            let index = runs
                .1
                .iter()
                .position(|run| run.consumed)
                .ok_or_else(|| io::Error::other("foreground shell process limit reached"))?;
            runs.1
                .remove(index)
                .expect("selected retained process")
                .process
                .shutdown()
                .await?;
        }
        let process = process::spawn(spec)?;
        let id = uuid::Uuid::new_v4();
        runs.1.push_back(Retained {
            id,
            process: process.clone(),
            consumed: false,
        });
        Ok((id, process))
    }

    pub async fn consumed(&self, id: uuid::Uuid) {
        if let Some(run) = self.runs.lock().await.1.iter_mut().find(|run| run.id == id) {
            run.consumed = true;
        }
    }

    pub async fn shutdown(&self) -> io::Result<()> {
        let mut runs = self.runs.lock().await;
        runs.0 = true;
        let mut failure = None;
        while let Some(run) = runs.1.pop_front() {
            // Each owned process is stopped even if another process reports a cleanup error.
            if let Err(error) = run.process.shutdown().await {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

/// Foreground ownership ends only after the complete process tree and output readers stop.
pub(super) async fn run(
    process: process::Process,
    timeout: Duration,
    cancel: &watch::Receiver<bool>,
    mode: Preset,
) -> io::Result<Output> {
    let mut signal = cancel.clone();
    let (read, timed_out, aborted) = if *signal.borrow() {
        (process.kill().await?, false, true)
    } else {
        tokio::select! {
            biased;
            _ = signal.changed() => (process.kill().await?, false, true),
            result = process.wait(timeout) => match result? {
                Some(read) => (read, false, false),
                None => (process.kill().await?, true, false),
            }
        }
    };
    let exit = read
        .exit
        .as_ref()
        .ok_or_else(|| io::Error::other("shell did not settle"))?;
    let stream = |output: &process::Output| {
        let truncated = output.dropped_bytes > 0 || output.pipe_truncated || output.error.is_some();
        let mut value = json!({"text":output.text,"truncated":truncated});
        if truncated && !output.spill_capped && !output.pipe_truncated && output.error.is_none() {
            value["spillPath"] = json!(output.spill_path);
        }
        value
    };
    let signal_name = exit.signal.map(signal_name);
    let restricted = mode != Preset::DangerFullAccess;
    let runner_failed = restricted
        && exit.code == Some(127)
        && read
            .stderr
            .text
            .lines()
            .any(|line| line.starts_with("hydra-shell-sandbox: "));
    let denied = restricted
        && !runner_failed
        && exit.code != Some(0)
        && [
            "access is denied",
            "access to the path",
            "permission denied",
        ]
        .iter()
        .any(|signature| read.stderr.text.to_lowercase().contains(signature));
    let mut value = json!({"kind":"foreground","exitCode":exit.code,"signal":signal_name,
        "timedOut":timed_out,"aborted":aborted,"timeoutMs":timeout.as_millis(),
        "stdout":stream(&read.stdout),"stderr":stream(&read.stderr),
        "sandbox":{"mode":mode.name(),"denied":denied,"runnerFailed":runner_failed,
            "enforcement":super::shell_sandbox::enforcement(mode)}});
    if mode == Preset::DangerFullAccess {
        value["sandbox"]
            .as_object_mut()
            .expect("sandbox facts")
            .remove("enforcement");
    }
    let mut text = render_stream(&read.stdout);
    let stderr = render_stream(&read.stderr);
    if !stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("[stderr]\n");
        text.push_str(&stderr);
    }
    if text.is_empty() {
        text.push_str("(no output)");
    }
    let mut markers = Vec::new();
    if denied {
        markers.push(format!(
            "[sandbox: file access denied under {} mode]",
            mode.name()
        ));
    }
    if timed_out {
        markers.push(format!("[timed out after {}ms]", timeout.as_millis()));
    }
    if let Some(signal) = signal_name {
        markers.push(format!("[killed by signal: {signal}]"));
    } else if exit.code != Some(0) {
        markers.push(format!(
            "[exit code: {}]",
            exit.code.map_or("null".into(), |code| code.to_string())
        ));
    }
    if !markers.is_empty() {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&markers.join("\n"));
    }
    let failed = runner_failed || read.stdout.error.is_some() || read.stderr.error.is_some();
    Ok(Output {
        text,
        value,
        aborted,
        failed,
    })
}

fn render_stream(output: &process::Output) -> String {
    let mut text = output.text.clone();
    if output.dropped_bytes > 0 {
        text.push_str(&format!(
            "\n[output truncated; full output: {}]",
            if output.spill_capped || output.pipe_truncated || output.error.is_some() {
                "(unavailable)".into()
            } else {
                output.spill_path.to_string_lossy()
            }
        ));
    }
    if output.pipe_truncated {
        text.push_str("\n[output capture stopped before pipe EOF]");
    }
    if let Some(error) = &output.error {
        text.push_str(&format!("\n[output capture failed: {error}]"));
    }
    text
}

fn signal_name(signal: i32) -> String {
    match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        6 => "SIGABRT",
        9 => "SIGKILL",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => return format!("SIG{signal}"),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_settings_keep_pinned_defaults_and_custom_tool_description() {
        let config = PersistentConfig::parse(&json!({})).unwrap();
        assert_eq!(config.timeout_ms, 300_000);
        assert_eq!(config.max_output_chars, 16_000);
        assert_eq!(PersistentConfig::defaults()["backendType"], "shell");
        let dialect = if cfg!(windows) { "PowerShell" } else { "bash" };
        assert_eq!(config.description, format!("Run commands in a persistent {dialect} shell. State, including the current directory and exported environment variables, persists across calls for this agent."));
        let custom = PersistentConfig::parse(&json!({"backendType":"shell","timeoutMs":1.0,
            "maxOutputChars":7,"description":"Deployment shell"}))
        .unwrap();
        assert_eq!(custom.timeout_ms, 1);
        assert_eq!(custom.max_output_chars, 7);
        assert_eq!(custom.schema()["name"], name());
        assert_eq!(custom.schema()["description"], "Deployment shell");
        assert_eq!(
            custom.schema()["parameters"]["required"],
            json!(["command"])
        );
        assert_eq!(
            custom.schema()["parameters"]["properties"]
                .as_object()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn persistent_settings_reject_unavailable_backends_and_invalid_safe_integers() {
        for value in [
            json!(null),
            json!({"backendType":"stub"}),
            json!({"backendType":null}),
            json!({"description":" "}),
            json!({"description":null}),
            json!({"timeoutMs":0}),
            json!({"timeoutMs":1.5}),
            json!({"timeoutMs":9_007_199_254_740_992_u64}),
            json!({"maxOutputChars":-1}),
            json!({"maxOutputChars":"10"}),
            json!({"maxOutputChars":null}),
            json!({"networking":false}),
        ] {
            assert!(PersistentConfig::parse(&value).is_err(), "{value}");
        }
        assert_eq!(
            PersistentConfig::parse(&json!({"timeoutMs":9_007_199_254_740_991_u64}))
                .unwrap()
                .timeout_ms,
            9_007_199_254_740_991
        );
    }

    #[test]
    fn persistent_command_accepts_only_the_original_nonempty_command() {
        assert_eq!(
            persistent_command(r#"{"command":"cd child\necho hello"}"#).unwrap(),
            "cd child\necho hello"
        );
        for input in [
            r#"{}"#,
            r#"{"command":" "}"#,
            r#"{"command":1}"#,
            r#"{"command":"echo x","timeoutMs":1}"#,
            r#"{"command":"echo x","description":"one shot"}"#,
            r#"{"command":"a\u0000b"}"#,
            r#"{"command":"a","command":"b"}"#,
        ] {
            assert!(persistent_command(input).is_err(), "{input}");
        }
    }

    #[test]
    fn new_shells_start_in_the_selected_directory_and_keep_the_original_workspace_grant() {
        let root = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let current = root.path().join("current");
        let nested = current.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let config = Config {
            bash_path: Some("fixture-shell".into()),
            pwsh_path: Some("fixture-shell".into()),
            ..Config::default()
        };
        let resolve_at = |directory: &Path, workdir: Option<&str>| {
            let request = Request::parse(&json!({
                "command":"echo current", "description":"Read current directory", "workdir":workdir,
            }).to_string()).unwrap();
            resolve(
                &config,
                root.path(),
                directory,
                profile.path(),
                "shell-test",
                request,
                Preset::WorkspaceWrite,
            )
        };
        assert_eq!(
            resolve_at(&current, None).unwrap().spec.cwd,
            current.canonicalize().unwrap()
        );
        assert_eq!(
            resolve_at(&current, Some("nested")).unwrap().spec.cwd,
            nested.canonicalize().unwrap()
        );
        assert_eq!(
            resolve_at(&current, Some("..")).unwrap().spec.cwd,
            root.path().canonicalize().unwrap()
        );
        assert!(resolve_at(&current, Some("../..")).is_err());
        assert!(resolve_at(outside.path(), None).is_err());
        let persistent =
            persistent_spec(&config, root.path(), &current, profile.path(), "shell-test").unwrap();
        assert_eq!(persistent.cwd, current.canonicalize().unwrap());
        assert!(persistent_spec(
            &config,
            root.path(),
            outside.path(),
            profile.path(),
            "shell-test"
        )
        .is_err());
    }

    #[test]
    fn persistent_and_one_shot_share_workspace_executable_and_sanitized_facts() {
        let root = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let config = Config {
            bash_path: Some("fixture-shell".into()),
            pwsh_path: Some("fixture-shell".into()),
            ..Config::default()
        };
        let once = resolve(
            &config,
            root.path(),
            root.path(),
            profile.path(),
            "shell-test",
            Request::parse(r#"{"command":"echo one","description":"One shot"}"#).unwrap(),
            Preset::WorkspaceWrite,
        )
        .unwrap();
        let persistent = persistent_spec(
            &config,
            root.path(),
            root.path(),
            profile.path(),
            "shell-test",
        )
        .unwrap();
        assert_eq!(persistent.program, once.spec.program);
        assert_eq!(persistent.cwd, once.spec.cwd);
        assert_eq!(persistent.env, once.spec.env);
        assert_eq!(persistent.env["HYDRA_SESSION_ID"], "shell-test");
        assert_eq!(persistent.env["HYDRA_SHELL"], name());
        assert_eq!(
            persistent.env["HYDRA_HOME"],
            profile.path().to_string_lossy()
        );
        assert!(persistent.env.keys().all(|key| key.starts_with("HYDRA_")
            || ["NO_COLOR", "PAGER", "GIT_PAGER", "TERM"].contains(&key.as_str())));
        assert!(!persistent
            .args
            .iter()
            .any(|arg| arg == "-Command" || arg == "-c"));
        assert_eq!(
            persistent.args,
            if cfg!(windows) {
                vec!["-NoLogo", "-NoProfile", "-NonInteractive", "-NoExit"]
            } else {
                vec!["--noprofile", "--norc", "-i"]
            }
        );
        let file = root.path().join("plain-file");
        std::fs::write(&file, "x").unwrap();
        assert!(
            persistent_spec(&config, root.path(), &file, profile.path(), "shell-test").is_err()
        );
    }
}
