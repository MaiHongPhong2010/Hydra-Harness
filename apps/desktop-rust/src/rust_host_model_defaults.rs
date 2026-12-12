//! Immutable installed catalog metadata, independent of package discovery at runtime.

use serde_json::{json, Value};
use std::sync::OnceLock;

fn catalog() -> &'static Value {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let value: Value = serde_json::from_str(include_str!("../resources/model-catalog.json"))
            .expect("generated native model catalog");
        assert_eq!(value["version"], 1);
        value
    })
}

fn providers() -> &'static Value {
    &catalog()["providers"]
}

pub(super) fn ids() -> impl Iterator<Item = &'static str> {
    providers()
        .as_object()
        .expect("catalog providers")
        .keys()
        .map(String::as_str)
}

pub(super) fn authentication(id: &str) -> Option<&'static Value> {
    catalog()["authentication"].get(id)
}

pub(super) fn login_flows() -> impl Iterator<Item = (&'static str, &'static Value)> {
    catalog()["authentication"]
        .as_object()
        .expect("catalog authentication")
        .iter()
        .filter_map(|(id, plan)| plan.get("login").map(|login| (id.as_str(), login)))
}

pub(super) fn known(id: &str) -> bool {
    providers().get(id).is_some()
}

/// Borrow exact installed metadata without materializing transport or capacity defaults.
pub(super) fn discovery_metadata(provider: &str, model: &str) -> Option<&'static Value> {
    providers().get(provider)?.get(model)
}

/// Installed resize metadata is read-only and cannot be supplied by an authored model override.
pub(super) fn image_resize(provider: &str, model: &str) -> Option<&'static Value> {
    providers()
        .get(provider)?
        .get(model)?
        .get("inputLimits")?
        .get("images")?
        .get("resize")
}

