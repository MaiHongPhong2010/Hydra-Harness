//! Global advisory decision routing and the independent Jev provider settings.

use serde::Deserialize;
use serde_json::{json, Value};
use std::io;

use super::{credentials::valid_reference, documents::invalid};

pub(super) const NAMESPACE: &str = "browser-decisions";
pub(super) const JEV_NAMESPACE: &str = "jev";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    pub enabled: bool,
    pub provider: String,
    pub model: String,
    pub timeout_ms: u64,
    pub max_output_tokens: u64,
}

fn decision_timeout() -> u64 {
    30_000
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: String::new(),
            model: String::new(),
            timeout_ms: decision_timeout(),
            max_output_tokens: 512,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        let config = Self::default();
        json!({"enabled":false,"provider":"","model":"","timeoutMs":config.timeout_ms,"maxOutputTokens":config.max_output_tokens})
    }

    pub fn schema() -> Value {
        json!({"enabled":{"type":"boolean"},"provider":{"type":"string"},
            "model":{"type":"string"},"timeoutMs":{"type":"number","min":1,"max":2_147_483_647_u64,"step":1},
            "maxOutputTokens":{"type":"number","min":1,"max":2_147_483_647_u64,"step":1}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value.clone())
            .map_err(|_| invalid("invalid browser-decisions settings"))?;
        let route_valid = (config.provider.is_empty() && config.model.is_empty())
            || (config.provider == "jev" && config.model.is_empty())
            || (!config.provider.trim().is_empty() && !config.model.trim().is_empty());
        if !route_valid
            || !(1..=2_147_483_647).contains(&config.timeout_ms)
            || !(1..=2_147_483_647).contains(&config.max_output_tokens)
        {
            return Err(invalid("invalid browser-decisions route or timeout"));
        }
        Ok(config)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Jev {
    pub api_key_env: String,
    pub model: String,
    #[serde(rename = "baseURL")]
    pub base_url: String,
    pub timeout_ms: u64,
}

impl Default for Jev {
    fn default() -> Self {
        Self {
            api_key_env: "JEV_API_KEY".into(),
            model: "typesafe-ai/jev".into(),
            base_url: "https://www.jevai.org".into(),
            timeout_ms: 10_000,
        }
    }
}

impl Jev {
    pub fn defaults() -> Value {
        let config = Self::default();
        json!({"apiKeyEnv":config.api_key_env,"model":config.model,
            "baseURL":config.base_url,"timeoutMs":config.timeout_ms})
    }

    pub fn schema() -> Value {
        json!({"apiKeyEnv":{"type":"string","role":"credential-ref"},
            "model":{"type":"string"},"baseURL":{"type":"string"},
            "timeoutMs":{"type":"number","min":1,"max":2_147_483_647_u64,"step":1}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let mut config: Self =
            serde_json::from_value(value.clone()).map_err(|_| invalid("invalid jev settings"))?;
        let url = reqwest::Url::parse(&config.base_url)
            .map_err(|_| invalid("jev baseURL must be an absolute HTTPS URL"))?;
        if !valid_reference(&config.api_key_env)
            || config.model.trim().is_empty()
            || !(1..=2_147_483_647).contains(&config.timeout_ms)
            || url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || config.base_url.trim_end_matches('/') != "https://www.jevai.org"
        {
            return Err(invalid(
                "invalid jev credential reference, model, endpoint, or timeout",
            ));
        }
        config.base_url = config.base_url.trim_end_matches('/').to_owned();
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_routes_distinguish_session_jev_and_exact_chat_models() {
        let defaults = Config::parse(&json!({})).unwrap();
        assert!(!defaults.enabled);
        assert_eq!(defaults.timeout_ms, 30_000);
        assert_eq!(defaults, Config::parse(&Config::defaults()).unwrap());
        for route in [
            json!({"enabled":true}),
            json!({"provider":"jev"}),
            json!({"provider":"provider","model":"model"}),
            json!({"provider":"jev","model":"chat"}),
        ] {
            assert!(Config::parse(&route).is_ok(), "{route}");
        }
        for route in [
            Value::Null,
            json!({"enabled":"yes"}),
            json!({"provider":"provider"}),
            json!({"model":"model"}),
            json!({"provider":" ","model":"model"}),
            json!({"provider":"provider","model":" "}),
            json!({"timeoutMs":0}),
            json!({"maxOutputTokens":0}),
            json!({"timeoutMs":2_147_483_648_u64}),
            json!({"timeoutMs":1.5}),
            json!({"unknown":true}),
        ] {
            assert!(Config::parse(&route).is_err(), "{route}");
        }
    }

    #[test]
    fn jev_rejects_credentials_in_endpoints_and_invalid_provider_settings() {
        assert_eq!(Jev::parse(&json!({})).unwrap(), Jev::default());
        assert_eq!(Jev::parse(&Jev::defaults()).unwrap(), Jev::default());
        assert_eq!(
            Jev::parse(&json!({"baseURL":"https://www.jevai.org/"})).unwrap(),
            Jev::default()
        );
        for value in [
            Value::Null,
            json!({"apiKeyEnv":"not a reference"}),
            json!({"model":" "}),
            json!({"baseURL":"http://example.com"}),
            json!({"baseURL":"https://gateway.example/jev/"}),
            json!({"baseURL":"https://user:secret@example.com"}),
            json!({"baseURL":"https://example.com?key=secret"}),
            json!({"baseURL":"https://example.com#secret"}),
            json!({"timeoutMs":0}),
            json!({"timeoutMs":2_147_483_648_u64}),
            json!({"unknown":true}),
        ] {
            assert!(Jev::parse(&value).is_err(), "{value}");
        }
    }
}
