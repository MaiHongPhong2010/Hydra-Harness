//! Provider-routed compaction policy, balanced input snapshots and durable checkpoints.

use super::{
    context::{self, Context},
    session_log::invalid,
};
use serde_json::{json, Map, Value};
use std::{collections::HashSet, io};

pub(super) const NAMESPACE: &str = "compaction-basic";
const MAX_SAFE: u64 = 9_007_199_254_740_991;
const POLICY_KEYS: [&str; 9] = [
    "thresholdRatio",
    "headroomTokens",
    "retainRatio",
    "retainTokens",
    "summarizationProvider",
    "summarizationModel",
    "maxTokens",
    "compactionRetries",
    "maxOverflowRetries",
];

#[derive(Clone)]
pub(super) enum Retention {
    Ratio(f64),
    Tokens(u64),
}
#[derive(Clone)]
pub(super) struct Policy {
    pub threshold: f64,
    pub headroom_tokens: u64,
    explicit_headroom: bool,
    pub retention: Retention,
    pub summary_target: Option<(String, String)>,
    pub max_tokens: u64,
    pub retries: u64,
    pub overflow_retries: u64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            threshold: 0.8,
            headroom_tokens: 65536,
            explicit_headroom: false,
            retention: Retention::Ratio(0.16),
            summary_target: None,
            max_tokens: 65536,
            retries: 1,
            overflow_retries: 1,
        }
    }
}

#[derive(Clone)]
pub(super) struct Config {
    base: Policy,
    overrides: Vec<(String, String, Policy)>,
    pub automatic: bool,
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let raw = value
            .as_object()
            .ok_or_else(|| invalid("compaction-basic must be a mapping"))?;
        validate_keys(raw, &["auto", "modelPolicies"])?;
        let base = Policy::patch(raw, &Policy::default(), None)?;
        let base_max_explicit = raw.contains_key("maxTokens");
        let automatic = match raw.get("auto") {
            None => true,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| invalid("compaction-basic.auto must be a boolean"))?,
        };
        let mut seen = HashSet::new();
        let mut overrides = Vec::new();
        if let Some(policies) = raw.get("modelPolicies") {
            for value in policies
                .as_array()
                .ok_or_else(|| invalid("compaction modelPolicies must be a list"))?
            {
                let raw = value
                    .as_object()
                    .ok_or_else(|| invalid("compaction model policy must be a mapping"))?;
                validate_keys(raw, &["provider", "model"])?;
                let provider = required_text(raw.get("provider"))?;
                let model = required_text(raw.get("model"))?;
                if !seen.insert((provider.to_owned(), model.to_owned())) {
                    return Err(invalid("duplicate compaction model policy"));
                }
                overrides.push((
                    provider.to_owned(),
                    model.to_owned(),
                    Policy::patch(
                        raw,
                        &base,
                        (base_max_explicit || !raw.contains_key("headroomTokens"))
                            .then_some(base.max_tokens),
                    )?,
                ));
            }
        }
        Ok(Self {
            base,
            overrides,
            automatic,
        })
    }
    pub fn policy(&self, provider: &str, model: &str) -> &Policy {
        self.overrides
            .iter()
            .find(|(p, m, _)| p == provider && m == model)
            .map_or(&self.base, |(_, _, policy)| policy)
    }
    pub fn defaults() -> Value {
        json!({"thresholdRatio":0.8,"headroomTokens":65536,"retainRatio":0.16,"summarizationProvider":"","summarizationModel":"","maxTokens":65536,"compactionRetries":1,"maxOverflowRetries":1,"modelPolicies":[],"auto":true})
    }
    pub fn schema() -> Value {
        let ratio = json!({"type":"number","min":0,"max":1});
        let integer = json!({"type":"number","min":0,"max":MAX_SAFE,"step":1});
        let mut policy = json!({"thresholdRatio":ratio,"headroomTokens":integer,"retainRatio":ratio,"retainTokens":integer,
            "summarizationProvider":{"type":"string"},"summarizationModel":{"type":"string"},
            "maxTokens":{"type":"number","min":1,"max":MAX_SAFE,"step":1},"compactionRetries":integer,"maxOverflowRetries":integer});
        let mut target = policy.clone();
        target["provider"] = json!({"type":"string"});
        target["model"] = json!({"type":"string"});
        policy["modelPolicies"] = json!({"type":"array","inner":{"type":"object","dict":target}});
        policy["auto"] = json!({"type":"boolean"});
        policy
    }
}

