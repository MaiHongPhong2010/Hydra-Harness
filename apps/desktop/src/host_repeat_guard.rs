//! Advisory repeat-call context; the live Agent owns its in-memory chain.

use regex::Regex;
use serde_json::{json, Value};
use std::{cmp::Ordering, io, sync::Mutex};
use uuid::Uuid;

pub(super) const NAMESPACE: &str = "repeat-tool-reminder";
const GENTLE: &str = "You are repeating the exact same tool call with identical arguments. Carefully analyze the previous result before calling again: if the task is not complete, try a different approach or different arguments instead of repeating the call.";

#[derive(Clone)]
pub(super) struct Config {
    thresholds: Vec<f64>,
    include: Vec<Regex>,
    exclude: Vec<Regex>,
    preview_chars: f64,
    identity: String,
}

impl Config {
    pub fn defaults() -> Value {
        json!({"thresholds":[3,5,8],"include":[],"exclude":[],"argumentsPreviewChars":500})
    }

    pub fn schema() -> Value {
        json!({"thresholds":{"type":"array","inner":{"type":"number","min":2,"step":1}},
            "include":{"type":"array","inner":{"type":"string"}},
            "exclude":{"type":"array","inner":{"type":"string"}},
            "argumentsPreviewChars":{"type":"number","min":1,"step":1}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let defaults = Self::defaults();
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("repeat-tool-reminder settings must be a mapping"))?;
        if fields.keys().any(|key| defaults.get(key).is_none()) {
            return Err(invalid("unknown repeat-tool-reminder setting"));
        }
        let field = |key: &str| fields.get(key).or_else(|| defaults.get(key)).unwrap();
        let integer = |value: &Value, minimum: f64| {
            value.as_f64()
            .filter(|value| value.is_finite() && value.fract() == 0.0 && *value >= minimum)
            .ok_or_else(|| invalid("repeat-tool-reminder thresholds and preview limit must be positive integers"))
        };
        let mut thresholds: Vec<f64> = field("thresholds")
            .as_array()
            .filter(|values| !values.is_empty())
            .ok_or_else(|| invalid("repeat-tool-reminder thresholds must not be empty"))?
            .iter()
            .map(|value| integer(value, 2.0))
            .collect::<io::Result<_>>()?;
        thresholds.sort_by(f64::total_cmp);
        if thresholds.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(invalid(
                "repeat-tool-reminder thresholds must not contain duplicates",
            ));
        }
        let preview_chars = integer(field("argumentsPreviewChars"), 1.0)?;
        let patterns =
            |key| -> io::Result<Vec<Regex>> {
                field(key)
                    .as_array()
                    .ok_or_else(|| invalid("repeat-tool-reminder patterns must be arrays"))?
                    .iter()
                    .map(|value| {
                        wildcard(value.as_str().ok_or_else(|| {
                            invalid("repeat-tool-reminder patterns must be strings")
                        })?)
                    })
                    .collect()
            };
        let include = patterns("include")?;
        let exclude = patterns("exclude")?;
        let identity =
            json!({"thresholds":thresholds,"include":field("include"),"exclude":field("exclude"),
            "argumentsPreviewChars":preview_chars})
            .to_string();
        Ok(Self {
            thresholds,
            include,
            exclude,
            preview_chars,
            identity,
        })
    }

    fn tracked(&self, name: &str) -> bool {
        (self.include.is_empty() || self.include.iter().any(|pattern| pattern.is_match(name)))
            && !self.exclude.iter().any(|pattern| pattern.is_match(name))
    }
}

#[derive(Default)]
struct State {
    config: Option<String>,
    chain: Option<Chain>,
}

struct Chain {
    tool: String,
    arguments: String,
    count: f64,
}

#[derive(Default)]
pub(super) struct Runtime {
    state: Mutex<State>,
}

impl Runtime {
    /// Human input resets the chain; plugin notices and compaction do not.
    pub fn reset(&self) {
        self.state.lock().unwrap().chain = None;
    }

