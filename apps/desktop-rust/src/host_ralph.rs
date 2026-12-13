//! Fixed foreground Ralph rounds on the native Workflow engine.

use super::workflow_contract::{Config as WorkflowConfig, Error, Output, Request};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io;

pub(super) const NAME: &str = "ralph";
pub(super) const NAMESPACE: &str = "tool-ralph";
pub(super) const GUIDANCE: &str = "Use the ralph tool ONLY when the direct human explicitly asks for a Ralph loop or fresh-agent iterative execution. Each Ralph round starts a fresh child with no conversation seed and uses the shared workspace as durable memory. Completion and blockers are worker reports, not independent evaluation. Use same-session goal tools for ordinary long-running objectives, and plain subagents or workflows for bounded delegation and fan-out.";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const TRUNCATION: &str = "\n… [truncated]";

#[derive(Clone, Debug, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub subagent_provider: String,
    pub max_rounds: usize,
    pub max_handoff_chars: usize,
    pub max_result_chars: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            subagent_provider: "spawn".into(),
            max_rounds: 64,
            max_handoff_chars: 16_384,
            max_result_chars: 16_384,
        }
    }
}
impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| invalid_config())?;
        if config.subagent_provider.is_empty()
            || config.subagent_provider != config.subagent_provider.trim()
            || [
                config.max_rounds,
                config.max_handoff_chars,
                config.max_result_chars,
            ]
            .into_iter()
            .any(|n| n == 0 || n as u64 > MAX_SAFE_INTEGER)
        {
            return Err(invalid_config());
        }
        Ok(config)
    }
    pub fn defaults() -> Value {
        json!({"subagentProvider":"spawn","maxRounds":64,"maxHandoffChars":16384,"maxResultChars":16384})
    }
    pub fn schema() -> Value {
        json!({"subagentProvider":{"type":"string"},"maxRounds":{"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1},
            "maxHandoffChars":{"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1},
            "maxResultChars":{"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1}})
    }
}
fn invalid_config() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid tool-ralph settings")
}
fn error(code: &'static str, message: impl Into<String>) -> Error {
    Error {
        code,
        message: message.into(),
    }
}
pub(super) fn schema(config: &Config) -> Value {
    json!({"name":NAME,"description":"Run a foreground fresh-agent Ralph loop toward one immutable objective. Use only when the direct human explicitly asks for Ralph or fresh-agent iteration. Each round opens a fresh child with only the objective and a bounded structured handoff. Completion and blockers are worker reports.",
    "parameters":{"type":"object","additionalProperties":false,"required":["objective"],"properties":{
        "objective":{"type":"string","description":"Immutable objective for every fresh round."},
        "maxRounds":{"type":"integer","minimum":1,"maximum":config.max_rounds,"description":"Optional round cap bounded by the deployment and Workflow engine limits."}
    }}})
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Arguments {
    objective: String,
    max_rounds: Option<usize>,
}
pub(super) struct Call {
    pub request: Request,
    pub max_rounds: usize,
}
impl Call {
    pub fn parse(arguments: &str, config: &Config, engine_limit: usize) -> Result<Self, Error> {
        let raw: Value = serde_json::from_str(arguments)
            .map_err(|_| error("INVALID_TOOL_ARGS", "Invalid Ralph arguments"))?;
        if raw.get("maxRounds").is_some_and(Value::is_null) {
            return Err(error(
                "INVALID_TOOL_ARGS",
                "Ralph maxRounds must be an integer",
            ));
        }
        let input: Arguments = serde_json::from_value(raw)
            .map_err(|_| error("INVALID_TOOL_ARGS", "Invalid Ralph arguments"))?;
        let objective = input.objective.trim();
        let max_rounds = input
            .max_rounds
            .unwrap_or(config.max_rounds.min(engine_limit));
        if objective.is_empty()
            || max_rounds == 0
            || max_rounds > config.max_rounds
            || max_rounds > engine_limit
            || max_rounds as u64 > MAX_SAFE_INTEGER
        {
            return Err(error("INVALID_TOOL_ARGS","Ralph objective must be nonempty and maxRounds must fit the deployment and Workflow engine limits"));
        }
        let request = Request::parse(&json!({
            "script":SCRIPT,
            "meta":{"name":"ralph-loop","description":"Iterate toward one objective with a fresh child and bounded structured handoff per round.",
                "phases":[{"title":"Fresh-agent rounds","detail":"One clean child context per Ralph round."}]},
            "args":{"objective":objective,"maxRounds":max_rounds,"maxHandoffChars":config.max_handoff_chars},
            "run_in_background":false
        }).to_string(), &WorkflowConfig::default())?;
        Ok(Self {
            request,
            max_rounds,
        })
    }
    pub fn present(&self, mut output: Output, config: &Config) -> Result<Output, Error> {
        let value = &output.value["result"];
        let rounds = value["roundsStarted"]
            .as_u64()
            .filter(|n| *n > 0 && *n <= self.max_rounds as u64)
            .ok_or_else(|| {
                error(
                    "RUN_FAILED",
                    "Ralph workflow returned an invalid round count",
                )
            })?;
        if output.value["agentsStarted"].as_u64() != Some(rounds) {
            return Err(error("RUN_FAILED", "Ralph round and child counts disagree"));
        }
        let status = value["status"].as_str().unwrap_or_default();
        let keys = value
            .as_object()
            .ok_or_else(|| error("RUN_FAILED", "Invalid Ralph terminal result"))?;
        if status == "round-failed" {
            if keys.len() != 3 || !keys.contains_key("lastReport") {
                return Err(error("RUN_FAILED", "Invalid Ralph child failure"));
            }
            let detail = if rounds == 1 {
                if !value["lastReport"].is_null() {
                    return Err(error("RUN_FAILED", "Invalid first Ralph failure"));
                }
                "No previous handoff was available.".into()
            } else {
                validate_report(&value["lastReport"], "continue", config.max_handoff_chars)?;
                format!("Last successful handoff:\n{}", pretty(&value["lastReport"]))
            };
            return Err(error("RUN_FAILED",bound(&format!("Ralph round {rounds} child failed before producing a structured report.\n{detail}"),config.max_result_chars)));
        }
        if keys.len() != 3 || !keys.contains_key("report") {
            return Err(error("RUN_FAILED", "Invalid Ralph terminal result"));
        }
        let expected = match status {
            "complete" => "complete",
            "blocked" => "blocked",
            "budget-limited" if rounds == self.max_rounds as u64 => "continue",
            _ => {
                return Err(error(
                    "RUN_FAILED",
                    "Invalid Ralph terminal status or premature round limit",
                ))
            }
        };
        validate_report(&value["report"], expected, config.max_handoff_chars)?;
        let plural = if rounds == 1 { "round" } else { "rounds" };
        let title = match status {
            "complete" => format!("Ralph worker reported completion after {rounds} {plural}."),
            "blocked" => format!("Ralph worker reported a blocker after {rounds} {plural}."),
            _ => format!(
                "Ralph reached its {rounds} {plural} limit; the worker reported work remaining."
            ),
        };
        output.text = bound(
            &format!("{title}\nFinal report:\n{}", pretty(&value["report"])),
            config.max_result_chars,
        );
        Ok(output)
    }
}
fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("JSON serializes")
}
fn normalized(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.is_empty() && s == s.trim())
}
fn validate_report(value: &Value, expected: &str, max: usize) -> Result<(), Error> {
    let invalid = || {
        error(
            "RUN_FAILED",
            "Ralph workflow returned a malformed or oversized round report",
        )
    };
    let fields = value.as_object().ok_or_else(invalid)?;
    if fields.len() != 5
        || ["status", "summary", "evidence", "nextSteps", "blocker"]
            .into_iter()
            .any(|key| !fields.contains_key(key))
        || value["status"] != expected
        || !normalized(&value["summary"])
        || !value["blocker"].as_str().is_some_and(|s| s == s.trim())
    {
        return Err(invalid());
    }
    let evidence = value["evidence"]
        .as_array()
        .filter(|a| a.iter().all(normalized))
        .ok_or_else(invalid)?;
    let next = value["nextSteps"]
        .as_array()
        .filter(|a| a.iter().all(normalized))
        .ok_or_else(invalid)?;
    let blocker = value["blocker"].as_str().expect("validated blocker");
    if match expected {
        "continue" => next.is_empty() || !blocker.is_empty(),
        "complete" => evidence.is_empty() || !next.is_empty() || !blocker.is_empty(),
        "blocked" => blocker.is_empty(),
        _ => true,
    } || value.to_string().encode_utf16().count() > max
    {
        return Err(invalid());
    }
    Ok(())
}
fn prefix(text: &str, cap: usize) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= cap
        })
        .collect()
}
fn bound(text: &str, cap: usize) -> String {
    if text.encode_utf16().count() <= cap {
        return text.into();
    }
    let mark = TRUNCATION.encode_utf16().count();
    if cap <= mark {
        return prefix(TRUNCATION, cap);
    }
    format!("{}{}", prefix(text, cap - mark), TRUNCATION)
}

