//! Durable research admission shared by one delegation root.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, future::Future, io, time::Duration};
use tokio::sync::watch;

pub(super) const NAMESPACE: &str = "research-policy";
pub(super) const CHARGE: &str = "research/charge";
const MAX_LIMIT: u64 = i32::MAX as u64;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const LIMITS: [&str; 5] = [
    "maxSearchCalls",
    "maxQueries",
    "maxFetches",
    "maxBrowserCalls",
    "maxDurationMs",
];

#[derive(Clone, Default, Debug, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub max_search_calls: Option<u64>,
    pub max_queries: Option<u64>,
    pub max_fetches: Option<u64>,
    pub max_browser_calls: Option<u64>,
    pub max_duration_ms: Option<u64>,
}
impl Config {
    pub fn defaults() -> Value {
        json!({})
    }
    pub fn schema() -> Value {
        Value::Object(
            LIMITS
                .into_iter()
                .map(|name| {
                    (
                        name.into(),
                        json!({"type":"number","min":1,"max":MAX_LIMIT,"step":1}),
                    )
                })
                .collect(),
        )
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "research-policy limits must be positive integers within the Node timer range",
            )
        };
        let fields = value.as_object().ok_or_else(invalid)?;
        if fields.iter().any(|(key, value)| {
            !LIMITS.contains(&key.as_str())
                || !value.as_u64().is_some_and(|n| (1..=MAX_LIMIT).contains(&n))
        }) {
            return Err(invalid());
        }
        serde_json::from_value(value.clone()).map_err(|_| invalid())
    }
}
#[derive(Debug)]
pub(super) struct Admission {
    pub data: Value,
    pub remaining: Option<Duration>,
}
fn state_error() -> String {
    "RESEARCH_STATE_INVALID: Malformed durable research accounting.".into()
}
fn exhausted() -> String {
    "RESEARCH_BUDGET_EXHAUSTED: Research budget exhausted for this task and its subagents. Use the evidence already collected.".into()
}
fn kind(tool: &str) -> Option<&'static str> {
    match tool {
        "web_search" => Some("search"),
        "web_fetch" => Some("fetch"),
        _ if tool.starts_with("browser_") => Some("browser"),
        _ => None,
    }
}
fn invalid_record() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid required research/charge event",
    )
}

fn read_charge(event: &Value) -> io::Result<(&str, u64, u64)> {
    if event.get("surfaceOp").is_some() || event.get("ignorable").is_some() {
        return Err(invalid_record());
    }
    let fields = event["data"].as_object().ok_or_else(invalid_record)?;
    let time = event["time"]
        .as_u64()
        .filter(|time| *time <= MAX_SAFE_INTEGER)
        .ok_or_else(invalid_record)?;
    let kind = fields
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| matches!(*kind, "search" | "fetch" | "browser"))
        .ok_or_else(invalid_record)?;
    let queries = fields
        .get("queries")
        .and_then(Value::as_u64)
        .filter(|count| *count <= MAX_SAFE_INTEGER)
        .ok_or_else(invalid_record)?;
    if fields.len() != 3
        || !fields
            .get("owner")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty())
        || (kind != "search" && queries != 0)
    {
        return Err(invalid_record());
    }
    Ok((kind, queries, time))
}

/// Required accounting records stay log-only and retain valid query units on replay.
pub(super) fn validate_event(event: &Value) -> io::Result<()> {
    if event["type"] != CHARGE {
        return Ok(());
    }
    read_charge(event).map(|_| ())
}

/// Inspect a root's committed charges. Its caller serializes admission and append.
pub(super) fn admit(
    config: &Config,
    owner: &str,
    tool: &str,
    arguments: &str,
    events: &[Value],
    now_ms: u64,
) -> Result<Admission, String> {
    let Some(kind) = kind(tool) else {
        return Ok(Admission {
            data: Value::Null,
            remaining: None,
        });
    };
    if owner.is_empty() || now_ms > MAX_SAFE_INTEGER {
        return Err(state_error());
    }
    let queries = if kind == "search" {
        serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|value| value.get("queries").and_then(Value::as_array).cloned())
            .map_or(0, |queries| {
                queries
                    .into_iter()
                    .map(|query| query.to_string())
                    .collect::<HashSet<_>>()
                    .len() as u64
            })
    } else {
        0
    };
    let mut calls = 0_u64;
    let mut used_queries = 0_u64;
    let mut started = None;
    for event in events.iter().filter(|event| event["type"] == CHARGE) {
        let (prior_kind, prior_queries, time) = read_charge(event).map_err(|_| state_error())?;
        used_queries = used_queries
            .checked_add(prior_queries)
            .filter(|sum| *sum <= MAX_SAFE_INTEGER)
            .ok_or_else(state_error)?;
        if prior_kind == kind {
            calls = calls.checked_add(1).ok_or_else(state_error)?;
        }
        started.get_or_insert(time);
    }
    let cap = match kind {
        "search" => config.max_search_calls,
        "fetch" => config.max_fetches,
        _ => config.max_browser_calls,
    };
    let total_queries = used_queries
        .checked_add(queries)
        .filter(|sum| *sum <= MAX_SAFE_INTEGER)
        .ok_or_else(state_error)?;
    let remaining = config
        .max_duration_ms
        .map(|limit| limit.saturating_sub(now_ms.saturating_sub(started.unwrap_or(now_ms))));
    if cap.is_some_and(|cap| calls >= cap)
        || config.max_queries.is_some_and(|cap| total_queries > cap)
        || remaining == Some(0)
    {
        return Err(exhausted());
    }
    Ok(Admission {
        data: json!({"owner":owner,"kind":kind,"queries":queries}),
        remaining: remaining.map(Duration::from_millis),
    })
}

