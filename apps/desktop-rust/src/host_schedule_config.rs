//! Host-owned delivery history and new-session spacing for scheduled tasks.

use serde::Deserialize;
use serde_json::{json, Value};
use std::io;

pub(super) const NAMESPACE: &str = "schedule";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    pub delivery_history_days: u64,
    pub delivery_history_records: usize,
    pub new_session_interval_seconds: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            delivery_history_days: 30,
            delivery_history_records: 200,
            new_session_interval_seconds: 60,
        }
    }
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid schedule settings");
        if !value.is_object() {
            return Err(invalid());
        }
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        if !(1..=3650).contains(&config.delivery_history_days)
            || !(1..=10_000).contains(&config.delivery_history_records)
            || !(60..=604_800).contains(&config.new_session_interval_seconds)
        {
            return Err(invalid());
        }
        Ok(config)
    }

    pub fn defaults() -> Value {
        let config = Self::default();
        json!({
            "deliveryHistoryDays":config.delivery_history_days,
            "deliveryHistoryRecords":config.delivery_history_records,
            "newSessionIntervalSeconds":config.new_session_interval_seconds
        })
    }

    pub fn schema() -> Value {
        json!({
            "deliveryHistoryDays":{"type":"number","min":1,"max":3650,"step":1},
            "deliveryHistoryRecords":{"type":"number","min":1,"max":10_000,"step":1},
            "newSessionIntervalSeconds":{"type":"number","min":60,"max":604_800,"step":1}
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_settings_match_host_defaults_and_reject_invalid_retention_or_spacing() {
        assert_eq!(Config::parse(&json!({})).unwrap(), Config::default());
        assert_eq!(
            Config::parse(&Config::defaults()).unwrap(),
            Config::default()
        );
        for value in [
            Value::Null,
            json!([]),
            json!({"deliveryHistoryDays":0}),
            json!({"deliveryHistoryDays":3651}),
            json!({"deliveryHistoryRecords":0}),
            json!({"deliveryHistoryRecords":10_001}),
            json!({"newSessionIntervalSeconds":59}),
            json!({"newSessionIntervalSeconds":604_801}),
            json!({"newSessionIntervalSeconds":60.5}),
            json!({"deliveryHistoryDays":null}),
            json!({"unknown":1}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        let config = Config::parse(&json!({
            "deliveryHistoryDays":3650,
            "deliveryHistoryRecords":10_000,
            "newSessionIntervalSeconds":604_800
        }))
        .unwrap();
        assert_eq!(config.delivery_history_records, 10_000);
        assert_eq!(config.new_session_interval_seconds, 604_800);
    }
}