const SCRIPT: &str = r###"const reportSchema = {
  type: 'object',
  properties: {
    status: { type: 'string', enum: ['continue', 'complete', 'blocked'] },
    summary: { type: 'string' },
    evidence: { type: 'array', items: { type: 'string' } },
    nextSteps: { type: 'array', items: { type: 'string' } },
    blocker: { type: 'string' },
  },
  required: ['status', 'summary', 'evidence', 'nextSteps', 'blocker'],
  additionalProperties: false,
}

function normalizedText(value) {
  return typeof value === 'string' && value.length > 0 && value === value.trim()
}

function normalizedList(value) {
  return Array.isArray(value) && value.every(normalizedText)
}

function validateReport(report) {
  if (report === null || typeof report !== 'object' || Array.isArray(report)) {
    throw new Error('Ralph child returned no structured round report')
  }
  if (!normalizedText(report.summary)) {
    throw new Error('Ralph round report summary must be non-empty and normalized')
  }
  if (!normalizedList(report.evidence) || !normalizedList(report.nextSteps)) {
    throw new Error('Ralph round report evidence and nextSteps must contain only non-empty normalized strings')
  }
  if (typeof report.blocker !== 'string' || report.blocker !== report.blocker.trim()) {
    throw new Error('Ralph round report blocker must be a normalized string')
  }
  switch (report.status) {
    case 'continue':
      if (report.nextSteps.length === 0 || report.blocker !== '') {
        throw new Error('a continuing Ralph report needs nextSteps and an empty blocker')
      }
      break
    case 'complete':
      if (report.evidence.length === 0 || report.nextSteps.length !== 0 || report.blocker !== '') {
        throw new Error('a complete Ralph report needs evidence, no nextSteps, and an empty blocker')
      }
      break
    case 'blocked':
      if (!normalizedText(report.blocker)) {
        throw new Error('a blocked Ralph report needs a concrete blocker')
      }
      break
    default:
      throw new Error('Ralph round report status is invalid')
  }
  const serialized = JSON.stringify(report)
  if (serialized.length > args.maxHandoffChars) {
    throw new Error('Ralph round report exceeds maxHandoffChars (' + serialized.length + ' > ' + args.maxHandoffChars + ')')
  }
  return report
}