    /// Call once after each attempt, including denials and failures, before durable context delivery.
    pub fn observe(
        &self,
        config: Option<&Config>,
        tool: &str,
        raw_arguments: &str,
    ) -> Option<Value> {
        let mut state = self.state.lock().unwrap();
        let Some(config) = config else {
            *state = State::default();
            return None;
        };
        if state.config.as_deref() != Some(&config.identity) {
            state.config = Some(config.identity.clone());
            state.chain = None;
        }
        if !config.tracked(tool) {
            return None;
        }
        let value = if raw_arguments.is_empty() {
            json!({})
        } else {
            serde_json::from_str(raw_arguments)
                .unwrap_or_else(|_| Value::String(raw_arguments.to_owned()))
        };
        let arguments = canonical(&value);
        let count = state
            .chain
            .as_ref()
            .filter(|chain| chain.tool == tool && chain.arguments == arguments)
            .map_or(1.0, |chain| chain.count + 1.0);
        state.chain = Some(Chain {
            tool: tool.to_owned(),
            arguments: arguments.clone(),
            count,
        });
        if !config.thresholds.contains(&count) {
            return None;
        }
        let count = number(count);
        let text = if state.chain.as_ref().unwrap().count == config.thresholds[0] {
            GENTLE.to_owned()
        } else {
            format!("Repeated tool call detected:\n- tool: {tool}\n- consecutive_calls: {count}\n- arguments: {}\nThe repeated calls are not making progress. Do not call this tool with these exact arguments again. Inspect the latest result and choose a different action, different arguments, or finish the task if enough evidence has been gathered.", preview(&arguments, config.preview_chars))
        };
        Some(
            json!({"id":Uuid::new_v4().to_string(),"role":"user","content":[{"type":"text","text":text}],
            "source":{"kind":"plugin","plugin":NAMESPACE,"form":"notice","summary":format!("{tool} × {count}")}}),
        )
    }
}

fn wildcard(pattern: &str) -> io::Result<Regex> {
    let parts = pattern.split('*').map(regex::escape).collect::<Vec<_>>();
    Regex::new(&format!(
        "\\A(?:{})\\z",
        parts.join("[^\\n\\r\\x{2028}\\x{2029}]*")
    ))
    .map_err(|_| invalid("repeat-tool-reminder wildcard exceeds regex limits"))
}

fn number(value: f64) -> String {
    if value == 0.0 {
        "0".to_owned()
    } else {
        dragonbox_ecma::Buffer::new()
            .format_finite(value)
            .to_owned()
    }
}

fn array_index(key: &str) -> Option<u32> {
    key.parse::<u32>()
        .ok()
        .filter(|index| *index != u32::MAX && index.to_string() == key)
}

fn key_order(left: &str, right: &str) -> Ordering {
    match (array_index(left), array_index(right)) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => left.encode_utf16().cmp(right.encode_utf16()),
    }
}

