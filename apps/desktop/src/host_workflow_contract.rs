//! DeepSeek workflow tool inputs, deployment limits and result presentation.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::io;

pub(crate) const NAME: &str = "workflow";
pub(crate) const NAMESPACE: &str = "tool-workflow";
pub(crate) const ENGINE_NAMESPACE: &str = "workflow-ptc";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const DESCRIPTION: &str = r#"Run a JavaScript workflow script that orchestrates subagents at scale. Use this for work that fans out across many independent pieces — an audit over many files, a migration, multi-angle research, adversarial verification of findings — where you write the orchestration as a script instead of delegating turn by turn.

Script-body hooks:
- `agent(prompt, opts?): Promise<any>` — run one subagent to completion. Without `opts.schema` it resolves to the child's final text; with `opts.schema` (an object-rooted JSON Schema using ONLY type/properties/required/additionalProperties/items/enum/const/oneOf) it resolves to the validated object. Resolves `null` when the child fails (filter with `.filter(Boolean)`). Other opts: `label` (display), `phase` (progress group), and independent `provider`/`model` LLM target overrides.
- `pipeline(items, ...stages): Promise<any[]>` — run each item through the stages independently with NO barrier between stages (prefer this for multi-stage work). Each stage receives `(prev, item, index)`. A stage throw drops that ITEM to `null` and skips its remaining stages.
- `parallel(thunks): Promise<any[]>` — run zero-argument functions concurrently and await ALL of them (a barrier; use only when a stage genuinely needs every prior result together). A throwing thunk resolves to `null`.
- `phase(title)` — start a progress phase; `log(message)` — narrate progress; `args` — the tool call's `args` input, verbatim.

