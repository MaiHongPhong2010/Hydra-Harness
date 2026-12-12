//! Saved ChatGPT account profiles, Codex SSE requests and live model listings.

use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    num::NonZeroU64,
    time::Duration,
};

use super::{
    model::Model,
    reasoning::{Level, Offers},
    session_log::MAX_SAFE_INTEGER,
};

pub(super) const NAMESPACE: &str = "llm-account-auth";
pub(super) const PROVIDER: &str = "chatgpt";

/// Codex prompt-cache identifiers share the provider's 64-character limit.
pub(super) fn cache_key(session: &str) -> String {
    session.chars().take(64).collect()
}

#[derive(Clone)]
pub(super) struct Options {
    pub cache: bool,
    pub timeout: Duration,
    pub idle: Duration,
    pub connect: Duration,
    pub transport: Transport,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Transport {
    Sse,
    Websocket,
    WebsocketCached,
    #[default]
    Auto,
}

impl Options {
    pub fn record(&self) -> Value {
        json!({"version":1,"transport":self.transport,"cache":self.cache,"timeoutMs":self.timeout.as_millis(),"streamIdleTimeoutMs":self.idle.as_millis(),"websocketConnectTimeoutMs":self.connect.as_millis()})
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Profile {
    endpoint: Option<String>,
    models: Option<Vec<Value>>,
    default_context_window: Option<NonZeroU64>,
    default_max_tokens: Option<NonZeroU64>,
    reasoning: Option<Level>,
    cache_retention: Option<String>,
    transport: Option<Transport>,
    websocket_connect_timeout_ms: Option<NonZeroU64>,
    timeout_ms: Option<NonZeroU64>,
    stream_idle_timeout_ms: Option<NonZeroU64>,
    #[serde(default)]
    retry_policy: super::retry::Policy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Entry {
    pub id: String,
    pub name: Option<String>,
    api: String,
    #[serde(rename = "baseURL")]
    base_url: String,
    pub context_window: NonZeroU64,
    pub output_capacity: NonZeroU64,
    max_tokens: Option<NonZeroU64>,
    pub input: Vec<String>,
    pub endpoints: Option<Vec<String>>,
    #[serde(default)]
    pub reasoning_efforts: Offers,
    compat: Option<Value>,
}

pub(super) struct Config {
    pub endpoint: Url,
    pub listing: Url,
    pub entries: Vec<Entry>,
    pub reasoning: Option<Level>,
    pub options: Options,
    pub retry_policy: super::retry::Policy,
}

pub(super) fn schema() -> Value {
    let text = json!({"type":"string"});
    let number = json!({"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1});
    let strings = json!({"type":"array","inner":text});
    json!({"geminiWeb":super::media_gemini_web::settings_schema(),"usageTimeoutMs":{"type":"number","min":1,"max":2_147_483_647u64,"step":1},
        "providers":{"type":"dict","sKey":text,"inner":{"type":"object","dict":{
        "retryPolicy":super::retry::Policy::schema(),"endpoint":text,"models":{"type":"array","inner":{"type":"object","dict":{
            "id":text,"name":text,"contextWindow":number,"maxTokens":number,"inputModalities":strings,"endpoints":strings
        }}},"defaultContextWindow":number,"defaultMaxTokens":number,"reasoning":Level::schema(),
        "cacheRetention":{"type":"union","list":(["none","short","long"]).map(|value|json!({"type":"const","value":value}))},
        "transport":{"type":"union","list":(["auto","sse","websocket","websocket-cached"]).map(|value|json!({"type":"const","value":value}))},
        "timeoutMs":number,"streamIdleTimeoutMs":number,"websocketConnectTimeoutMs":number
    }}}})
}

impl Config {
    pub fn parse(spec: &Value) -> Result<Self, &'static str> {
        let profile: Profile = serde_json::from_value(spec.clone())
            .map_err(|_| "unsupported ChatGPT profile fields or controls")?;
        if [profile.default_context_window, profile.default_max_tokens]
            .into_iter()
            .flatten()
            .any(|n| n.get() > MAX_SAFE_INTEGER)
        {
            return Err("ChatGPT capacities must be positive safe integers");
        }
        if profile
            .cache_retention
            .as_deref()
            .is_some_and(|value| !matches!(value, "none" | "short" | "long"))
        {
            return Err("cacheRetention must be none, short or long");
        }
        let endpoint = endpoint(
            profile
                .endpoint
                .as_deref()
                .unwrap_or("https://chatgpt.com/backend-api"),
        )?;
        let mut listing = endpoint.clone();
        listing.set_path(endpoint.path().strip_suffix("/responses").unwrap());
        listing
            .path_segments_mut()
            .map_err(|_| "invalid ChatGPT endpoint")?
            .push("models");
        listing
            .query_pairs_mut()
            .append_pair("client_version", "1.0.0");
        let mut normalized = json!({"api":"openai-codex-responses","baseURL":endpoint.as_str()});
        if let Some(mut models) = profile.models {
            for entry in &mut models {
                let fields = entry
                    .as_object_mut()
                    .ok_or("model entries must be objects")?;
                if fields.keys().any(|field| {
                    ![
                        "id",
                        "name",
                        "contextWindow",
                        "maxTokens",
                        "inputModalities",
                        "endpoints",
                    ]
                    .contains(&field.as_str())
                }) {
                    return Err("unsupported ChatGPT model fields");
                }
                if let Some(input) = fields.remove("inputModalities") {
                    fields.insert("input".into(), input);
                }
            }
            normalized["models"] = json!(models);
        }
        for (field, value) in [
            ("defaultContextWindow", profile.default_context_window),
            ("defaultMaxTokens", profile.default_max_tokens),
        ] {
            if let Some(value) = value {
                normalized[field] = json!(value.get());
            }
        }
        let materialized = super::model_defaults::materialize("openai-codex", &normalized)?;
        let entries: Vec<Entry> = serde_json::from_value(materialized["models"].clone())
            .map_err(|_| "invalid ChatGPT model configuration")?;
        let mut ids = HashSet::new();
        for entry in &entries {
            if entry.id.trim().is_empty()
                || !ids.insert(&entry.id)
                || entry.api != "openai-codex-responses"
                || entry.base_url != endpoint.as_str()
                || [entry.context_window, entry.output_capacity]
                    .into_iter()
                    .chain(entry.max_tokens)
                    .any(|n| n.get() > MAX_SAFE_INTEGER)
                || entry.input.is_empty()
                || entry
                    .input
                    .iter()
                    .any(|value| !matches!(value.as_str(), "text" | "image"))
                || entry
                    .compat
                    .as_ref()
                    .is_some_and(|value| value.as_object().is_none_or(|fields| !fields.is_empty()))
                || entry.endpoints.as_ref().is_some_and(|paths| {
                    paths
                        .iter()
                        .any(|path| !super::catalog::valid_endpoint(path))
                })
            {
                return Err("invalid ChatGPT model ID, capacity, modality or endpoints");
            }
        }
        let timeout = profile.timeout_ms.map_or(300000, NonZeroU64::get);
        let idle = profile
            .stream_idle_timeout_ms
            .map_or(300000, NonZeroU64::get);
        let connect = profile
            .websocket_connect_timeout_ms
            .map_or(15000, NonZeroU64::get);
        if [timeout, idle, connect]
            .into_iter()
            .any(|ms| ms > MAX_SAFE_INTEGER)
        {
            return Err("ChatGPT deadlines must be positive safe integers");
        }
        if [timeout, idle, connect].into_iter().any(|ms| {
            tokio::time::Instant::now()
                .checked_add(Duration::from_millis(ms))
                .is_none()
        }) {
            return Err("ChatGPT deadline exceeds the platform timer range");
        }
        Ok(Self {
            endpoint,
            listing,
            entries,
            reasoning: profile.reasoning,
            retry_policy: profile.retry_policy,
            options: Options {
                cache: profile.cache_retention.as_deref() != Some("none"),
                timeout: Duration::from_millis(timeout),
                idle: Duration::from_millis(idle),
                connect: Duration::from_millis(connect),
                transport: profile.transport.unwrap_or_default(),
            },
        })
    }

    pub fn client(&self) -> io::Result<Client> {
        Model::client_builder()
            .read_timeout(self.options.idle)
            .timeout(self.options.timeout)
            .build()
            .map_err(io::Error::other)
    }
}

fn endpoint(base: &str) -> Result<Url, &'static str> {
    let mut url = Model::endpoint(base)
        .filter(|url| url.query().is_none())
        .ok_or("expected an HTTPS or IPv4 loopback ChatGPT endpoint without a query")?;
    let path = url.path().trim_end_matches('/');
    let path = if path.ends_with("/codex/responses") {
        path.to_owned()
    } else if path.ends_with("/codex") {
        format!("{path}/responses")
    } else {
        format!("{path}/codex/responses")
    };
    url.set_path(&path);
    Ok(url)
}

/// Each account attempt sends canonical history; opaque provider state is never shared.
pub(super) fn request(
    model: &Model,
    messages: &[Value],
    tools: &[Value],
    system: Option<&str>,
    session: &str,
) -> io::Result<Value> {
    let mut messages = messages.to_vec();
    let mut ids = BTreeMap::new();
    let mut used = HashSet::new();
    for message in &mut messages {
        message
            .as_object_mut()
            .ok_or_else(|| io::Error::other("invalid model history"))?
            .remove("hydraSource");
        if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for call in calls {
                let original = call["id"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("missing tool call ID"))?
                    .to_owned();
                let id: String = original
                    .split('|')
                    .next()
                    .unwrap()
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .take(64)
                    .collect();
                let id = id.trim_end_matches('_').to_owned();
                if id.is_empty() || !used.insert(id.clone()) {
                    return Err(io::Error::other("ambiguous ChatGPT tool call ID"));
                }
                ids.insert(original, id.clone());
                call["id"] = json!(id);
            }
        }
        if message["role"] == "tool" {
            let id = message["tool_call_id"]
                .as_str()
                .and_then(|id| ids.get(id))
                .ok_or_else(|| io::Error::other("unmatched ChatGPT tool result"))?;
            message["tool_call_id"] = json!(id);
        }
    }
    let mut body = super::responses::request(model, &messages, tools, system, "")?;
    body.as_object_mut().unwrap().remove("max_output_tokens");
    body["instructions"] = json!(system.unwrap_or("You are a helpful assistant."));
    body["text"] = json!({"verbosity":"low"});
    body["tool_choice"] = json!("auto");
    body["parallel_tool_calls"] = json!(true);
    if model
        .account_options
        .as_ref()
        .is_some_and(|options| options.cache)
    {
        body["prompt_cache_key"] = json!(cache_key(session));
    }
    if tools.is_empty() {
        body.as_object_mut().unwrap().remove("tools");
    } else {
        for tool in body["tools"].as_array_mut().unwrap() {
            tool["strict"] = Value::Null;
        }
    }
    Ok(body)
}

pub(super) fn event(mut event: Value) -> Value {
    if event["type"] == "response.done" {
        event["type"] = json!("response.completed");
    }
    event
}

pub(super) fn listing(body: &Value) -> Result<Value, String> {
    let rows = body["data"]
        .as_array()
        .or_else(|| body["models"].as_array())
        .ok_or("ChatGPT model listing has no models array")?;
    let mut ids = HashSet::new();
    let mut models = Vec::new();
    for row in rows {
        if row["supported_in_api"] == false
            || matches!(row["visibility"].as_str(), Some("hidden" | "hide"))
        {
            continue;
        }
        let Some(id) = ["id", "slug"]
            .into_iter()
            .find_map(|field| row[field].as_str().filter(|id| !id.trim().is_empty()))
        else {
            continue;
        };
        if !ids.insert(id) {
            continue;
        }
        let mut entry = super::discovery::listing_entry(row, id).map_err(str::to_owned)?;
        if let Some(inputs) = row["input_modalities"].as_array() {
            let mut modalities = Vec::new();
            for input in inputs {
                if let Some(input) = input
                    .as_str()
                    .filter(|input| matches!(*input, "text" | "image"))
                {
                    if !modalities.contains(&input) {
                        modalities.push(input);
                    }
                }
            }
            if !modalities.is_empty() {
                entry["inputModalities"] = json!(modalities);
            }
        }
        models.push(entry);
    }
    Ok(json!({"models":models}))
}
