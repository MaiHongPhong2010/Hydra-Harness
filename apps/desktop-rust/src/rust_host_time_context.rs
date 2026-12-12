//! Durable request clock projection and request-local browser-zone facts.

use chrono::{DateTime, Datelike, Offset, Timelike, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{env, io, sync::OnceLock};
use uuid::Uuid;

pub(crate) const NAMESPACE: &str = "time-context";
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Config {
    pub time_zone: Option<String>,
    pub refresh_interval_ms: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            time_zone: None,
            refresh_interval_ms: 600_000,
        }
    }
}
impl Config {
    pub fn defaults() -> Value {
        json!({"refreshIntervalMs":600000})
    }
    pub fn schema() -> Value {
        json!({"timeZone":{"type":"string"},"refreshIntervalMs":{"type":"number"}})
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        if !value.is_object() || value.get("timeZone") == Some(&Value::Null) {
            return Err(invalid("invalid time-context settings"));
        }
        let mut config: Self = serde_json::from_value(value.clone())
            .map_err(|_| invalid("invalid time-context settings"))?;
        if config.refresh_interval_ms > MAX_SAFE {
            return Err(invalid(
                "refreshIntervalMs must be a non-negative safe integer",
            ));
        }
        config.time_zone = config
            .time_zone
            .as_deref()
            .map(canonical_browser_zone)
            .transpose()?;
        Ok(config)
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Canonicalize admitted browser provenance before it becomes durable user input.
pub(crate) fn canonical_browser_zone(value: &str) -> io::Result<String> {
    crate::time_zones::parse(value)
        .map(|zone| zone.name().to_owned())
        .map_err(|error| invalid(error.to_string()))
}

/// Sample the current process-zone source for transports that attach fresh prompt provenance.
pub(crate) fn process_time_zone() -> io::Result<String> {
    let raw = match env::var("TZ") {
        Ok(value) if !value.is_empty() => value,
        Ok(_) | Err(env::VarError::NotPresent) => iana_time_zone::get_timezone()
            .map_err(|_| invalid("could not resolve the process time zone"))?,
        Err(env::VarError::NotUnicode(_)) => return Err(invalid("process TZ must be Unicode")),
    };
    canonical_browser_zone(&raw)
}
fn display_fallback() -> io::Result<String> {
    static ZONE: OnceLock<String> = OnceLock::new();
    if let Some(zone) = ZONE.get() {
        return Ok(zone.clone());
    }
    let zone = process_time_zone()?;
    let _ = ZONE.set(zone);
    Ok(ZONE
        .get()
        .expect("a successful display zone is cached")
        .clone())
}

#[derive(Clone, Default, Debug)]
pub(crate) struct State {
    pub last_message_time: Option<i64>,
    pub last_injection_time: Option<i64>,
    pub last_turn_injection_time: Option<i64>,
    pub browser_turn: Option<u64>,
    pub browser_time_zones: Vec<String>,
    step: Option<Step>,
}
#[derive(Clone, Debug)]
struct Step {
    turn: u64,
    number: u64,
    previous: Option<i64>,
    injected: bool,
    requested: bool,
}
impl State {
    #[cfg(test)]
    fn replay<'a>(events: impl IntoIterator<Item = &'a Value>) -> io::Result<Self> {
        let mut state = Self::default();
        for event in events {
            state.fold(event)?;
        }
        Ok(state)
    }
    pub fn fold(&mut self, event: &Value) -> io::Result<()> {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("turn/start") => {
                self.browser_turn = Some(
                    data["turn"]
                        .as_u64()
                        .ok_or_else(|| invalid("invalid time-context turn"))?,
                );
                self.browser_time_zones.clear();
                self.last_turn_injection_time = None;
                self.step = None;
            }
            Some("turn/end") => {
                self.last_turn_injection_time = None;
                self.step = None;
            }
            Some("step/start") => {
                let turn = data["turn"]
                    .as_u64()
                    .ok_or_else(|| invalid("invalid time-context step turn"))?;
                let number = data["step"]
                    .as_u64()
                    .ok_or_else(|| invalid("invalid time-context step number"))?;
                self.step = Some(Step {
                    turn,
                    number,
                    previous: if number == 1 {
                        self.last_message_time
                    } else {
                        self.last_turn_injection_time
                    },
                    injected: false,
                    requested: false,
                });
            }
            Some("llm/call-start") if data["purpose"] == "conversation" => {
                if let Some(step) = self.step.as_mut().filter(|step| {
                    data["turn"].as_u64() == Some(step.turn)
                        && data["step"].as_u64() == Some(step.number)
                }) {
                    step.requested = true;
                }
            }
            Some("user/message") => {
                let time = event_time(event)?;
                self.last_message_time = Some(time);
                if self.browser_turn.is_some() {
                    if let Some(zone) = reported_zone(data) {
                        if !self.browser_time_zones.iter().any(|saved| saved == zone) {
                            self.browser_time_zones.push(zone.to_owned());
                        }
                    }
                }
                if injection(data) {
                    self.last_injection_time = Some(time);
                    self.last_turn_injection_time = Some(time);
                    if let Some(step) = &mut self.step {
                        step.injected = true;
                    }
                }
            }
            Some("assistant/message" | "tool/result") => {
                self.last_message_time = Some(event_time(event)?)
            }
            _ => {}
        }
        Ok(())
    }
    pub fn injected(&self, turn: u64, number: u64) -> bool {
        self.step
            .as_ref()
            .is_some_and(|step| step.turn == turn && step.number == number && step.injected)
    }
}
fn event_time(event: &Value) -> io::Result<i64> {
    event["time"]
        .as_i64()
        .filter(|time| time.unsigned_abs() <= MAX_SAFE)
        .ok_or_else(|| invalid("invalid time-context event time"))
}
fn injection(message: &Value) -> bool {
    let source = &message["source"];
    source["kind"] == NAMESPACE || (source["kind"] == "plugin" && source["plugin"] == NAMESPACE)
}
fn reported_zone(message: &Value) -> Option<&str> {
    (message["source"]["kind"] == "user")
        .then(|| message["source"]["clientTimeZone"].as_str())
        .flatten()
}

