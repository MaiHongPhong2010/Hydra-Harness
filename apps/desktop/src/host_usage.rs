//! Disjoint provider token counts and replayed per-step usage projections.

use chrono::{Datelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io};

use super::session_log::{invalid, MAX_SAFE_INTEGER};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

impl Usage {
    pub fn deepseek(value: &Value) -> io::Result<Option<Self>> {
        if value.is_null() {
            return Ok(None);
        }
        if !value.is_object() {
            return Err(invalid("DeepSeek usage must be an object"));
        }
        let details = &value["prompt_tokens_details"];
        if !details.is_null() && !details.is_object() {
            return Err(invalid("DeepSeek usage details must be an object"));
        }
        let read = number(
            details
                .get("cached_tokens")
                .filter(|value| !value.is_null())
                .or_else(|| value.get("prompt_cache_hit_tokens")),
        )?;
        let input = number(value.get("prompt_tokens"))?
            .ok_or_else(|| invalid("DeepSeek usage requires prompt tokens"))?;
        let output = number(value.get("completion_tokens"))?
            .ok_or_else(|| invalid("DeepSeek usage requires completion tokens"))?;
        if !value["completion_tokens_details"].is_null()
            && !value["completion_tokens_details"].is_object()
        {
            return Err(invalid("DeepSeek completion details must be an object"));
        }
        let reasoning = number(value["completion_tokens_details"].get("reasoning_tokens"))?;
        let usage = Self {
            input_tokens: input
                .checked_sub(read.unwrap_or(0))
                .ok_or_else(|| invalid("DeepSeek cache reads exceed prompt tokens"))?,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: None,
            reasoning_tokens: reasoning,
        };
        usage.total()?;
        Ok(Some(usage))
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        if ["cacheReadTokens", "cacheWriteTokens", "reasoningTokens"]
            .into_iter()
            .any(|key| value.get(key).is_some_and(Value::is_null))
        {
            return Err(invalid("optional token usage counts cannot be null"));
        }
        let usage: Self = serde_json::from_value(value.clone())?;
        usage.total()?;
        if usage.reasoning_tokens.is_some_and(|n| n > MAX_SAFE_INTEGER) {
            return Err(invalid("reasoning token count exceeds a safe integer"));
        }
        Ok(usage)
    }

    pub fn prompt(&self) -> io::Result<u64> {
        sum([
            self.input_tokens,
            self.cache_read_tokens.unwrap_or(0),
            self.cache_write_tokens.unwrap_or(0),
        ])
    }
    pub fn total(&self) -> io::Result<u64> {
        sum([self.prompt()?, self.output_tokens])
    }

    /// OpenAI-compatible totals include cache reads and writes in their input count.
    pub fn openai(value: &Value, responses: bool) -> io::Result<Option<Self>> {
        if value.is_null() {
            return Ok(None);
        }
        if !value.is_object() {
            return Err(invalid("model token usage must be an object"));
        }
        for key in [
            if responses {
                "input_tokens_details"
            } else {
                "prompt_tokens_details"
            },
            if responses {
                "output_tokens_details"
            } else {
                "completion_tokens_details"
            },
        ] {
            if !value[key].is_null() && !value[key].is_object() {
                return Err(invalid("model token usage details must be an object"));
            }
        }
        let details = &value[if responses {
            "input_tokens_details"
        } else {
            "prompt_tokens_details"
        }];
        let read = number(
            details
                .get("cached_tokens")
                .filter(|value| !value.is_null())
                .or_else(|| value.get("prompt_cache_hit_tokens")),
        )?
        .unwrap_or(0);
        let write = number(details.get("cache_write_tokens"))?.unwrap_or(0);
        let input = number(value.get(if responses {
            "input_tokens"
        } else {
            "prompt_tokens"
        }))?
        .unwrap_or(0);
        let output = number(value.get(if responses {
            "output_tokens"
        } else {
            "completion_tokens"
        }))?
        .unwrap_or(0);
        let reasoning = number(
            value[if responses {
                "output_tokens_details"
            } else {
                "completion_tokens_details"
            }]
            .get("reasoning_tokens"),
        )?;
        let usage = Self {
            input_tokens: input.saturating_sub(sum([read, write])?),
            output_tokens: output,
            cache_read_tokens: nonzero(read),
            cache_write_tokens: nonzero(write),
            reasoning_tokens: reasoning.and_then(nonzero),
        };
        usage.total()?;
        Ok(Some(usage))
    }

