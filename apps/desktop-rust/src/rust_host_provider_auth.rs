//! Resolve explicit references, stored provider keys and declared ambient discovery in order.

use serde_json::Value;

use super::{credentials::CredentialSnapshot, model::Auth, model_defaults};

pub(super) fn resolve<'a>(
    provider: &str,
    references: impl IntoIterator<Item = &'a str>,
    credentials: &CredentialSnapshot<'_>,
) -> Auth {
    let references: Vec<_> = references.into_iter().collect();
    if !references.is_empty() {
        return Auth::from_keys(
            references
                .into_iter()
                .filter_map(|name| credentials.key(name)),
        );
    }
    let plan = model_defaults::authentication(provider);
    if model_defaults::known(provider) && plan.is_none() {
        return Auth::Unavailable(
            "this provider's ambient authentication is unavailable in the native Host",
        );
    }
    let record = credentials.record("llm-pi-ai", provider);
    if let Some(record) = record {
        if record["kind"] == "grant" {
            return Auth::Unavailable("stored OAuth grants require a native account adapter");
        }
        if let Some(key) = record["key"].as_str() {
            return Auth::from_keys([key]);
        }
    }
    let Some(plan) = plan else {
        return Auth::Anonymous;
    };
    let selected = plan["references"]
        .as_array()
        .expect("generated credential references")
        .iter()
        .filter_map(Value::as_str)
        .find_map(|name| {
            let key = record
                .and_then(|record| record["env"][name].as_str())
                .or_else(|| credentials.key(name))?;
            Some((name, key))
        });
    let Some((name, key)) = selected else {
        return Auth::Unavailable("provider credential is unavailable");
    };
    if plan["kind"] == "anthropic" && name == "ANTHROPIC_AUTH_TOKEN" {
        return Auth::fixed_bearer(key);
    }
    Auth::from_keys([key])
}
