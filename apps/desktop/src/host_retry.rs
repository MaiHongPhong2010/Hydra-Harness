//! Provider-owned retry policy and the cancellable failed-request extension.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{watch, OwnedRwLockReadGuard, RwLock};

const MAX_TIMER: f64 = 2_147_483_647.0;
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone)]
pub(super) struct Policy {
    mode: Mode,
    backoff: Backoff,
}
#[derive(Clone)]
enum Mode {
    Normal { max: u64, codes: Vec<String> },
    Always,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct Backoff {
    initial_delay_ms: f64,
    max_delay_ms: f64,
    jitter_ratio: f64,
}
impl Default for Backoff {
    fn default() -> Self {
        Self {
            initial_delay_ms: 500.0,
            max_delay_ms: 10000.0,
            jitter_ratio: 0.1,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    mode: String,
    max_retries: Option<Value>,
    retryable_codes: Option<Value>,
    backoff: Option<Backoff>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            mode: Mode::Normal {
                max: 5,
                codes: [
                    "EMPTY_RESPONSE",
                    "RATE_LIMIT",
                    "SERVER",
                    "TIMEOUT",
                    "TRANSPORT",
                ]
                .map(str::to_owned)
                .to_vec(),
            },
            backoff: Backoff::default(),
        }
    }
}

impl Policy {
    pub fn delegates_first(&self) -> bool {
        matches!(self.mode, Mode::Always)
    }
    pub fn parse(value: Option<&Value>) -> Result<Self, &'static str> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let config: Config =
            serde_json::from_value(value.clone()).map_err(|_| "invalid retryPolicy fields")?;
        if value.get("backoff").is_some_and(Value::is_null)
            || (config.mode == "normal"
                && ["maxRetries", "retryableCodes"]
                    .into_iter()
                    .any(|field| value.get(field).is_some_and(Value::is_null)))
        {
            return Err("retryPolicy fields cannot be null");
        }
        let backoff = config.backoff.unwrap_or_default();
        if [backoff.initial_delay_ms, backoff.max_delay_ms]
            .into_iter()
            .any(|n| !n.is_finite() || n <= 0.0 || n > MAX_TIMER)
            || backoff.initial_delay_ms > backoff.max_delay_ms
            || !backoff.jitter_ratio.is_finite()
            || !(0.0..=1.0).contains(&backoff.jitter_ratio)
        {
            return Err("invalid retryPolicy backoff interval or jitter");
        }
        let mode = match config.mode.as_str() {
            "normal" => {
                let max = match config.max_retries {
                    Some(value) => value
                        .as_f64()
                        .filter(|n| {
                            n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= MAX_SAFE as f64
                        })
                        .map(|n| n as u64)
                        .ok_or("maxRetries must be a non-negative safe integer")?,
                    None => 5,
                };
                let codes = match config.retryable_codes {
                    Some(value) => serde_json::from_value::<Vec<String>>(value)
                        .map_err(|_| "retryableCodes must be a string list")?,
                    None => match Self::default().mode {
                        Mode::Normal { codes, .. } => codes,
                        _ => unreachable!(),
                    },
                };
                let mut seen = HashSet::new();
                if codes.is_empty()
                    || codes
                        .iter()
                        .any(|code| code.is_empty() || !seen.insert(code))
                {
                    return Err("retryableCodes must be non-empty, unique strings");
                }
                Mode::Normal { max, codes }
            }
            "always" => Mode::Always,
            _ => return Err("retryPolicy mode must be normal or always"),
        };
        Ok(Self { mode, backoff })
    }

    pub fn schema() -> Value {
        let number = json!({"type":"number","min":0,"max":MAX_TIMER});
        json!({"type":"object","dict":{
            "mode":{"type":"union","list":[{"type":"const","value":"normal"},{"type":"const","value":"always"}]},
            "maxRetries":{"type":"number","min":0,"max":MAX_SAFE,"step":1},"retryableCodes":{"type":"array","inner":{"type":"string"}},
            "backoff":{"type":"object","dict":{"initialDelayMs":number,"maxDelayMs":number,"jitterRatio":{"type":"number","min":0,"max":1}}}
        }})
    }

    fn key(&self) -> String {
        let number = |n| dragonbox_ecma::Buffer::new().format_finite(n).to_owned();
        let backoff = format!(
            "{},{},{}",
            number(self.backoff.initial_delay_ms),
            number(self.backoff.max_delay_ms),
            number(self.backoff.jitter_ratio)
        );
        match &self.mode {
            Mode::Normal { max, codes } => {
                let mut codes = codes.clone();
                codes.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
                format!(
                    "[\"normal\",{},{},{}]",
                    max,
                    serde_json::to_string(&codes).unwrap(),
                    backoff
                )
            }
            Mode::Always => format!("[\"always\",{backoff}]"),
        }
    }