/// Apply the shared deadline while retaining ownership until the provider finishes cleanup.
pub(super) async fn within_budget<F, Fut, T>(
    cancel: &watch::Receiver<bool>,
    remaining: Option<Duration>,
    invoke: F,
) -> Result<T, String>
where
    F: FnOnce(watch::Receiver<bool>) -> Fut,
    Fut: Future<Output = T>,
{
    let Some(remaining) = remaining else {
        return Ok(invoke(cancel.clone()).await);
    };
    let (signal, child) = watch::channel(*cancel.borrow());
    let mut upstream = cancel.clone();
    let work = invoke(child);
    tokio::pin!(work);
    let deadline = tokio::time::sleep(remaining);
    tokio::pin!(deadline);
    let cancelled = async {
        loop {
            if *upstream.borrow_and_update() {
                return;
            }
            if upstream.changed().await.is_err() {
                return;
            }
        }
    };
    tokio::pin!(cancelled);
    tokio::select! {
        biased;
        _=&mut cancelled=>{
            signal.send_replace(true);
            Ok(work.await)
        },
        _=&mut deadline=>{
            signal.send_replace(true);
            let _=work.await;
            Err("RESEARCH_BUDGET_EXHAUSTED: Research time budget exhausted.".into())
        },
        result=&mut work=>Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn charge(owner: &str, kind: &str, queries: u64, time: u64) -> Value {
        json!({"type":CHARGE,"time":time,"data":{"owner":owner,"kind":kind,"queries":queries}})
    }
    #[test]
    fn omitted_limits_are_unbounded_and_optional_values_are_positive_timer_integers() {
        assert_eq!(Config::defaults(), json!({}));
        let config = Config::parse(&Config::defaults()).unwrap();
        assert!(admit(&config, "root", "web_fetch", "{}", &[], 100)
            .unwrap()
            .remaining
            .is_none());
        for value in [
            json!({"maxQueries":0}),
            json!({"maxQueries":null}),
            json!({"maxQueries":1.5}),
            json!({"maxQueries":2147483648_u64}),
            json!({"unknown":1}),
            Value::Null,
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        assert!(Config::parse(&json!({"maxDurationMs":2147483647_u64})).is_ok());
    }
    #[test]
    fn exact_query_deduplication_and_failed_argument_attempts_have_durable_units() {
        let config = Config::parse(&json!({"maxQueries":2})).unwrap();
        let admitted = admit(
            &config,
            "child",
            "web_search",
            r#"{"queries":["a","a","b"]}"#,
            &[],
            100,
        )
        .unwrap();
        assert_eq!(
            admitted.data,
            json!({"owner":"child","kind":"search","queries":2})
        );
        assert!(admit(
            &config,
            "child",
            "web_search",
            r#"{"queries":["a"," a","b"]}"#,
            &[],
            100
        )
        .is_err());
        for arguments in ["invalid", "{}", "null", r#"{"queries":"one"}"#] {
            assert_eq!(
                admit(&config, "child", "web_search", arguments, &[], 100)
                    .unwrap()
                    .data["queries"],
                0
            );
        }
    }
    #[test]
    fn root_history_is_shared_across_children_and_policy_reload() {
        let config = Config::parse(
            &json!({"maxSearchCalls":1,"maxQueries":2,"maxFetches":1,"maxBrowserCalls":1}),
        )
        .unwrap();
        let history = vec![
            charge("child-a", "search", 2, 100),
            charge("child-b", "fetch", 0, 110),
            charge("grandchild", "browser", 0, 120),
        ];
        for (tool, args) in [
            ("web_search", r#"{"queries":["c"]}"#),
            ("web_fetch", "{}"),
            ("browser_state", "{}"),
        ] {
            assert!(admit(&config, "new-child", tool, args, &history, 130)
                .err()
                .unwrap()
                .starts_with("RESEARCH_BUDGET_EXHAUSTED:"));
        }
        let relaxed = Config::parse(&json!({"maxSearchCalls":2})).unwrap();
        assert_eq!(
            admit(
                &relaxed,
                "resumed",
                "web_search",
                r#"{"queries":["c"]}"#,
                &history,
                130
            )
            .unwrap()
            .data["queries"],
            1
        );
        assert!(admit(&config, "root", "read", "not json", &history, 130)
            .unwrap()
            .data
            .is_null());
    }
    #[test]
    fn time_budget_starts_at_first_charge_and_keeps_elapsed_idle_time() {
        let config = Config::parse(&json!({"maxDurationMs":50})).unwrap();
        assert_eq!(
            admit(&config, "root", "web_fetch", "{}", &[], 1000)
                .unwrap()
                .remaining,
            Some(Duration::from_millis(50))
        );
        let history = [charge("child", "search", 1, 1000)];
        assert_eq!(
            admit(
                &config,
                "other-child",
                "browser_state",
                "{}",
                &history,
                1049
            )
            .unwrap()
            .remaining,
            Some(Duration::from_millis(1))
        );
        assert!(admit(&config, "root", "web_fetch", "{}", &history, 1050).is_err());
        assert_eq!(
            admit(&config, "root", "web_fetch", "{}", &history, 999)
                .unwrap()
                .remaining,
            Some(Duration::from_millis(50))
        );
    }
    #[test]
    fn malformed_research_records_fail_closed_without_poisoning_unrelated_tools() {
        for event in [
            json!({"type":CHARGE,"time":1,"data":{"owner":"child","kind":"search","queries":-1}}),
            json!({"type":CHARGE,"time":1,"data":{"owner":"child","kind":"search","queries":0.5}}),
            charge("child", "fetch", 1, 1),
            charge("child", "browser", 2, 1),
            charge("", "search", 0, 1),
            json!({"type":CHARGE,"data":{"owner":"child","kind":"search","queries":0}}),
            charge("child", "other", 0, 1),
        ] {
            let history = [event];
            assert!(
                admit(&Config::default(), "root", "web_fetch", "{}", &history, 10)
                    .err()
                    .unwrap()
                    .starts_with("RESEARCH_STATE_INVALID:")
            );
            assert!(
                admit(&Config::default(), "root", "write", "{}", &history, 10)
                    .unwrap()
                    .data
                    .is_null()
            );
        }
        let overflow = [
            charge("child", "search", MAX_SAFE_INTEGER, 1),
            charge("other", "search", 1, 2),
        ];
        assert!(admit(&Config::default(), "root", "web_fetch", "{}", &overflow, 10).is_err());
    }
    #[test]
    fn required_log_only_charges_reject_surface_projection_and_ignorable_flags() {
        assert!(validate_event(&json!({"type":"unrelated","ignorable":true})).is_ok());
        let valid = charge("child", "fetch", 0, 100);
        assert!(validate_event(&valid).is_ok());
        for field in ["surfaceOp", "ignorable"] {
            let mut event = valid.clone();
            event[field] = json!(true);
            assert!(validate_event(&event).is_err());
            assert!(admit(&Config::default(), "root", "web_fetch", "{}", &[event], 101).is_err());
        }
    }

    #[tokio::test]
    async fn deadline_cancels_and_awaits_provider_cleanup() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let (_sender, cancel) = watch::channel(false);
        let cleaned = Arc::new(AtomicBool::new(false));
        let observer = cleaned.clone();
        let result = within_budget(
            &cancel,
            Some(Duration::from_millis(1)),
            move |mut signal| async move {
                signal.wait_for(|aborted| *aborted).await.unwrap();
                tokio::time::sleep(Duration::from_millis(2)).await;
                observer.store(true, Ordering::Release);
                7
            },
        )
        .await;
        assert!(result
            .err()
            .unwrap()
            .starts_with("RESEARCH_BUDGET_EXHAUSTED:"));
        assert!(cleaned.load(Ordering::Acquire));
    }
    #[tokio::test]
    async fn upstream_cancellation_preserves_the_provider_result_and_no_deadline_forwards_the_watch(
    ) {
        let (sender, cancel) = watch::channel(false);
        let run = within_budget(
            &cancel,
            Some(Duration::from_secs(1)),
            |mut signal| async move {
                signal.wait_for(|aborted| *aborted).await.unwrap();
                "provider aborted"
            },
        );
        let (result, ()) = tokio::join!(run, async {
            sender.send_replace(true);
        });
        assert_eq!(result.unwrap(), "provider aborted");
        assert_eq!(
            within_budget(&cancel, None, |signal| async move { *signal.borrow() })
                .await
                .unwrap(),
            true
        );
        let (_sender, cancel) = watch::channel(false);
        assert_eq!(
            within_budget(&cancel, Some(Duration::from_secs(1)), |_| async { 42 })
                .await
                .unwrap(),
            42
        );
    }
}