impl Policy {
    fn patch(
        raw: &Map<String, Value>,
        base: &Self,
        inherited_max_tokens: Option<u64>,
    ) -> io::Result<Self> {
        let ratio = |key: &str, default: f64| -> io::Result<f64> {
            match raw.get(key) {
                None => Ok(default),
                Some(value) => value
                    .as_f64()
                    .filter(|n| n.is_finite() && *n > 0.0 && *n <= 1.0)
                    .ok_or_else(|| invalid("compaction ratios must be within (0, 1]")),
            }
        };
        let count = |key: &str, default: u64, positive: bool| -> io::Result<u64> {
            match raw.get(key) {
                None => Ok(default),
                Some(value) => value.as_f64().filter(|n| {
                    n.is_finite() && n.fract() == 0.0
                        && *n >= if positive { 1.0 } else { 0.0 }
                        && *n <= MAX_SAFE as f64
                }).map(|n| n as u64).ok_or_else(||invalid(
                    "compaction budgets must be safe non-negative integers and maxTokens must be positive",
                )),
            }
        };
        if raw.contains_key("retainRatio") && raw.contains_key("retainTokens") {
            return Err(invalid(
                "compaction retainRatio and retainTokens are mutually exclusive",
            ));
        }
        let threshold = ratio("thresholdRatio", base.threshold)?;
        let headroom_tokens = count("headroomTokens", base.headroom_tokens, false)?;
        let max_tokens = count(
            "maxTokens",
            inherited_max_tokens.unwrap_or(headroom_tokens),
            true,
        )?;
        if max_tokens == 0 {
            return Err(invalid("compaction maxTokens must be positive when explicit or derived from headroomTokens"));
        }
        let retention = if raw.contains_key("retainRatio") {
            Retention::Ratio(ratio("retainRatio", 0.16)?)
        } else if raw.contains_key("retainTokens") {
            Retention::Tokens(count("retainTokens", 0, false)?)
        } else {
            base.retention.clone()
        };
        if matches!(retention,Retention::Ratio(ratio) if ratio>=threshold) {
            return Err(invalid(
                "compaction retainRatio must be below thresholdRatio",
            ));
        }
        let summary_target =
            match (
                raw.get("summarizationProvider"),
                raw.get("summarizationModel"),
            ) {
                (None, None) => base.summary_target.clone(),
                (Some(Value::String(provider)), Some(Value::String(model)))
                    if provider.is_empty() && model.is_empty() =>
                {
                    None
                }
                (Some(Value::String(provider)), Some(Value::String(model)))
                    if !provider.is_empty() && !model.is_empty() =>
                {
                    Some((provider.clone(), model.clone()))
                }
                _ => return Err(invalid(
                    "compaction summarizationProvider and summarizationModel must be set together",
                )),
            };
        Ok(Self {
            threshold,
            headroom_tokens,
            explicit_headroom: base.explicit_headroom || raw.contains_key("headroomTokens"),
            retention,
            summary_target,
            max_tokens,
            retries: count("compactionRetries", base.retries, false)?,
            overflow_retries: count("maxOverflowRetries", base.overflow_retries, false)?,
        })
    }