/// Materialize catalog defaults without turning a model capability into a request cap.
pub(super) fn materialize(id: &str, spec: &Value) -> Result<Value, &'static str> {
    let mut provider = spec
        .as_object()
        .ok_or("expected a provider object")?
        .clone();
    let installed = providers()[id].as_object();
    let configured = provider
        .get("models")
        .map(|value| value.as_array().cloned().ok_or("models must be a list"))
        .transpose()?;
    let overrides = provider
        .remove("modelOverrides")
        .unwrap_or_else(|| json!({}));
    let overrides = overrides
        .as_object()
        .ok_or("modelOverrides must be a dictionary")?;
    let replace = configured.as_ref().is_some_and(|models| !models.is_empty());
    for (key, entry) in overrides {
        if replace || key.is_empty() || !installed.is_some_and(|models| models.contains_key(key)) {
            return Err(
                "modelOverrides requires an installed model and cannot accompany a models list",
            );
        }
        if !entry.is_object() || entry.get("id").is_some() {
            return Err("modelOverrides entries must be objects without an id field");
        }
    }
    let models: Vec<Value> = if replace {
        configured.expect("configured models")
    } else {
        installed
            .ok_or("unknown providers require an explicit models list")?
            .keys()
            .map(|key| {
                let mut value = overrides.get(key).cloned().unwrap_or_else(|| json!({}));
                value["id"] = json!(key);
                value
            })
            .collect()
    };
    if models.is_empty() {
        return Err("provider resolves no models");
    }
    let shared_api = installed.and_then(|models| {
        let mut apis = models.values().filter_map(|model| model["api"].as_str());
        let first = apis.next()?;
        apis.all(|api| api == first).then_some(first)
    });
    let inherited_url =
        installed.and_then(|models| models.values().find_map(|model| model["baseUrl"].as_str()));
    let mut resolved = Vec::new();
    for entry in models {
        let mut entry = entry
            .as_object()
            .ok_or("model entries must be objects")?
            .clone();
        if entry
            .get("endpoints")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            entry.remove("endpoints");
        }
        if entry.contains_key("outputCapacity") {
            return Err("outputCapacity is read-only model metadata");
        }
        for site in [provider.get("compat"), entry.get("compat")]
            .into_iter()
            .flatten()
        {
            if !site.is_object() || site.as_object().unwrap().values().any(Value::is_null) {
                return Err("compat fields require explicit values");
            }
        }
        for field in ["input", "inputModalities"] {
            if entry
                .get(field)
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
            {
                entry.remove(field);
            }
        }
        let model_id = entry
            .get("id")
            .and_then(Value::as_str)
            .ok_or("model id must be a string")?;
        let base = installed.and_then(|models| models.get(model_id));
        for (target, fallback) in [
            (
                "api",
                provider
                    .get("api")
                    .cloned()
                    .or_else(|| base.and_then(|model| model.get("api").cloned()))
                    .or_else(|| shared_api.map(|api| json!(api))),
            ),
            (
                "baseURL",
                provider
                    .get("baseURL")
                    .cloned()
                    .or_else(|| base.and_then(|model| model.get("baseUrl").cloned()))
                    .or_else(|| inherited_url.map(|url| json!(url))),
            ),
        ] {
            if entry.contains_key(target) {
                return Err("api and baseURL belong to the provider");
            }
            if target == "baseURL"
                && fallback
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|url| url.contains(['{', '}']))
            {
                return Err("catalog endpoint needs an explicit resolved baseURL");
            }
            entry.insert(
                target.into(),
                fallback.ok_or("unknown model requires an explicit provider api and baseURL")?,
            );
        }
        let capacity = entry
            .get("maxTokens")
            .cloned()
            .or_else(|| base.and_then(|model| model.get("maxTokens").cloned()))
            .or_else(|| provider.get("defaultMaxTokens").cloned())
            .unwrap_or_else(|| json!(131072));
        entry.insert("outputCapacity".into(), capacity);
        for (field, fallback) in [
            ("name", base.and_then(|model| model.get("name").cloned())),
            (
                "contextWindow",
                base.and_then(|model| model.get("contextWindow").cloned())
                    .or_else(|| provider.get("defaultContextWindow").cloned())
                    .or_else(|| Some(json!(131072))),
            ),
            (
                "input",
                base.and_then(|model| model.get("input").cloned())
                    .or_else(|| provider.get("defaultInput").cloned())
                    .or_else(|| Some(json!(["text"]))),
            ),
        ] {
            if !entry.contains_key(field)
                && !(field == "input" && entry.contains_key("inputModalities"))
            {
                if let Some(value) = fallback {
                    entry.insert(field.into(), value);
                }
            }
        }
        if !entry.contains_key("reasoningEfforts") {
            if let Some(base) = base.filter(|model| model["reasoning"] == true) {
                let mapping = base["thinkingLevelMap"].as_object();
                let mut efforts = serde_json::Map::new();
                for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
                    match mapping.and_then(|mapping| mapping.get(level)) {
                        Some(Value::Null) => {}
                        Some(wire) => {
                            efforts.insert(level.into(), wire.clone());
                        }
                        None if !["xhigh", "max"].contains(&level) => {
                            efforts.insert(
                                level.into(),
                                if level == "off" {
                                    Value::Null
                                } else {
                                    json!(level)
                                },
                            );
                        }
                        None => {}
                    }
                }
                entry.insert("reasoningEfforts".into(), Value::Object(efforts));
            }
        }
        // Vendor controls stay attached only while their original wire protocol is in use.
        if let Some(base) = base.filter(|model| model["api"] == entry["api"]) {
            // Hydra owns its HTTP headers. Only model compatibility values carry over.
            let mut compat = base["compat"].as_object().cloned().unwrap_or_default();
            // Native requests omit optional cache, affinity and deferred-tool extensions.
            // The Messages parser reads signature rules from the exact installed model.
            for field in [
                "supportsStrictMode",
                "supportsOpenAIGrammarTools",
                "supportsToolSearch",
                "supportsExplicitPromptCacheMode",
                "supportsStrictTools",
                "supportsTemperature",
                "supportsEagerToolInputStreaming",
                "supportsCacheControlOnTools",
                "supportsLongCacheRetention",
                "sendSessionAffinityHeaders",
                "sessionAffinityFormat",
                "cacheControlFormat",
                "deferredToolsMode",
                "allowEmptySignature",
            ] {
                compat.remove(field);
            }
            if let Some(configured) = provider.get("compat").and_then(Value::as_object) {
                compat.extend(configured.clone());
            }
            if let Some(configured) = entry.get("compat").and_then(Value::as_object) {
                compat.extend(configured.clone());
            }
            if !compat.is_empty() {
                entry.insert("compat".into(), Value::Object(compat));
            }
        }
        resolved.push(Value::Object(entry));
    }
    provider.insert("models".into(), json!(resolved));
    Ok(Value::Object(provider))
}