#[derive(Debug, PartialEq)]
pub(crate) enum BrowserContext {
    Missing,
    Resolved(String),
    Mixed(Vec<String>),
}
pub(crate) fn browser_context(
    messages: &[Value],
    entered: &[String],
) -> io::Result<BrowserContext> {
    let mut zones = Vec::new();
    for raw in entered
        .iter()
        .map(String::as_str)
        .chain(messages.iter().filter_map(reported_zone))
    {
        let canonical = canonical_browser_zone(raw)?;
        if canonical != raw {
            return Err(invalid("browser time zone must already be canonical"));
        }
        if !zones.contains(&canonical) {
            zones.push(canonical);
        }
    }
    zones.sort();
    Ok(match zones.len() {
        0 => BrowserContext::Missing,
        1 => BrowserContext::Resolved(zones.remove(0)),
        _ => BrowserContext::Mixed(zones),
    })
}
fn browser_text(context: &BrowserContext) -> String {
    match context{
        BrowserContext::Missing=>"Browser time zone for this request: unavailable. Ask the user to clarify otherwise-unqualified dates and times.".into(),
        BrowserContext::Resolved(zone)=>format!("Browser time zone for this request: {zone}. Interpret otherwise-unqualified dates and times in this zone."),
        BrowserContext::Mixed(zones)=>format!("Browser time zone for this request: mixed {}. Ask the user to clarify otherwise-unqualified dates and times.",serde_json::to_string(zones).expect("zone strings serialize")),
    }
}
fn duration(milliseconds: i64) -> String {
    let mut seconds = milliseconds.max(0) as u64 / 1000;
    let days = seconds / 86400;
    seconds %= 86400;
    let hours = seconds / 3600;
    seconds %= 3600;
    let minutes = seconds / 60;
    seconds %= 60;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    parts.push(format!("{seconds}s"));
    parts.join(" ")
}

/// Match the durable timestamp's local numeric fields, long offset and canonical zone label.
pub(crate) fn format_timestamp(now_ms: i64, time_zone: &str) -> io::Result<String> {
    let zone = crate::time_zones::parse(time_zone).map_err(|error| invalid(error.to_string()))?;
    let local = DateTime::<Utc>::from_timestamp_millis(now_ms)
        .ok_or_else(|| invalid("clock sample is out of range"))?
        .with_timezone(&zone);
    let offset = local.offset().fix().local_minus_utc();
    let absolute = offset.unsigned_abs();
    let suffix = if absolute % 60 == 0 {
        String::new()
    } else {
        format!(":{:02}", absolute % 60)
    };
    Ok(format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}{suffix}[{}]",
        local.year(),
        local.month(),
        local.day(),
        local.hour(),
        local.minute(),
        local.second(),
        if offset < 0 { '-' } else { '+' },
        absolute / 3600,
        absolute / 60 % 60,
        zone.name()
    ))
}