    pub fn budgets(
        &self,
        capacity: u64,
        reserved_completion_tokens: u64,
    ) -> io::Result<(u64, u64)> {
        let messages=capacity.checked_sub(reserved_completion_tokens).filter(|tokens|*tokens>0).ok_or_else(||invalid("compaction completion reservation leaves no message budget; increase contextWindow or reduce the effective request maxTokens"))?;
        // On small windows the default reserve must leave the configured fraction of
        // the remaining message budget available. Explicit reservations stay exact.
        let headroom = if self.explicit_headroom {
            self.headroom_tokens
        } else {
            let usable = (messages as f64 * self.threshold).floor() as u64;
            self.headroom_tokens.min(messages - usable)
        };
        let pressure = messages.checked_sub(headroom).filter(|tokens| *tokens > 0)
            .ok_or_else(|| invalid("compaction completion and headroom reservations leave no pressure budget; reduce maxTokens or headroomTokens, or increase contextWindow"))?;
        let threshold = (capacity as f64 * self.threshold)
            .min(pressure as f64)
            .floor() as u64;
        let retained = match self.retention {
            Retention::Ratio(ratio) => (messages as f64 * ratio).floor() as u64,
            Retention::Tokens(tokens) => tokens,
        };
        if retained >= threshold {
            return Err(invalid(
                "compaction retained token budget must be below the routed context threshold",
            ));
        }
        Ok((threshold, retained))
    }
}

fn validate_keys(raw: &Map<String, Value>, extra: &[&str]) -> io::Result<()> {
    if raw
        .keys()
        .any(|key| !POLICY_KEYS.contains(&key.as_str()) && !extra.contains(&key.as_str()))
    {
        return Err(invalid("unknown compaction configuration field"));
    }
    Ok(())
}
fn required_text(value: Option<&Value>) -> io::Result<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("compaction model policies need non-empty provider and model"))
}

pub(super) struct Plan {
    pub start: u64,
    pub end: u64,
    pub seqs: Vec<u64>,
    pub tokens: u64,
    pub route_tokens: u64,
    whole: Vec<u64>,
    pub header: Option<Value>,
}

impl Plan {
    pub fn head(context: &Context, retain: u64) -> io::Result<Option<Self>> {
        context
            .head_range(retain)?
            .map(|(start, end)| Self::region(context, start, end))
            .transpose()
    }
    pub fn head_priced(context: &Context, retain: u64, prices: &[u64]) -> io::Result<Option<Self>> {
        context
            .head_range_priced(retain, prices)?
            .map(|(start, end)| {
                let (first, last) = context.positions(start, end)?;
                let mut plan = Self::region(context, start, end)?;
                plan.route_tokens = prices[first..=last].iter().sum();
                Ok(plan)
            })
            .transpose()
    }
    pub fn region(context: &Context, start: u64, end: u64) -> io::Result<Self> {
        let (first, last) = context.balanced_span(start, end)?;
        let tokens = context.nodes()[first..=last]
            .iter()
            .map(|node| node.tokens)
            .sum();
        Ok(Self {
            start,
            end,
            seqs: context.nodes()[first..=last]
                .iter()
                .map(|node| node.seq())
                .collect(),
            tokens,
            route_tokens: tokens,
            whole: context.nodes().iter().map(|node| node.seq()).collect(),
            header: context.header.clone(),
        })
    }
    pub fn stable(&self, context: &Context, whole_surface: bool) -> io::Result<()> {
        let (first, last) = context.balanced_span(self.start, self.end)?;
        if context.nodes()[first..=last]
            .iter()
            .map(|node| node.seq())
            .ne(self.seqs.iter().copied())
            || whole_surface
                && context
                    .nodes()
                    .iter()
                    .map(|node| node.seq())
                    .ne(self.whole.iter().copied())
        {
            return Err(invalid(
                "the compacted conversation changed during summarization",
            ));
        }
        Ok(())
    }
    pub fn rows(
        &self,
        id: &str,
        command: Option<&str>,
        start_seq: u64,
        summary_seq: u64,
        result: Summary,
    ) -> io::Result<Vec<(&'static str, Value, Value)>> {
        let framed = frame(&result.text);
        if context::estimate_message(&json!({"role":"user","content":framed})) >= self.route_tokens
        {
            return Err(invalid(
                "summary is not smaller than the shadowed conversation",
            ));
        }
        let mut summary = json!({"compactionId":id,"summary":result.text,"rawOutput":result.raw,"llmStreamCall":true,"shadowedRange":{"start":self.start,"end":self.end},
            "shadowedSeqs":self.seqs,"shadowedTokenCount":self.tokens,"provider":result.provider,"model":result.model});
        if let Some(cap) = result.max_tokens {
            summary["maxTokens"] = json!(cap);
        }
        if let Some(usage) = result.usage {
            summary["usage"] = json!(usage);
        }
        if let Some(projection) = result.image_projection {
            summary["imageProjection"] = json!(projection);
        }
        if result.normalized_image_access {
            summary["normalizedImageAccess"] = json!(super::image_access::LOCAL);
        }
        if result.normalized_file_access {
            summary["normalizedFileAccess"] = json!(super::image_access::LOCAL);
        }
        let mut source = json!({"kind":"plugin","plugin":"compact","compactionId":id});
        if let Some(command) = command {
            summary["sourceCommandId"] = json!(command);
            source["sourceCommandId"] = json!(command);
        }
        let mut sources = vec![start_seq, summary_seq];
        sources.extend(self.seqs.iter().copied());
        Ok(vec![
            ("compaction/summary", summary, Value::Null),
            (
                "user/message",
                json!({"id":uuid::Uuid::new_v4().to_string(),"role":"user","content":framed,"source":source}),
                json!({"surfaceOp":{"op":"replace","start":self.start,"end":self.end},"sourceEventSeqs":sources}),
            ),
        ])
    }
}