let previous
phase('Fresh-agent rounds')
for (let round = 1; round <= args.maxRounds; round += 1) {
  const prior = previous === undefined ? '(none � this is the first round)' : JSON.stringify(previous)
  const prompt = [
    'You are one fresh worker in a foreground Ralph loop. You receive no parent conversation and no prior child session. Do not call the ralph tool: this round already is its worker.',
    'Immutable objective:\n' + args.objective,
    'Ralph round: ' + round + ' of ' + args.maxRounds + '.',
    'The shared workspace and its current working tree are the long-term memory and source of truth. Inspect them before acting, preserve existing work, perform concrete in-scope work, and verify what you change. Treat the previous report only as a bounded handoff; confirm it against the workspace.',
    'Previous structured handoff:\n' + prior,
    'Return one report with exact normalized strings. Use status continue with at least one nextSteps entry while useful work remains; complete only with concrete evidence and no nextSteps; blocked only when no meaningful progress is possible without human input or an external-state change. blocker must be empty unless blocked.',
  ].join('\n\n')
  const rawReport = await agent(prompt, {
    label: 'Ralph round ' + round,
    phase: 'Fresh-agent rounds',
    schema: reportSchema,
  })
  if (rawReport === null) {
    return { status: 'round-failed', roundsStarted: round, lastReport: previous ?? null }
  }
  const report = validateReport(rawReport)
  if (report.status === 'complete') return { status: 'complete', roundsStarted: round, report }
  if (report.status === 'blocked') return { status: 'blocked', roundsStarted: round, report }
  previous = report
}
return { status: 'budget-limited', roundsStarted: args.maxRounds, report: previous }"###;

#[cfg(test)]
mod tests {
    use super::*;