    /// Anthropic delta counters replace only supplied fields; start counters survive omission.
    pub fn anthropic(previous: Option<&Self>, value: &Value) -> io::Result<Option<Self>> {
        if value.is_null() {
            return Ok(previous.cloned());
        }
        if !value.is_object() {
            return Err(invalid("model token usage must be an object"));
        }
        let mut usage = previous.cloned().unwrap_or_default();
        if let Some(n) = number(value.get("input_tokens"))? {
            usage.input_tokens = n;
        }
        if let Some(n) = number(value.get("output_tokens"))? {
            usage.output_tokens = n;
        }
        if let Some(n) = number(value.get("cache_read_input_tokens"))? {
            usage.cache_read_tokens = nonzero(n);
        }
        if let Some(n) = number(value.get("cache_creation_input_tokens"))? {
            usage.cache_write_tokens = nonzero(n);
        }
        if let Some(n) = number(value["output_tokens_details"].get("thinking_tokens"))? {
            usage.reasoning_tokens = nonzero(n);
        }
        usage.total()?;
        Ok(Some(usage))
    }
}

fn nonzero(value: u64) -> Option<u64> {
    (value > 0).then_some(value)
}

pub(super) fn number(value: Option<&Value>) -> io::Result<Option<u64>> {
    match value.filter(|value| !value.is_null()) {
        None => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|n| {
                n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n <= MAX_SAFE_INTEGER as f64
            })
            .map(|n| Some(n as u64))
            .ok_or_else(|| invalid("token count must be a non-negative safe integer")),
    }
}