fn canonical(value: &Value) -> String {
    match value {
        Value::Number(value) => number(value.as_f64().expect("finite parsed JSON number")),
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        Value::Object(values) => {
            let mut keys: Vec<_> = values
                .keys()
                .filter(|key| key.as_str() != "__proto__")
                .collect();
            keys.sort_by(|left, right| key_order(left, right));
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|key| format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap(),
                        canonical(&values[key])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        _ => serde_json::to_string(value).unwrap(),
    }
}

fn preview(canonical: &str, cap: f64) -> String {
    let units: Vec<_> = canonical.encode_utf16().collect();
    if units.len() as f64 <= cap {
        return canonical.to_owned();
    }
    let mut cap = cap as usize;
    // shortcut: keep split UTF-16 pairs intact until durable JSON can represent isolated surrogates.
    if cap > 0 && (0xd800..=0xdbff).contains(&units[cap - 1]) {
        cap -= 1;
    }
    format!(
        "{}… (+{} more chars)",
        String::from_utf16(&units[..cap]).expect("UTF-8 source retains complete surrogate pairs"),
        units.len() - cap
    )
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: Value) -> Config {
        Config::parse(&value).unwrap()
    }
    fn text(message: &Value) -> &str {
        message["content"][0]["text"].as_str().unwrap()
    }

    #[test]
    fn validates_and_sorts_thresholds_without_changing_mount_defaults() {
        let defaults = config(json!({}));
        assert_eq!(defaults.thresholds, [3.0, 5.0, 8.0]);
        assert!(defaults.tracked("todo_write"));
        assert_eq!(config(json!({"thresholds":[4,2]})).thresholds, [2.0, 4.0]);
        for value in [
            json!({"thresholds":[]}),
            json!({"thresholds":[1]}),
            json!({"thresholds":[2.5]}),
            json!({"thresholds":[3,3.0]}),
            json!({"argumentsPreviewChars":0}),
            json!({"argumentsPreviewChars":12.5}),
            json!({"include":[false]}),
            json!({"unknown":1}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        assert!(
            Config::parse(&json!({"thresholds":[1e100],"argumentsPreviewChars":1e100})).is_ok()
        );
    }

    #[test]
    fn canonical_arguments_use_js_numbers_utf16_order_and_integer_property_order() {
        let value: Value = serde_json::from_str(r#"{"z":1e-7,"10":10,"2":2,"01":1,"nested":{"b":-0.0,"a":9007199254740993},"\uE000":1,"😀":2,"__proto__":{"ignored":true}}"#).unwrap();
        assert_eq!(canonical(&value), "{\"2\":2,\"10\":10,\"01\":1,\"nested\":{\"a\":9007199254740992,\"b\":0},\"z\":1e-7,\"😀\":2,\"\u{e000}\":1}");
        assert_eq!(
            canonical(&json!([1e20, 1e21, 1e-6, 1e-7])),
            "[100000000000000000000,1e+21,0.000001,1e-7]"
        );
    }

    #[test]
    fn excluded_calls_are_transparent_and_first_sorted_threshold_is_gentle() {
        let runtime = Runtime::default();
        let config = config(json!({"thresholds":[4,2],"exclude":["todo_*"]}));
        assert!(runtime
            .observe(Some(&config), "probe", r#"{"a":1,"b":[2]}"#)
            .is_none());
        assert!(runtime.observe(Some(&config), "todo_write", "{}").is_none());
        let gentle = runtime
            .observe(Some(&config), "probe", r#"{"b":[2],"a":1}"#)
            .unwrap();
        assert_eq!(text(&gentle), GENTLE);
        assert_eq!(
            gentle["source"],
            json!({"kind":"plugin","plugin":NAMESPACE,"form":"notice","summary":"probe × 2"})
        );
        assert!(runtime
            .observe(Some(&config), "probe", r#"{"a":1,"b":[2]}"#)
            .is_none());
        let detailed = runtime
            .observe(Some(&config), "probe", r#"{"a":1,"b":[2]}"#)
            .unwrap();
        assert!(
            text(&detailed).contains("consecutive_calls: 4\n- arguments: {\"a\":1,\"b\":[2]}\n")
        );
        assert!(runtime
            .observe(Some(&config), "probe", r#"{"a":1,"b":[2]}"#)
            .is_none());
    }

    #[test]
    fn tracked_changes_human_resets_disable_and_agent_lifetime_reset_chains() {
        let first = Runtime::default();
        let second = Runtime::default();
        let config = config(json!({"thresholds":[2]}));
        assert!(first.observe(Some(&config), "probe", "{}").is_none());
        assert!(second.observe(Some(&config), "probe", "{}").is_none());
        assert!(first.observe(Some(&config), "other", "{}").is_none());
        assert!(first.observe(Some(&config), "probe", "{}").is_none());
        first.reset();
        assert!(first.observe(Some(&config), "probe", "{}").is_none());
        assert!(first.observe(None, "probe", "{}").is_none());
        assert!(first.observe(Some(&config), "probe", "{}").is_none());
        assert!(second.observe(Some(&config), "probe", "{}").is_some());
        assert!(Runtime::default()
            .observe(Some(&config), "probe", "{}")
            .is_none());
    }

    #[test]
    fn wildcard_metacharacters_are_literal_and_js_line_terminators_are_not_dot() {
        let config = config(json!({"include":["pro*"],"exclude":["pr.be","missing_*"]}));
        assert!(config.tracked("probe"));
        assert!(!config.tracked("other"));
        assert!(!wildcard("probe").unwrap().is_match("probe\n"));
        assert!(!wildcard("pro*").unwrap().is_match("pro\rbe"));
        assert!(!wildcard("pro*").unwrap().is_match("pro\u{2028}be"));
        assert!(wildcard("tool.[x](y)+?$^|\\{}")
            .unwrap()
            .is_match("tool.[x](y)+?$^|\\{}"));
    }

    #[test]
    fn full_identity_survives_bounded_utf16_previews_and_malformed_arguments() {
        let runtime = Runtime::default();
        let config = config(json!({"thresholds":[2,3],"argumentsPreviewChars":24}));
        let raw = json!({"body":"x".repeat(400)}).to_string();
        assert!(runtime.observe(Some(&config), "write", &raw).is_none());
        assert!(runtime.observe(Some(&config), "write", &raw).is_some());
        let detailed = runtime.observe(Some(&config), "write", &raw).unwrap();
        assert!(text(&detailed).contains("{\"body\":\"xxxxxxxxxxxxxxx… (+387 more chars)"));
        assert!(!text(&detailed).contains(&"x".repeat(400)));
        assert!(runtime
            .observe(Some(&config), "write", &raw.replace('x', "y"))
            .is_none());
        assert!(runtime.observe(Some(&config), "write", "{").is_none());
        assert!(runtime.observe(Some(&config), "write", "{").is_some());
        let invalid = runtime.observe(Some(&config), "write", "{").unwrap();
        assert!(text(&invalid).contains("- arguments: \"{\"\n"));
        assert_eq!(preview("😀ab", 2.0), "😀… (+2 more chars)");
        assert_eq!(preview("😀ab", 1.0), "… (+4 more chars)");
    }

    #[test]
    fn empty_model_arguments_match_the_canonical_empty_object() {
        let runtime = Runtime::default();
        let config = config(json!({"thresholds":[2]}));
        assert!(runtime.observe(Some(&config), "probe", "").is_none());
        assert!(runtime.observe(Some(&config), "probe", "{}").is_some());
    }
}