/// Prepare one clock message from committed state; the caller appends it before the first request.
pub(crate) fn prepare(
    state: &State,
    proposed: &[Value],
    turn: u64,
    step: u64,
    now_ms: i64,
    config: &Config,
) -> io::Result<Option<Value>> {
    let current = state
        .step
        .as_ref()
        .filter(|current| current.turn == turn && current.number == step);
    if state.injected(turn, step) || current.is_some_and(|current| current.requested) {
        return Ok(None);
    }
    if config.refresh_interval_ms > 0
        && state.last_injection_time.is_some_and(|last| {
            now_ms >= last && ((now_ms - last) as u64) < config.refresh_interval_ms
        })
    {
        return Ok(None);
    }
    let previous = if let Some(current) = current {
        current.previous
    } else if step == 1 {
        state.last_message_time
    } else {
        state.last_turn_injection_time
    };
    let entered = if state.browser_turn == Some(turn) {
        state.browser_time_zones.as_slice()
    } else {
        &[]
    };
    let browser = browser_context(proposed, entered)?;
    let zone = match &browser {
        BrowserContext::Resolved(zone) => zone.clone(),
        _ => match &config.time_zone {
            Some(zone) => zone.clone(),
            None => display_fallback()?,
        },
    };
    let elapsed = previous.map_or_else(
        || "unavailable".into(),
        |previous| duration(now_ms.saturating_sub(previous)),
    );
    let baseline = if step == 1 {
        "model-visible message"
    } else {
        "step context"
    };
    let text=format!("Time sampled while preparing turn {turn}, step {step}: {}\n{}\nElapsed since the preceding {baseline}: {elapsed}.",format_timestamp(now_ms,&zone)?,browser_text(&browser));
    Ok(Some(
        json!({"id":Uuid::new_v4().to_string(),"role":"user","content":[{"type":"text","text":format!("<system-reminder>\n{text}\n</system-reminder>")}],"source":{"kind":NAMESPACE,"form":"snapshot","sections":[{"name":NAMESPACE,"text":text}]}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(interval: u64) -> Config {
        Config::parse(&json!({"timeZone":"UTC","refreshIntervalMs":interval})).unwrap()
    }
    fn event(kind: &str, time: i64, data: Value) -> Value {
        json!({"type":kind,"time":time,"data":data})
    }
    fn user(zone: Option<&str>) -> Value {
        let mut message = json!({"source":{"kind":"user"},"role":"user","content":[{"type":"text","text":"Prompt"}]});
        if let Some(zone) = zone {
            message["source"]["clientTimeZone"] = json!(zone);
        }
        message
    }
    fn text(message: &Value) -> &str {
        message["source"]["sections"][0]["text"].as_str().unwrap()
    }
    #[test]
    fn configuration_defaults_are_pinned_and_invalid_optional_values_reject() {
        assert_eq!(
            Config::parse(&Config::defaults())
                .unwrap()
                .refresh_interval_ms,
            600000
        );
        assert_eq!(
            canonical_browser_zone("Asia/Saigon").unwrap(),
            "Asia/Ho_Chi_Minh"
        );
        for value in [
            json!([]),
            json!({"timeZone":null}),
            json!({"timeZone":"bad"}),
            json!({"refreshIntervalMs":-1}),
            json!({"refreshIntervalMs":1.5}),
            json!({"refreshIntervalMs":9007199254740992u64}),
            json!({"unknown":1}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
    }
    #[test]
    fn a_committed_prompt_does_not_replace_the_first_step_baseline() {
        let mut state = State::replay([
            &event("assistant/message", 1000, json!({})),
            &event("turn/start", 2000, json!({"turn":2})),
            &json!({"type":"step/start","seq":12,"data":{"turn":2,"step":1}}),
            &event("user/message", 2500, user(Some("Asia/Ho_Chi_Minh"))),
        ])
        .unwrap();
        let message = prepare(&state, &[], 2, 1, 4000, &config(0))
            .unwrap()
            .unwrap();
        assert!(text(&message).ends_with("Elapsed since the preceding model-visible message: 3s."));
        assert!(text(&message).contains("1970-01-01T08:00:04+08:00[Asia/Ho_Chi_Minh]"));
        assert!(message["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("<system-reminder>\nTime sampled"));
        assert_eq!(message["source"]["kind"], "time-context");
        assert_eq!(message["source"]["form"], "snapshot");
        state.fold(&event("user/message", 4000, message)).unwrap();
        assert!(state.injected(2, 1));
        assert!(prepare(&state, &[], 2, 1, 5000, &config(0))
            .unwrap()
            .is_none());
    }
    #[test]
    fn every_later_step_uses_the_turn_clock_and_mixed_facts_stay_distinct() {
        let mut state = State::default();
        state
            .fold(&event("turn/start", 0, json!({"turn":1})))
            .unwrap();
        state
            .fold(&event("step/start", 0, json!({"turn":1,"step":1})))
            .unwrap();
        state
            .fold(&event("user/message", 0, user(Some("America/New_York"))))
            .unwrap();
        let message = prepare(&state, &[], 1, 1, 1000, &config(0))
            .unwrap()
            .unwrap();
        state.fold(&event("user/message", 1000, message)).unwrap();
        state.fold(&event("tool/result", 1100, json!({}))).unwrap();
        state
            .fold(&event("step/start", 1200, json!({"turn":1,"step":2})))
            .unwrap();
        state
            .fold(&event("user/message", 1300, user(Some("UTC"))))
            .unwrap();
        let message = prepare(&state, &[], 1, 2, 65000, &config(0))
            .unwrap()
            .unwrap();
        assert!(text(&message).contains("mixed [\"America/New_York\",\"UTC\"]. Ask the user"));
        assert!(text(&message).contains("+00:00[UTC]"));
        assert!(text(&message).ends_with("Elapsed since the preceding step context: 1m 4s."));
        state
            .fold(&event("turn/end", 66000, json!({"turn":1})))
            .unwrap();
        state
            .fold(&event("turn/start", 67000, json!({"turn":2})))
            .unwrap();
        assert!(state.browser_time_zones.is_empty());
        assert_eq!(state.last_turn_injection_time, None);
    }
    #[test]
    fn fallback_only_displays_and_legacy_clock_sources_enforce_interval_and_rollback() {
        let mut state = State::replay([
            &event(
                "user/message",
                1000000,
                json!({"source":{"kind":"plugin","plugin":"time-context"}}),
            ),
            &event("turn/start", 1000001, json!({"turn":2})),
            &event("step/start", 1000001, json!({"turn":2,"step":1})),
            &event("user/message", 1000002, user(None)),
        ])
        .unwrap();
        assert!(prepare(&state, &[], 2, 1, 1000003, &config(600000))
            .unwrap()
            .is_none());
        let message = prepare(&state, &[], 2, 1, 999000, &config(600000))
            .unwrap()
            .unwrap();
        assert!(text(&message).contains("unavailable. Ask the user to clarify"));
        assert!(text(&message).contains("+00:00[UTC]"));
        assert!(text(&message).ends_with("model-visible message: 0s."));
        state
            .fold(&event(
                "llm/call-start",
                1100000,
                json!({"purpose":"conversation","turn":2,"step":1}),
            ))
            .unwrap();
        assert!(prepare(&state, &[], 2, 1, 2000000, &config(0))
            .unwrap()
            .is_none());
    }
    #[test]
    fn request_zone_validation_and_dst_offsets_match_durable_format() {
        assert_eq!(
            browser_context(&[user(Some("UTC")), user(Some("UTC"))], &[]).unwrap(),
            BrowserContext::Resolved("UTC".into())
        );
        assert!(browser_context(&[user(Some("US/Eastern"))], &[]).is_err());
        assert_eq!(
            format_timestamp(1772953800000, "America/New_York").unwrap(),
            "2026-03-08T03:10:00-04:00[America/New_York]"
        );
        assert_eq!(duration(90061000), "1d 1h 1m 1s");
        assert_eq!(duration(-1000), "0s");
        let message = prepare(&State::default(), &[user(Some("UTC"))], 1, 1, 0, &config(0))
            .unwrap()
            .unwrap();
        assert!(text(&message).ends_with("model-visible message: unavailable."));
    }
}