fn sum(values: impl IntoIterator<Item = u64>) -> io::Result<u64> {
    values.into_iter().try_fold(0_u64, |total, n| {
        total
            .checked_add(n)
            .filter(|n| *n <= MAX_SAFE_INTEGER)
            .ok_or_else(|| invalid("token total exceeds a safe integer"))
    })
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Buckets {
    uncached_input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
}
impl From<&Usage> for Buckets {
    fn from(usage: &Usage) -> Self {
        Self {
            uncached_input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: usage.cache_write_tokens.unwrap_or(0),
        }
    }
}
impl Buckets {
    fn replace(&mut self, old: &Self, next: &Self) -> io::Result<()> {
        let update = |total: u64, old: u64, next: u64| {
            total
                .checked_sub(old)
                .and_then(|n| n.checked_add(next))
                .filter(|n| *n <= MAX_SAFE_INTEGER)
                .ok_or_else(|| invalid("invalid accumulated token usage"))
        };
        self.uncached_input_tokens = update(
            self.uncached_input_tokens,
            old.uncached_input_tokens,
            next.uncached_input_tokens,
        )?;
        self.output_tokens = update(self.output_tokens, old.output_tokens, next.output_tokens)?;
        self.cache_read_tokens = update(
            self.cache_read_tokens,
            old.cache_read_tokens,
            next.cache_read_tokens,
        )?;
        self.cache_write_tokens = update(
            self.cache_write_tokens,
            old.cache_write_tokens,
            next.cache_write_tokens,
        )?;
        Ok(())
    }
    fn nonempty(&self) -> bool {
        self.uncached_input_tokens > 0
            || self.output_tokens > 0
            || self.cache_read_tokens > 0
            || self.cache_write_tokens > 0
    }
}

#[derive(Clone)]
pub(super) struct Ledger {
    totals: Buckets,
    route: Option<(String, String)>,
    models: BTreeMap<(String, String), Buckets>,
    last: Option<(u64, u64, Buckets)>,
    model_last: Option<(u64, u64, (String, String), Buckets)>,
    daily: BTreeMap<(String, String, String), Buckets>,
    daily_last: Option<(u64, u64, (String, String, String), Buckets)>,
    daily_zone: Option<Tz>,
}
impl Default for Ledger {
    fn default() -> Self {
        Self {
            totals: Buckets::default(),
            route: None,
            models: BTreeMap::new(),
            last: None,
            model_last: None,
            daily: BTreeMap::new(),
            daily_last: None,
            daily_zone: super::time_context::process_time_zone()
                .ok()
                .and_then(|zone| zone.parse().ok()),
        }
    }
}
impl Ledger {
    pub fn replay(events: &[Value]) -> io::Result<Self> {
        let mut ledger = Self::default();
        for event in events {
            ledger.fold(event)?;
        }
        Ok(ledger)
    }
    pub fn fold(&mut self, event: &Value) -> io::Result<()> {
        match event["type"].as_str() {
            Some("session/version" | "session/version-selected") => {
                self.last = None;
                self.model_last = None;
                self.daily_last = None;
            }
            Some("request/header") => {
                let config = &event["data"]["header"]["config"];
                self.route = Some((
                    config["provider"]
                        .as_str()
                        .ok_or_else(|| invalid("token usage route has no provider"))?
                        .into(),
                    config["model"]
                        .as_str()
                        .ok_or_else(|| invalid("token usage route has no model"))?
                        .into(),
                ));
            }
            _ => {}
        }
        let Some((turn, step, usage)) = sample(event)? else {
            return Ok(());
        };
        let next = Buckets::from(&usage);
        let previous = self
            .last
            .as_ref()
            .filter(|(t, s, _)| *t == turn && *s == step)
            .map(|(_, _, b)| b.clone())
            .unwrap_or_default();
        self.totals.replace(&previous, &next)?;
        self.last = Some((turn, step, next.clone()));
        if let Some((_, _, key, old)) = self
            .daily_last
            .as_ref()
            .filter(|(t, s, _, _)| *t == turn && *s == step)
        {
            self.daily
                .get_mut(key)
                .ok_or_else(|| invalid("token usage daily total is missing"))?
                .replace(old, &Buckets::default())?;
        }
        self.daily_last = None;
        if let Some((day, (provider, model))) =
            usage_day(event, self.daily_zone).zip(self.route.as_ref())
        {
            let key = (day, provider.clone(), model.clone());
            self.daily
                .entry(key.clone())
                .or_default()
                .replace(&Buckets::default(), &next)?;
            self.daily_last = Some((turn, step, key, next.clone()));
        }
        if let Some(route) = &self.route {
            if let Some((_, _, key, old)) = self
                .model_last
                .as_ref()
                .filter(|(t, s, _, _)| *t == turn && *s == step)
            {
                self.models
                    .get_mut(key)
                    .ok_or_else(|| invalid("token usage model total is missing"))?
                    .replace(old, &Buckets::default())?;
            }
            self.models
                .entry(route.clone())
                .or_default()
                .replace(&Buckets::default(), &next)?;
            self.model_last = Some((turn, step, route.clone(), next));
        }
        Ok(())
    }
    pub fn projections(&self) -> Value {
        let models: Vec<_> = self
            .models
            .iter()
            .filter(|(_, b)| b.nonempty())
            .map(|((provider, model), b)| {
                let mut value = serde_json::to_value(b).unwrap();
                value["provider"] = json!(provider);
                value["model"] = json!(model);
                value
            })
            .collect();
        let daily: Vec<_> = self
            .daily
            .iter()
            .filter(|(_, b)| b.nonempty())
            .map(|((day, provider, model), b)| {
                json!({"day":day,"provider":provider,"model":model,
                    "inputTokens":b.uncached_input_tokens+b.cache_read_tokens+b.cache_write_tokens,
                    "outputTokens":b.output_tokens})
            })
            .collect();
        json!({"tokenUsage":self.totals,"modelTokenUsage":models,"dailyTokenUsage":daily})
    }
}

/// Resolve a valid sample timestamp in the Host process zone used by this ledger.
fn usage_day(event: &Value, zone: Option<Tz>) -> Option<String> {
    let milliseconds = number(event.get("time")).ok()??;
    let date = chrono::DateTime::<Utc>::from_timestamp_millis(i64::try_from(milliseconds).ok()?)?
        .with_timezone(&zone?);
    (0..=9999)
        .contains(&date.year())
        .then(|| date.format("%Y-%m-%d").to_string())
}

pub(super) fn sample(event: &Value) -> io::Result<Option<(u64, u64, Usage)>> {
    let data = &event["data"];
    let usage = match event["type"].as_str() {
        Some("assistant/chunk") if data["chunk"]["type"] == "usage" => {
            Some(&data["chunk"]["usage"])
        }
        Some("assistant/message") => data.get("usage"),
        _ => None,
    };
    usage
        .map(|usage| {
            Ok((
                number(data.get("turn"))?.ok_or_else(|| invalid("token usage has no turn"))?,
                number(data.get("step"))?.ok_or_else(|| invalid("token usage has no step"))?,
                Usage::parse(usage)?,
            ))
        })
        .transpose()
}

#[cfg(test)]
mod daily_tests {
    use super::*;

    fn header(model: &str) -> Value {
        json!({"type":"request/header","data":{"header":{"config":{"provider":"fixture","model":model}}}})
    }

    fn sample_at(time: Value, turn: u64, input: u64, output: u64) -> Value {
        json!({"type":"assistant/chunk","time":time,"data":{"turn":turn,"step":0,
            "chunk":{"type":"usage","usage":{"inputTokens":input,"outputTokens":output,
                "cacheReadTokens":5,"cacheWriteTokens":3,"reasoningTokens":2}}}})
    }

    fn milliseconds(time: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(time)
            .unwrap()
            .timestamp_millis()
    }

    fn ledger() -> Ledger {
        Ledger {
            daily_zone: Some(chrono_tz::Asia::Ho_Chi_Minh),
            ..Ledger::default()
        }
    }

    #[test]
    fn samples_replace_their_day_and_route_after_midnight() {
        let mut usage = ledger();
        usage.fold(&header("first")).unwrap();
        usage
            .fold(&sample_at(
                json!(milliseconds("2026-12-14T16:59:00Z")),
                0,
                10,
                2,
            ))
            .unwrap();
        assert_eq!(
            usage.projections()["dailyTokenUsage"][0]["day"],
            "2026-12-14"
        );
        usage.fold(&header("second")).unwrap();
        let final_sample = sample_at(json!(milliseconds("2026-12-14T17:01:00Z")), 0, 20, 4);
        usage.fold(&final_sample).unwrap();
        usage.fold(&final_sample).unwrap();
        assert_eq!(
            usage.projections()["dailyTokenUsage"],
            json!([{"day":"2026-12-15","provider":"fixture","model":"second","inputTokens":28,"outputTokens":4}])
        );
        assert_eq!(usage.projections()["tokenUsage"]["uncachedInputTokens"], 20);
        assert_eq!(
            usage.projections()["modelTokenUsage"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn invalid_final_timestamp_keeps_totals_and_removes_dated_sample() {
        let mut usage = ledger();
        usage.fold(&header("first")).unwrap();
        usage
            .fold(&sample_at(
                json!(milliseconds("2026-12-14T17:01:00Z")),
                0,
                10,
                2,
            ))
            .unwrap();
        usage.fold(&sample_at(Value::Null, 0, 20, 4)).unwrap();
        assert_eq!(usage.projections()["dailyTokenUsage"], json!([]));
        assert_eq!(usage.projections()["tokenUsage"]["uncachedInputTokens"], 20);
        for time in [
            json!(-1),
            json!(0.5),
            json!("yesterday"),
            json!(MAX_SAFE_INTEGER),
        ] {
            assert!(usage_day(&json!({"time":time}), usage.daily_zone).is_none());
        }
        assert!(usage_day(&json!({"time":0}), None).is_none());
    }

    #[test]
    fn version_boundaries_and_new_steps_preserve_both_days() {
        let mut usage = ledger();
        usage.fold(&header("first")).unwrap();
        let first = sample_at(json!(milliseconds("2026-12-13T17:01:00Z")), 0, 10, 2);
        let second = sample_at(json!(milliseconds("2026-12-14T17:01:00Z")), 0, 20, 4);
        usage.fold(&first).unwrap();
        usage.fold(&json!({"type":"session/version"})).unwrap();
        usage.fold(&second).unwrap();
        let days = usage.projections()["dailyTokenUsage"].clone();
        assert_eq!(days.as_array().unwrap().len(), 2);
        assert_eq!(days[0]["inputTokens"], 18);
        assert_eq!(days[1]["inputTokens"], 28);
        assert_eq!(usage.projections()["tokenUsage"]["uncachedInputTokens"], 30);
        let mut replay = ledger();
        for event in [
            &header("first"),
            &first,
            &json!({"type":"session/version"}),
            &second,
        ] {
            replay.fold(event).unwrap();
        }
        assert_eq!(replay.projections(), usage.projections());
    }
}