Misused hooks (bad arguments, unknown options, unsupported schemas, tripped caps) end the whole script instead of producing `null`. The script has no filesystem, network, timer, or Node.js APIs; the agents do the work."#;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Config {
    pub tool_name: String,
    pub max_result_chars: usize,
    pub enable_run_in_background: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            tool_name: NAME.into(),
            max_result_chars: 50_000,
            enable_run_in_background: true,
        }
    }
}
impl Config {
    pub fn defaults() -> Value {
        json!({"toolName":NAME,"maxResultChars":50_000,"enableRunInBackground":true})
    }
    pub fn schema() -> Value {
        json!({"toolName":{"type":"string"},"maxResultChars":{"type":"number"},"enableRunInBackground":{"type":"boolean"}})
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        if !value.is_object() {
            return Err(invalid_settings(NAMESPACE));
        }
        let config: Self =
            serde_json::from_value(value.clone()).map_err(|_| invalid_settings(NAMESPACE))?;
        if !positive(config.max_result_chars)
            || config.tool_name.is_empty()
            || config.tool_name.len() > 64
            || !config
                .tool_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(invalid_settings(NAMESPACE));
        }
        Ok(config)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct EngineConfig {
    pub provider: String,
    pub max_concurrent_agents: usize,
    pub max_total_agents: usize,
    pub max_items_per_call: usize,
    pub sync_timeout_ms: u64,
}
impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            provider: "spawn".into(),
            max_concurrent_agents: 0,
            max_total_agents: 1000,
            max_items_per_call: 4096,
            sync_timeout_ms: 5000,
        }
    }
}
impl EngineConfig {
    pub fn defaults() -> Value {
        json!({"provider":"spawn","maxConcurrentAgents":0,"maxTotalAgents":1000,"maxItemsPerCall":4096,"syncTimeoutMs":5000})
    }
    pub fn schema() -> Value {
        json!({"provider":{"type":"string"},"maxConcurrentAgents":{"type":"number"},"maxTotalAgents":{"type":"number"},"maxItemsPerCall":{"type":"number"},"syncTimeoutMs":{"type":"number"}})
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        if !value.is_object() {
            return Err(invalid_settings(ENGINE_NAMESPACE));
        }
        let config: Self = serde_json::from_value(value.clone())
            .map_err(|_| invalid_settings(ENGINE_NAMESPACE))?;
        if config.max_concurrent_agents as u64 > MAX_SAFE_INTEGER
            || !positive(config.max_total_agents)
            || !positive(config.max_items_per_call)
            || !(1..=MAX_SAFE_INTEGER).contains(&config.sync_timeout_ms)
        {
            return Err(invalid_settings(ENGINE_NAMESPACE));
        }
        Ok(config)
    }
    pub fn limits(&self) -> Limits {
        self.limits_for_parallelism(std::thread::available_parallelism().map_or(1, usize::from))
    }
    fn limits_for_parallelism(&self, parallelism: usize) -> Limits {
        Limits {
            max_concurrent_agents: if self.max_concurrent_agents == 0 {
                parallelism.saturating_sub(2).clamp(1, 16)
            } else {
                self.max_concurrent_agents
            },
            max_total_agents: self.max_total_agents,
            max_items_per_call: self.max_items_per_call,
            sync_timeout_ms: self.sync_timeout_ms,
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Limits {
    pub max_concurrent_agents: usize,
    pub max_total_agents: usize,
    pub max_items_per_call: usize,
    pub sync_timeout_ms: u64,
}
fn positive(value: usize) -> bool {
    value > 0 && value as u64 <= MAX_SAFE_INTEGER
}
fn invalid_settings(namespace: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("invalid {namespace} settings"),
    )
}

pub(crate) fn schema(config: &Config) -> Value {
    let mut properties = json!({
        "script":{"type":"string","description":"The plain JavaScript body, not TypeScript and without an `export const meta` statement; top-level await is allowed. End with `return <value>`; the JSON-serializable value is this tool's result."},
        "meta":{"type":"object","additionalProperties":true,"description":"The workflow identity as plain JSON, not code.","required":["name","description"],"properties":{
            "name":{"type":"string","description":"Short kebab-case workflow name."},
            "description":{"type":"string","description":"One-line description of what the workflow does."},
            "whenToUse":{"type":"string","description":"Optional guidance on when this workflow applies."},
            "phases":{"type":"array","description":"Optional phase declarations matched by phase() calls.","items":{"type":"object","additionalProperties":true,"required":["title"],"properties":{
                "title":{"type":"string","description":"The phase title phase() calls match by exact string."},
                "detail":{"type":"string","description":"Optional one-line description of the phase."},
                "provider":{"type":"string","description":"Optional provider override this phase is expected to use."},
                "model":{"type":"string","description":"Optional model override this phase is expected to use."}
            }}}
        }},
        "args":{"type":"object","additionalProperties":true,"description":"Optional JSON input exposed to the script as the `args` global (wrap a bare list as a field, e.g. {\"files\": [...]})."}
    });
    if config.enable_run_in_background {
        properties["run_in_background"] = json!({"type":"boolean","description":"Run as a background job: return a job id immediately instead of waiting; the return value arrives with the completion notice."});
    }
    json!({"name":config.tool_name,"description":DESCRIPTION,"parameters":{"type":"object","additionalProperties":false,"required":["script","meta"],"properties":properties}})
}
pub(crate) fn guidance(config: &Config) -> String {
    format!("Use the {} tool ONLY when the user explicitly asks for a workflow or for large multi-agent orchestration: you write a JavaScript script (the tool description documents the exact format) that fans work out across many subagents with phases and structured results. For one or two delegations, prefer plain subagent calls.",config.tool_name)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Meta {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phases: Option<Vec<Phase>>,
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Phase {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub script: String,
    pub meta: Meta,
    pub args: Option<Value>,
    pub run_in_background: bool,
}
#[derive(Debug)]
pub(crate) struct Error {
    pub code: &'static str,
    pub message: String,
}
impl Request {
    pub fn parse(arguments: &str, config: &Config) -> Result<Self, Error> {
        let value: Value = serde_json::from_str(arguments).map_err(|_| invalid_arguments())?;
        let fields = value.as_object().ok_or_else(invalid_arguments)?;
        if fields
            .keys()
            .any(|key| !["script", "meta", "args", "run_in_background"].contains(&key.as_str()))
        {
            return Err(invalid_arguments());
        }
        let script = fields
            .get("script")
            .and_then(Value::as_str)
            .ok_or_else(invalid_arguments)?
            .into();
        let meta = parse_meta(fields.get("meta").unwrap_or(&Value::Null))?;
        let args = fields
            .get("args")
            .map(|value| {
                value
                    .as_object()
                    .map(|_| value.clone())
                    .ok_or_else(invalid_arguments)
            })
            .transpose()?;
        let run_in_background = fields
            .get("run_in_background")
            .map(|value| value.as_bool().ok_or_else(invalid_arguments))
            .transpose()?
            .unwrap_or(false);
        if run_in_background && !config.enable_run_in_background {
            return Err(Error {
                code: "INVALID_TOOL_ARGS",
                message: "run_in_background is disabled for this tool".into(),
            });
        }
        Ok(Self {
            script,
            meta,
            args,
            run_in_background,
        })
    }
}
fn invalid_arguments() -> Error {
    Error {
        code: "INVALID_TOOL_ARGS",
        message: "Invalid workflow arguments".into(),
    }
}
fn required_text(
    fields: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<String>,
) -> String {
    match fields.get(field).and_then(Value::as_str) {
        Some(text) if !text.is_empty() => text.into(),
        _ => {
            violations.push(format!("{path} must be a non-empty string"));
            String::new()
        }
    }
}
fn optional_text(
    fields: &Map<String, Value>,
    field: &str,
    path: &str,
    violations: &mut Vec<String>,
) -> Option<String> {
    match fields.get(field) {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            violations.push(format!("{path} must be a string"));
            None
        }
    }
}
fn parse_meta(value: &Value) -> Result<Meta, Error> {
    let mut violations = Vec::new();
    let Some(fields) = value.as_object() else {
        return Err(Error {
            code: "META_INVALID",
            message: "invalid meta: meta must be an object".into(),
        });
    };
    for key in fields.keys() {
        if !["name", "description", "whenToUse", "phases"].contains(&key.as_str()) {
            violations.push(format!(
                "meta.{key} is not a recognized field (name/description/whenToUse/phases)"
            ));
        }
    }
    let name = required_text(fields, "name", "meta.name", &mut violations);
    let description = required_text(fields, "description", "meta.description", &mut violations);
    let when_to_use = optional_text(fields, "whenToUse", "meta.whenToUse", &mut violations);
    let phases = fields.get("phases").map(|value| {
        let Some(entries) = value.as_array() else {
            violations.push("meta.phases must be an array".into());
            return Vec::new();
        };
        entries
            .iter()
            .enumerate()
            .filter_map(|(index, value)| {
                let prefix = format!("meta.phases[{index}]");
                let Some(fields) = value.as_object() else {
                    violations.push(format!("{prefix} must be an object"));
                    return None;
                };
                for key in fields.keys() {
                    if !["title", "detail", "provider", "model"].contains(&key.as_str()) {
                        violations.push(format!("{prefix}.{key} is not a recognized field"));
                    }
                }
                Some(Phase {
                    title: required_text(
                        fields,
                        "title",
                        &format!("{prefix}.title"),
                        &mut violations,
                    ),
                    detail: optional_text(
                        fields,
                        "detail",
                        &format!("{prefix}.detail"),
                        &mut violations,
                    ),
                    provider: optional_text(
                        fields,
                        "provider",
                        &format!("{prefix}.provider"),
                        &mut violations,
                    ),
                    model: optional_text(
                        fields,
                        "model",
                        &format!("{prefix}.model"),
                        &mut violations,
                    ),
                })
            })
            .collect()
    });
    if !violations.is_empty() {
        return Err(Error {
            code: "META_INVALID",
            message: format!("invalid meta: {}", violations.join("; ")),
        });
    }
    Ok(Meta {
        name,
        description,
        when_to_use,
        phases,
    })
}

pub(crate) struct Output {
    pub value: Value,
    pub text: String,
}
pub(crate) fn foreground(
    run_id: &str,
    agents_started: usize,
    result: Value,
    request: &Request,
    config: &Config,
) -> Output {
    let text = render_result(
        &request.meta.name,
        agents_started,
        &result,
        config.max_result_chars,
    );
    Output {
        value: json!({"kind":"foreground","runId":run_id,"agentsStarted":agents_started,"result":result}),
        text,
    }
}
pub(crate) fn background(job_id: &str, run_id: &str, request: &Request) -> Output {
    Output{value:json!({"kind":"background","jobId":job_id,"runId":run_id}),text:format!("workflow \"{}\" started in the background as job {job_id}. Its return value arrives with the completion notice; check on it with job_output, stop it with job_kill.",request.meta.name)}
}
pub(crate) fn render_result(
    name: &str,
    agents_started: usize,
    value: &Value,
    max_chars: usize,
) -> String {
    let rendered = serde_json::to_string_pretty(value).expect("JSON values serialize");
    let length = rendered.encode_utf16().count();
    let clipped = if length > max_chars {
        let units: Vec<_> = rendered.encode_utf16().take(max_chars).collect();
        format!(
            "{}\n… [truncated: {} more characters]",
            String::from_utf16_lossy(&units),
            length - max_chars
        )
    } else {
        rendered
    };
    format!(
        "workflow \"{name}\" completed ({agents_started} agent{}).\nReturn value:\n{clipped}",
        if agents_started == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> Request {
        Request::parse(r#"{"script":"return args;","meta":{"name":"sample","description":"Test workflow"},"args":{"files":["a","b"]}}"#,&Config::default()).unwrap()
    }
    #[test]
    fn deployed_defaults_and_cpu_concurrency_match_deepseek() {
        let tool = Config::parse(&Config::defaults()).unwrap();
        assert_eq!(tool.tool_name, "workflow");
        assert_eq!(tool.max_result_chars, 50000);
        assert!(tool.enable_run_in_background);
        let engine = EngineConfig::parse(&EngineConfig::defaults()).unwrap();
        assert_eq!(engine.provider, "spawn");
        assert_eq!(engine.max_total_agents, 1000);
        assert_eq!(engine.max_items_per_call, 4096);
        assert_eq!(engine.sync_timeout_ms, 5000);
        for (cores, expected) in [(1, 1), (2, 1), (3, 1), (8, 6), (64, 16)] {
            assert_eq!(
                engine.limits_for_parallelism(cores).max_concurrent_agents,
                expected
            );
        }
        assert_eq!(
            EngineConfig::parse(&json!({"maxConcurrentAgents":27}))
                .unwrap()
                .limits()
                .max_concurrent_agents,
            27
        );
        for value in [
            json!(null),
            json!({"maxTotalAgents":0}),
            json!({"syncTimeoutMs":0}),
            json!({"maxConcurrentAgents":-1}),
            json!({"disposeGraceMs":5000}),
            json!({"maxItemsPerCall":9007199254740992u64}),
        ] {
            assert!(EngineConfig::parse(&value).is_err());
        }
        for value in [
            json!({"maxResultChars":0}),
            json!({"maxResultChars":null}),
            json!({"enableRunInBackground":"true"}),
            json!({"toolName":"bad tool"}),
            json!({"unknown":true}),
        ] {
            assert!(Config::parse(&value).is_err());
        }
    }
    #[test]
    fn requests_preserve_data_and_report_all_metadata_violations() {
        let request = request();
        assert_eq!(request.script, "return args;");
        assert_eq!(request.args, Some(json!({"files":["a","b"]})));
        assert!(!request.run_in_background);
        let meta = json!({"name":"  ","description":"D","whenToUse":"","phases":[{"title":"Inspect","detail":"","provider":"p","model":"m"}]});
        assert_eq!(
            serde_json::to_value(parse_meta(&meta).unwrap()).unwrap(),
            meta
        );
        let error=parse_meta(&json!({"name":"","description":2,"unknown":1,"phases":[{"title":"","model":null,"extra":1},null]})).unwrap_err();
        assert_eq!(error.code, "META_INVALID");
        for field in [
            "meta.name",
            "meta.description",
            "meta.unknown",
            "meta.phases[0].title",
            "meta.phases[0].model",
            "meta.phases[0].extra",
            "meta.phases[1]",
        ] {
            assert!(error.message.contains(field), "{field}: {}", error.message);
        }
        for arguments in [
            r#"[]"#,
            r#"{"script":"return 1;","meta":{"name":"n","description":"d"},"args":null}"#,
            r#"{"script":"return 1;","meta":{"name":"n","description":"d"},"run_in_background":null}"#,
            r#"{"script":"return 1;","meta":{"name":"n","description":"d"},"provider":"other"}"#,
        ] {
            assert!(Request::parse(arguments, &Config::default()).is_err());
        }
    }
    #[test]
    fn background_configuration_controls_schema_and_admission() {
        let enabled = Config::default();
        assert!(schema(&enabled)["parameters"]["properties"]
            .get("run_in_background")
            .is_some());
        let disabled =
            Config::parse(&json!({"toolName":"orchestrate","enableRunInBackground":false}))
                .unwrap();
        assert_eq!(schema(&disabled)["name"], "orchestrate");
        assert!(schema(&disabled)["parameters"]["properties"]
            .get("run_in_background")
            .is_none());
        assert!(guidance(&disabled).starts_with("Use the orchestrate tool ONLY"));
        let input = r#"{"script":"return 1;","meta":{"name":"sample","description":"D"},"run_in_background":true}"#;
        assert!(Request::parse(input, &enabled).unwrap().run_in_background);
        assert_eq!(
            Request::parse(input, &disabled).unwrap_err().message,
            "run_in_background is disabled for this tool"
        );
    }
    #[test]
    fn only_rendered_result_is_capped_and_background_payload_is_exact() {
        let request = request();
        let value = json!({"complete":"retained"});
        let config = Config::parse(&json!({"maxResultChars":4})).unwrap();
        let output = foreground("run-id", 1, value.clone(), &request, &config);
        assert_eq!(
            output.value,
            json!({"kind":"foreground","runId":"run-id","agentsStarted":1,"result":value})
        );
        assert_eq!(output.text,"workflow \"sample\" completed (1 agent).\nReturn value:\n{\n  \n… [truncated: 24 more characters]");
        let output = background("job-id", "run-id", &request);
        assert_eq!(
            output.value,
            json!({"kind":"background","jobId":"job-id","runId":"run-id"})
        );
        assert_eq!(output.text,"workflow \"sample\" started in the background as job job-id. Its return value arrives with the completion notice; check on it with job_output, stop it with job_kill.");
        assert_eq!(
            render_result("empty", 0, &Value::Null, 50000),
            "workflow \"empty\" completed (0 agents).\nReturn value:\nnull"
        );
    }
}
