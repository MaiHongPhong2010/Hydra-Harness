//! Select the blocking or timed question tool for one compiled consumer scope.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io;

pub(super) const NAMESPACE: &str = "tool-ask-user";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode {
    Legacy,
    Timed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Config {
    pub mode: Mode,
    pub timeout: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::Legacy,
            timeout: 120,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        let value = Self::default();
        json!({"mode":value.mode,"timeout":value.timeout})
    }

    pub fn schema() -> Value {
        json!({
            "mode":{"type":"union","list":[{"type":"const","value":"legacy"},{"type":"const","value":"timed"}]},
            "timeout":{"type":"union","list":[{"type":"const","value":-1},{"type":"number","min":1,"max":2147483,"step":1}]}
        })
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("tool-ask-user settings must be an object"))?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "mode" | "timeout"))
        {
            return Err(invalid("unknown tool-ask-user settings field"));
        }
        let mut config = Self::default();
        if let Some(mode) = fields.get("mode") {
            config.mode = match mode.as_str() {
                Some("legacy") => Mode::Legacy,
                Some("timed") => Mode::Timed,
                _ => return Err(invalid("tool-ask-user mode must be legacy or timed")),
            };
        }
        if let Some(value) = fields.get("timeout") {
            config.timeout = value.as_f64().filter(|value| value.fract() == 0.0 && (*value == -1.0 || (1.0..=2_147_483.0).contains(value)))
                .map(|value| value as i64).ok_or_else(|| invalid("tool-ask-user timeout must be -1 or an integer from 1 through 2147483 seconds"))?;
        }
        Ok(config)
    }

    pub fn resolve(value: &Value) -> io::Result<Value> {
        let value = Self::parse(value)?;
        Ok(json!({"mode":value.mode,"timeout":value.timeout}))
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_is_default_and_timed_timeout_preserves_explicit_indefinite_wait() {
        assert_eq!(
            Config::parse(&json!({})).unwrap(),
            Config {
                mode: Mode::Legacy,
                timeout: 120
            }
        );
        for timeout in [-1, 1, 120, 2_147_483] {
            assert_eq!(
                Config::parse(&json!({"mode":"timed","timeout":timeout})).unwrap(),
                Config {
                    mode: Mode::Timed,
                    timeout
                }
            );
        }
        assert_eq!(
            Config::resolve(&json!({"mode":"timed","timeout":1.0})).unwrap(),
            json!({"mode":"timed","timeout":1})
        );
    }

    #[test]
    fn consumer_settings_reject_unknown_modes_and_unrepresentable_timeouts() {
        for value in [
            json!({"mode":"background"}),
            json!({"timeout":0}),
            json!({"timeout":-2}),
            json!({"timeout":1.5}),
            json!({"timeout":2147484}),
            json!({"timeout":"120"}),
            json!({"extra":true}),
        ] {
            assert!(Config::parse(&value).is_err());
        }
    }
}