pub(super) struct Summary {
    pub usage: Option<super::usage::Usage>,
    pub text: Vec<Value>,
    pub raw: Vec<Value>,
    pub provider: String,
    pub model: String,
    pub max_tokens: Option<u64>,
    pub image_projection: Option<&'static str>,
    pub normalized_image_access: bool,
    pub normalized_file_access: bool,
}

pub(super) enum Outcome {
    Applied(Value),
    Failed { kind: &'static str, message: String },
    Cancelled,
}

pub(super) fn lifecycle(id: &str, turn: Option<u64>, command: Option<&str>) -> Value {
    let mut data = json!({"compactionId":id,"turn":turn});
    if let Some(command) = command {
        data["sourceCommandId"] = json!(command);
    }
    data
}

fn frame(summary: &[Value]) -> Vec<Value> {
    let mut content =
        vec![json!({"type":"text","text":format!("{PREAMBLE}\n\n<compacted-summary>")})];
    content.extend_from_slice(summary);
    content.push(json!({"type":"text","text":"</compacted-summary>"}));
    content
}

const PREAMBLE:&str="This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. Treat the captured context as established background and build on it without restating it. Continue the task directly from the messages that follow, without acknowledging this checkpoint.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_context_defaults_scale_after_output_reservation_but_explicit_headroom_is_exact() {
        let config = Config::parse(&json!({"modelPolicies":[
            {"provider":"fixture","model":"inherited","compactionRetries":2},
            {"provider":"fixture","model":"strict","headroomTokens":65536}
        ]}))
        .unwrap();
        for model in ["plain", "inherited"] {
            let policy = config.policy("fixture", model);
            assert_eq!(policy.budgets(32768, 128).unwrap(), (26112, 5222));
            assert!(policy.budgets(32768, 32768).is_err());
        }
        assert!(config
            .policy("fixture", "strict")
            .budgets(32768, 128)
            .is_err());
        let config = Config::parse(&json!({"headroomTokens":65536,"modelPolicies":[
            {"provider":"fixture","model":"strict","maxTokens":512}
        ]}))
        .unwrap();
        assert!(config
            .policy("fixture", "strict")
            .budgets(32768, 128)
            .is_err());
    }

    #[test]
    fn pressure_reserves_completion_and_headroom_while_retention_uses_the_message_budget() {
        let config = Config::parse(&json!({})).unwrap();
        let policy = config.policy("fixture", "model");
        assert_eq!(
            policy.budgets(1_048_576, 262_144).unwrap(),
            (720_896, 125_829)
        );
        let config = Config::parse(&json!({"headroomTokens":10,"maxTokens":64})).unwrap();
        assert_eq!(
            config.policy("fixture", "model").budgets(100, 20).unwrap(),
            (70, 12)
        );
        let config =
            Config::parse(&json!({"headroomTokens":0,"maxTokens":1,"thresholdRatio":0.333}))
                .unwrap();
        assert_eq!(
            config.policy("fixture", "model").budgets(101, 1).unwrap(),
            (33, 16)
        );
        let config =
            Config::parse(&json!({"headroomTokens":10,"maxTokens":64,"retainTokens":69})).unwrap();
        assert_eq!(
            config.policy("fixture", "model").budgets(100, 20).unwrap(),
            (70, 69)
        );
    }

    #[test]
    fn headroom_and_summary_caps_follow_exact_target_inheritance() {
        let defaults = Config::defaults();
        assert_eq!(defaults["headroomTokens"], 65536);
        assert_eq!(defaults["maxTokens"], 65536);
        assert_eq!(Config::schema()["headroomTokens"]["min"], 0);
        let config = Config::parse(&json!({"headroomTokens":32768,"modelPolicies":[
            {"provider":"fixture","model":"derived","headroomTokens":16384},
            {"provider":"fixture","model":"inherited"},
            {"provider":"fixture","model":"explicit","headroomTokens":4096,"maxTokens":128}
        ]}))
        .unwrap();
        assert_eq!(config.policy("fixture", "derived").headroom_tokens, 16384);
        assert_eq!(config.policy("fixture", "derived").max_tokens, 16384);
        assert_eq!(config.policy("fixture", "inherited").headroom_tokens, 32768);
        assert_eq!(config.policy("fixture", "inherited").max_tokens, 32768);
        assert_eq!(config.policy("fixture", "explicit").max_tokens, 128);
        let config=Config::parse(&json!({"headroomTokens":32768,"maxTokens":64,"modelPolicies":[{"provider":"fixture","model":"zero-headroom","headroomTokens":0}]})).unwrap();
        assert_eq!(config.policy("fixture", "zero-headroom").headroom_tokens, 0);
        assert_eq!(config.policy("fixture", "zero-headroom").max_tokens, 64);
        assert!(Config::parse(&json!({"headroomTokens":0})).is_err());
        assert!(Config::parse(&json!({"modelPolicies":[{"provider":"fixture","model":"invalid-derived-cap","headroomTokens":0}]})).is_err());
        assert_eq!(
            Config::parse(&json!({"headroomTokens":0,"maxTokens":1}))
                .unwrap()
                .policy("fixture", "model")
                .max_tokens,
            1
        );
    }

    #[test]
    fn pressure_rejects_exhausted_windows_and_retention_at_the_effective_threshold() {
        for headroom in [
            json!(null),
            json!(-1),
            json!(1.5),
            json!(true),
            json!(MAX_SAFE + 1),
            json!("1"),
        ] {
            assert!(Config::parse(&json!({"headroomTokens":headroom,"maxTokens":1})).is_err());
        }
        let config = Config::parse(&json!({"headroomTokens":10,"maxTokens":1})).unwrap();
        for (capacity, reserved) in [(0, 0), (100, 100), (100, 101), (100, 90), (100, 95)] {
            assert!(config
                .policy("fixture", "model")
                .budgets(capacity, reserved)
                .is_err());
        }
        let config =
            Config::parse(&json!({"headroomTokens":10,"maxTokens":1,"retainTokens":70})).unwrap();
        assert!(config.policy("fixture", "model").budgets(100, 20).is_err());
        let config = Config::parse(
            &json!({"headroomTokens":10,"maxTokens":1,"thresholdRatio":0.5,"retainTokens":50}),
        )
        .unwrap();
        assert!(config.policy("fixture", "model").budgets(100, 20).is_err());
    }

    fn summary() -> Summary {
        Summary {
            usage: None,
            text: vec![json!({"type":"text","text":"Checkpoint."})],
            raw: Vec::new(),
            provider: "fixture".into(),
            model: "fixture".into(),
            max_tokens: None,
            image_projection: None,
            normalized_image_access: false,
            normalized_file_access: false,
        }
    }

    #[test]
    fn checkpoint_shrink_uses_route_price_and_claim_keeps_structural_tokens() {
        let framed =
            context::estimate_message(&json!({"role":"user","content":frame(&summary().text)}));
        let mut plan = Plan {
            start: 3,
            end: 3,
            seqs: vec![3],
            tokens: 1,
            route_tokens: framed + 1,
            whole: vec![3],
            header: None,
        };
        let rows = plan.rows("compact", None, 7, 8, summary()).unwrap();
        assert_eq!(rows[0].1["shadowedTokenCount"], 1);
        assert_eq!(rows[0].1["shadowedSeqs"], json!([3]));
        assert_eq!(
            rows[1].2["surfaceOp"],
            json!({"op":"replace","start":3,"end":3})
        );
        plan.tokens = framed + 100;
        for route in [framed, framed - 1] {
            plan.route_tokens = route;
            assert!(plan.rows("compact", None, 7, 8, summary()).is_err());
        }
    }

    #[test]
    fn priced_head_selects_by_route_positions_without_changing_structural_claims() {
        let events=(0..3).map(|seq|json!({"type":"user/message","seq":seq,"time":1_767_225_600_000_i64+seq,"surfaceOp":"append",
            "data":{"id":format!("message-{seq}"),"role":"user","content":[{"type":"text","text":if seq==0 {"a".repeat(4000)}else{"b".into()}}],"source":{"kind":"user"}}})).collect::<Vec<_>>();
        let context = Context::replay(&events).unwrap();
        let legacy = Plan::head(&context, 2).unwrap().unwrap();
        assert_eq!(legacy.seqs, [0, 1]);
        assert_eq!(legacy.route_tokens, legacy.tokens);
        let priced = Plan::head_priced(&context, 2, &[1, 200, 1])
            .unwrap()
            .unwrap();
        assert_eq!(priced.seqs, [0]);
        assert_eq!(priced.route_tokens, 1);
        assert_eq!(priced.tokens, context.nodes()[0].tokens);
        assert!(priced.tokens > priced.route_tokens);
    }
}