    fn report(status: &str) -> Value {
        match status {
            "complete" => {
                json!({"status":"complete","summary":"Verified the change","evidence":["Focused check passed"],"nextSteps":[],"blocker":""})
            }
            "blocked" => {
                json!({"status":"blocked","summary":"Work needs input","evidence":[],"nextSteps":[],"blocker":"Required credential is unavailable"})
            }
            _ => {
                json!({"status":"continue","summary":"Made progress","evidence":[],"nextSteps":["Verify the remaining behavior"],"blocker":""})
            }
        }
    }
    fn output(result: Value) -> Output {
        Output {
            text: String::new(),
            value: json!({"kind":"foreground","runId":"run-fixture","agentsStarted":result["roundsStarted"],"result":result}),
        }
    }
    #[test]
    fn configuration_and_calls_enforce_deployment_and_engine_limits() {
        let config = Config::parse(&Config::defaults()).unwrap();
        assert_eq!(config.max_rounds, 64);
        let call = Call::parse(r#"{"objective":"  Finish the work  "}"#, &config, 8).unwrap();
        assert_eq!(call.max_rounds, 8);
        assert_eq!(
            call.request.args.as_ref().unwrap()["objective"],
            "Finish the work"
        );
        assert!(!call.request.run_in_background);
        assert_eq!(call.request.script, SCRIPT);
        for args in [
            r#"{"objective":" "}"#,
            r#"{"objective":"x","maxRounds":0}"#,
            r#"{"objective":"x","maxRounds":9}"#,
            r#"{"objective":"x","maxRounds":1.5}"#,
            r#"{"objective":"x","maxRounds":null}"#,
            r#"{"objective":"x","script":"return 1"}"#,
            r#"{"objective":"x","run_in_background":true}"#,
        ] {
            assert_eq!(
                Call::parse(args, &config, 8).err().unwrap().code,
                "INVALID_TOOL_ARGS"
            );
        }
        for config in [
            json!({"maxRounds":0}),
            json!({"maxHandoffChars":0}),
            json!({"maxResultChars":9007199254740992_u64}),
            json!({"subagentProvider":" fork "}),
        ] {
            assert!(Config::parse(&config).is_err());
        }
    }
    #[test]
    fn completion_blocker_and_round_limit_remain_worker_reports() {
        let config = Config::default();
        let call = Call::parse(r#"{"objective":"Finish","maxRounds":2}"#, &config, 2).unwrap();
        for (status, rounds, phase, phrase) in [
            ("complete", 1, "complete", "worker reported completion"),
            ("blocked", 1, "blocked", "worker reported a blocker"),
            (
                "budget-limited",
                2,
                "continue",
                "worker reported work remaining",
            ),
        ] {
            let result = json!({"status":status,"roundsStarted":rounds,"report":report(phase)});
            let rendered = call.present(output(result.clone()), &config).unwrap();
            assert!(rendered.text.contains(phrase));
            assert_eq!(rendered.value["result"], result);
        }
        assert!(call
            .present(
                output(
                    json!({"status":"budget-limited","roundsStarted":1,"report":report("continue")})
                ),
                &config
            )
            .is_err());
    }
    #[test]
    fn malformed_or_oversized_handoffs_cannot_be_reported_as_success() {
        let mut invalid = report("complete");
        invalid["evidence"] = json!([]);
        assert!(validate_report(&invalid, "complete", 16384).is_err());
        invalid = report("continue");
        invalid["nextSteps"] = json!([]);
        assert!(validate_report(&invalid, "continue", 16384).is_err());
        invalid = report("blocked");
        invalid["blocker"] = json!(" ");
        assert!(validate_report(&invalid, "blocked", 16384).is_err());
        invalid = report("complete");
        invalid["unowned"] = json!(true);
        assert!(validate_report(&invalid, "complete", 16384).is_err());
        let valid = report("complete");
        let length = valid.to_string().encode_utf16().count();
        assert!(validate_report(&valid, "complete", length).is_ok());
        assert!(validate_report(&valid, "complete", length - 1).is_err());
    }
    #[test]
    fn failed_children_preserve_a_bounded_last_handoff_without_success() {
        let mut config = Config::default();
        config.max_result_chars = 120;
        let call = Call::parse(r#"{"objective":"Finish","maxRounds":2}"#, &config, 2).unwrap();
        let failure = call
            .present(
                output(json!({"status":"round-failed","roundsStarted":2,
            "lastReport":report("continue")})),
                &config,
            )
            .err()
            .unwrap();
        assert_eq!(failure.code, "RUN_FAILED");
        assert!(failure.message.starts_with("Ralph round 2 child failed"));
        assert!(failure.message.encode_utf16().count() <= 120);
        assert!(call
            .present(
                output(json!({"status":"round-failed","roundsStarted":2,"lastReport":null})),
                &config
            )
            .is_err());
    }
    #[test]
    fn result_bounds_include_the_marker_and_preserve_utf8() {
        for cap in 1..32 {
            let rendered = bound(&"😀".repeat(64), cap);
            assert!(rendered.encode_utf16().count() <= cap);
            assert!(!rendered.contains('\u{fffd}'));
        }
    }
}