    fn delay(&self, retry: u64, failure: &Value) -> Option<f64> {
        if let Mode::Normal { codes, .. } = &self.mode {
            if !codes.iter().any(|code| failure["code"] == *code) {
                return None;
            }
        }
        if let Some(delay) = failure["providerRetryAfterMs"]
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0)
        {
            if delay <= self.backoff.max_delay_ms {
                return Some(delay);
            }
            if matches!(self.mode, Mode::Normal { .. }) {
                return None;
            }
        }
        let exponential = (self.backoff.initial_delay_ms
            * 2.0_f64.powi((retry - 1).min(1024) as i32))
        .min(self.backoff.max_delay_ms);
        let bits = (uuid::Uuid::new_v4().as_u128() as u64) & ((1u64 << 53) - 1);
        let sample = bits as f64 / (1u64 << 53) as f64;
        Some(
            (exponential
                * (1.0 - self.backoff.jitter_ratio + 2.0 * self.backoff.jitter_ratio * sample))
                .min(self.backoff.max_delay_ms),
        )
    }
}

impl<'de> Deserialize<'de> for Policy {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::parse(Some(&value)).map_err(serde::de::Error::custom)
    }
}

/// Loaded retries must retain their open request, provider and scheduling identity.
pub(super) fn validate(history: &[Value], event: &Value) -> std::io::Result<()> {
    let kind = event["type"].as_str().unwrap_or("");
    if !matches!(kind, "llm/retry" | "llm/retry-started") {
        return Ok(());
    }
    let data = &event["data"];
    let nonempty = |value: &Value| value.as_str().is_some_and(|value| !value.is_empty());
    let safe = |value: &Value| value.as_u64().is_some_and(|n| n <= MAX_SAFE);
    let invalid = || super::session_log::invalid("invalid durable model retry event");
    let same_step = |prior: &&Value| {
        prior["data"]["turn"] == data["turn"] && prior["data"]["step"] == data["step"]
    };
    let turn = history
        .iter()
        .rfind(|prior| matches!(prior["type"].as_str(), Some("turn/start" | "turn/end")));
    let step = history
        .iter()
        .rfind(|prior| matches!(prior["type"].as_str(), Some("step/start" | "step/end")));
    if !nonempty(&data["retryId"])
        || !safe(&data["retry"])
        || data["retry"] == 0
        || !safe(&data["turn"])
        || !safe(&data["step"])
        || !turn.is_some_and(|prior| {
            prior["type"] == "turn/start" && prior["data"]["turn"] == data["turn"]
        })
        || !step.is_some_and(|prior| prior["type"] == "step/start" && same_step(&prior))
    {
        return Err(invalid());
    }
    if kind == "llm/retry-started" {
        let scheduled = history.iter().rfind(|prior| {
            prior["type"] == "llm/retry"
                && prior["data"]["retryId"] == data["retryId"]
                && prior["data"]["retry"] == data["retry"]
        });
        if !scheduled.is_some_and(|prior| same_step(&prior))
            || history.iter().any(|prior| {
                prior["type"] == kind
                    && prior["data"]["retryId"] == data["retryId"]
                    && prior["data"]["retry"] == data["retry"]
            })
        {
            return Err(invalid());
        }
        return Ok(());
    }
    let failure = &data["failure"];
    if !nonempty(&data["provider"])
        || !nonempty(&data["policyKey"])
        || !nonempty(&failure["code"])
        || !nonempty(&failure["message"])
        || !data["delayMs"]
            .as_f64()
            .is_some_and(|delay| delay.is_finite() && (0.0..=MAX_TIMER).contains(&delay))
        || failure
            .get("status")
            .is_some_and(|value| !value.as_u64().is_some_and(|n| (100..=599).contains(&n)))
        || failure
            .get("providerRetryAfterMs")
            .is_some_and(|value| !value.as_f64().is_some_and(|n| n.is_finite() && n > 0.0))
        || failure
            .get("requestId")
            .is_some_and(|value| !nonempty(value))
    {
        return Err(invalid());
    }
    match data["mode"].as_str() {
        Some("normal")
            if safe(&data["maxRetries"])
                && data["maxRetries"].as_u64().unwrap() >= data["retry"].as_u64().unwrap() => {}
        Some("always") if data.get("maxRetries").is_none() => {}
        _ => return Err(invalid()),
    }
    let header = history
        .iter()
        .rfind(|prior| prior["type"] == "request/header");
    if !header
        .is_some_and(|header| header["data"]["header"]["config"]["provider"] == data["provider"])
    {
        return Err(invalid());
    }
    let prior = history.iter().rfind(|prior| {
        prior["type"] == "llm/retry"
            && same_step(prior)
            && prior["data"]["provider"] == data["provider"]
            && prior["data"]["policyKey"] == data["policyKey"]
    });
    match prior {
        Some(prior)
            if prior["data"]["retry"]
                .as_u64()
                .and_then(|n| n.checked_add(1))
                == data["retry"].as_u64()
                && prior["data"]["retryId"] == data["retryId"] => {}
        None if data["retry"] == 1
            && !history.iter().any(|prior| {
                matches!(
                    prior["type"].as_str(),
                    Some("llm/retry" | "llm/retry-started")
                ) && prior["data"]["retryId"] == data["retryId"]
            }) => {}
        _ => return Err(invalid()),
    }
    Ok(())
}