pub(super) const INSTRUCTION:&str=concat!(
"You are now acting as a compaction engine for this AI coding assistant. Condense the conversation ABOVE into a structured checkpoint that lets another model resume the work with no loss of essential context.\n\n",
"Output EXACTLY the Markdown structure below: keep every section, in order. Use terse bullets, not prose paragraphs. Write \"(none)\" for an empty section — never drop a section.\n\n",
"## Primary Request and Intent\n- [the user's original and evolving goals; quote verbatim where the exact wording matters]\n\n",
"## Key Technical Concepts\n- [technologies, frameworks, patterns, and conventions in play]\n\n",
"## Files and Code\n- [exact path: why it matters, key changes or snippets]\n\n",
"## Errors and Fixes\n- [error: how it was resolved, plus any related user feedback]\n\n",
"## Pending Jobs\n- [explicitly requested work not yet completed]\n\n",
"## Current Work\n- [precisely what was in progress at this checkpoint]\n\n",
"## Next Step\n- [the single next action, directly in line with the most recent request, or \"(none)\"]\n\n",
"## Critical Context\n- [decisions and their rationale, constraints, user preferences, open questions, data needed to continue]\n\n",
"Rules:\n- Write concise English engineering prose. Preserve exact file paths, commands, error strings, identifiers, numeric values, function signatures, and syntax fragments.\n",
"- Capture user feedback and explicit instructions faithfully, especially corrections.\n",
"- Do NOT mention this summarization request or that the context was compacted.\n",
"- Output only the checkpoint text: do not call any tool or take any other action.\n",
"- If the conversation already contains a <compacted-summary> block, it is a PRIOR checkpoint. Do not copy it forward verbatim: preserve still-true facts, drop stale ones, and merge newer information into a single consolidated summary under the same structure."
);