/// Counters are scoped to one open step and the complete serving provider policy.
#[derive(Default)]
pub(super) struct Chains {
    entries: BTreeMap<(String, String), (String, u64)>,
}

pub(super) struct Schedule {
    pub data: Value,
    pub delay: Duration,
}

impl Chains {
    pub fn key_index(&self, provider: &str, count: usize) -> usize {
        self.entries
            .get(&(provider.to_owned(), format!("api-key-fallback:{count}")))
            .map_or(0, |(_, retry)| {
                (*retry as usize).min(count.saturating_sub(1))
            })
    }

    pub fn schedule(
        &mut self,
        provider: &str,
        policy: Option<&Policy>,
        failure: &Value,
        keys: usize,
        key_index: usize,
        turn: u64,
        step: u64,
    ) -> Option<Schedule> {
        if failure["code"] == "ABORTED" {
            return None;
        }
        let fallback = key_index + 1 < keys;
        let key = if fallback {
            format!("api-key-fallback:{keys}")
        } else {
            policy?.key()
        };
        let chain = self
            .entries
            .entry((provider.to_owned(), key.clone()))
            .or_insert_with(|| (uuid::Uuid::new_v4().to_string(), 0));
        let retry = chain.1.checked_add(1).filter(|n| *n <= MAX_SAFE)?;
        let (mode, max, delay) = if fallback {
            ("normal", Some(keys.saturating_sub(1) as u64), 0.0)
        } else {
            let policy = policy?;
            let max = match policy.mode {
                Mode::Normal { max, .. } => Some(max),
                Mode::Always => None,
            };
            if max.is_some_and(|max| retry > max) {
                return None;
            }
            (
                if max.is_some() { "normal" } else { "always" },
                max,
                policy.delay(retry, failure)?,
            )
        };
        chain.1 = retry;
        let mut data = json!({"retryId":chain.0,"turn":turn,"step":step,"provider":provider,"mode":mode,"policyKey":key,"retry":retry,"delayMs":delay,"failure":failure});
        if let Some(max) = max {
            data["maxRetries"] = json!(max);
        }
        Some(Schedule {
            data,
            delay: Duration::from_secs_f64(delay / 1000.0),
        })
    }
}

pub(super) struct Executor {
    state: Mutex<State>,
    epoch: watch::Sender<u64>,
    active: Arc<RwLock<()>>,
}
struct State {
    enabled: bool,
    closed: bool,
}

pub(super) struct Permit {
    executor: Arc<Executor>,
    epoch: u64,
    _active: OwnedRwLockReadGuard<()>,
}

impl Executor {
    pub fn new(enabled: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                enabled,
                closed: false,
            }),
            epoch: watch::channel(0).0,
            active: Arc::new(RwLock::new(())),
        })
    }
    pub fn enabled(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.enabled && !state.closed
    }
    pub fn set(&self, enabled: bool) {
        let mut state = self.state.lock().unwrap();
        if state.enabled != enabled {
            state.enabled = enabled;
            self.epoch.send_modify(|n| *n = n.wrapping_add(1));
        }
    }
    pub fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.enabled = false;
        self.epoch.send_modify(|n| *n = n.wrapping_add(1));
    }
    pub async fn drain(&self) {
        let _active = self.active.write().await;
    }
    pub async fn admit(self: &Arc<Self>) -> Option<Permit> {
        let active = Arc::clone(&self.active).read_owned().await;
        let state = self.state.lock().unwrap();
        if !state.enabled || state.closed {
            return None;
        }
        Some(Permit {
            executor: Arc::clone(self),
            epoch: *self.epoch.borrow(),
            _active: active,
        })
    }
}

impl Permit {
    pub fn valid(&self) -> bool {
        self.executor.enabled() && *self.executor.epoch.borrow() == self.epoch
    }
    pub async fn wait(&self, delay: Duration, cancel: &mut watch::Receiver<bool>) -> bool {
        if !self.valid() || *cancel.borrow() {
            return false;
        }
        let mut epoch = self.executor.epoch.subscribe();
        let elapsed = tokio::select! {
            biased;
            _=cancel.wait_for(|value|*value)=>false,
            _=epoch.wait_for(|value|*value!=self.epoch)=>false,
            _=tokio::time::sleep(delay)=>true,
        };
        elapsed && self.valid() && !*cancel.borrow()
    }
}
