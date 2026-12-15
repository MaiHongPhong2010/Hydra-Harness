//! Read configured provider model listings without changing the saved catalog.

use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};

use super::{
    catalog::{listing_endpoint, valid_endpoint, Catalog},
    model::{Auth, Protocol},
    profile::PROVIDER_SETTINGS,
    session_log::MAX_SAFE_INTEGER,
};

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request {
    pub settings_ns: String,
    provider: Option<String>,
    #[serde(rename = "baseURL")]
    base_url: Option<String>,
    api: Option<String>,
    proxy: Option<String>,
    api_key: Option<String>,
}

impl Request {
    pub fn parse(payload: Value) -> Option<Self> {
        let request: Self = serde_json::from_value(payload).ok()?;
        (!request.settings_ns.is_empty()
            && [
                &request.provider,
                &request.base_url,
                &request.api,
                &request.api_key,
            ]
            .into_iter()
            .all(|value| value.as_ref().is_none_or(|text| !text.is_empty()))
            && request.proxy.as_ref().is_none_or(|text| {
                !text.is_empty() || request.settings_ns == super::deepseek::NAMESPACE
            }))
        .then_some(request)
    }

    pub fn uses_deepseek_account(&self) -> bool {
        self.settings_ns == super::deepseek_account_catalog::NAMESPACE
    }

    pub async fn run(&self, catalog: &Catalog, client: &Client) -> Result<Value, String> {
        if self.uses_deepseek_account() {
            if !catalog.deepseek_account_enabled() {
                return Err("The DeepSeek account provider is disabled. Add it in Models settings to use it.".into());
            }
            if self
                .provider
                .as_deref()
                .is_some_and(|provider| provider != super::catalog::DEEPSEEK_ACCOUNT)
                || self.base_url.is_some()
                || self.api.is_some()
                || self.proxy.is_some()
                || self.api_key.is_some()
            {
                return Err(
                    "DeepSeek discovery requires the saved account provider settings.".into(),
                );
            }
            return Ok(json!({"models":catalog.deepseek_account_entries()}));
        }
        if self.settings_ns == super::deepseek::NAMESPACE {
            if self
                .provider
                .as_deref()
                .is_some_and(|provider| provider != super::deepseek::PROVIDER)
                || self.api.is_some()
            {
                return Err("DeepSeek discovery requires its dedicated provider".into());
            }
            let provider = catalog
                .deepseek()
                .ok_or("the dedicated DeepSeek provider is unavailable")?;
            let (client, url, auth) = provider.discovery(
                self.base_url.as_deref(),
                self.proxy.as_deref(),
                self.api_key.as_deref(),
            )?;
            let body = fetch(&client, url, auth, Protocol::Completions).await?;
            let models = listing(&body)?;
            return Ok(json!({"models":models}));
        }
        if self.settings_ns == super::chatgpt::NAMESPACE {
            if self.provider.as_deref() != Some(super::chatgpt::PROVIDER)
                || self.base_url.is_some()
                || self.api.is_some()
                || self.proxy.is_some()
                || self.api_key.is_some()
            {
                return Err("ChatGPT discovery requires the saved account profile without draft transport overrides".into());
            }
            let probe = catalog
                .account_probe
                .as_ref()
                .map_err(|error| (*error).to_owned())?;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            let pool = std::sync::Arc::clone(&catalog.account_pool);
            let selected = tokio::task::spawn_blocking(move || pool.first())
                .await
                .map_err(|_| "ChatGPT account selection failed")?
                .map_err(|error| error.to_string())?;
            let lease = catalog
                .account_pool
                .lease(selected, deadline)
                .await
                .map_err(|error| error.to_string())?;
            let body = tokio::time::timeout_at(
                deadline,
                fetch(
                    client,
                    probe.listing.clone(),
                    Auth::AccountLease(std::sync::Arc::new(lease)),
                    Protocol::Codex,
                ),
            )
            .await
            .map_err(|_| "model listing deadline exceeded")??;
            return super::chatgpt::listing(&body);
        }
        if self.settings_ns != PROVIDER_SETTINGS
            || self
                .api
                .as_deref()
                .is_some_and(|api| Protocol::parse(api).is_none())
        {
            return Err("this provider protocol has no model listing in the native Host".into());
        }
        if self.proxy.is_some() {
            return Err("model discovery through an explicit proxy is unavailable".into());
        }
        let saved = self
            .provider
            .as_deref()
            .and_then(|provider| catalog.probe(provider));
        let protocol = self
            .api
            .as_deref()
            .and_then(Protocol::parse)
            .or_else(|| saved.map(|probe| probe.protocol))
            .unwrap_or(Protocol::Completions);
        let url = match &self.base_url {
            Some(base) => listing_endpoint(base)?,
            None => saved
                .map(|probe| probe.listing.clone())
                .ok_or("set a provider base URL to fetch models")?,
        };
        let auth = if let Some(key) = &self.api_key {
            Auth::supplied(key).map_err(|error| error.to_string())?
        } else if let Some(probe) =
            saved.filter(|probe| probe.listing == url && probe.protocol == protocol)
        {
            // A draft endpoint must not receive the secret saved for a different endpoint.
            probe.auth.clone()
        } else {
            Auth::Anonymous
        };
        let auth = auth.for_protocol(protocol);
        let body = if protocol == Protocol::Anthropic {
            tokio::time::timeout(
                Duration::from_secs(30),
                anthropic_pages(client, url.clone(), auth, protocol),
            )
            .await
            .map_err(|_| "model listing deadline exceeded")??
        } else {
            fetch(client, url.clone(), auth, protocol).await?
        };
        let mut models = listing(&body)?;
        enrich(&mut models, self.provider.as_deref(), &url, protocol);
        Ok(json!({"models":models}))
    }
}

async fn anthropic_pages(
    client: &Client,
    base: Url,
    auth: Auth,
    protocol: Protocol,
) -> Result<Value, String> {
    let mut url = base.clone();
    let mut cursors = HashSet::new();
    let mut entries = Vec::new();
    let mut bytes = 0;
    for _ in 0..32 {
        let page = fetch(client, url, auth.clone(), protocol).await?;
        bytes += page.to_string().len();
        if bytes > MAX_RESPONSE_BYTES {
            return Err("model listing exceeds the response size limit".into());
        }
        let rows = page["data"]
            .as_array()
            .ok_or("model listing has no data array")?;
        entries.extend(rows.iter().cloned());
        match page["has_more"].as_bool() {
            Some(false) => return Ok(json!({"data":entries})),
            Some(true) => {
                let cursor = page["last_id"]
                    .as_str()
                    .filter(|cursor| !cursor.is_empty() && cursor.len() <= 512)
                    .ok_or("invalid model listing cursor")?;
                if rows.is_empty() || !cursors.insert(cursor.to_owned()) {
                    return Err("model listing cursor did not advance".into());
                }
                url = base.clone();
                url.query_pairs_mut().append_pair("after_id", cursor);
            }
            None => return Err("model listing has no pagination status".into()),
        }
    }
    Err("model listing exceeds the page limit".into())
}

async fn fetch(client: &Client, url: Url, auth: Auth, protocol: Protocol) -> Result<Value, String> {
    let request = client
        .get(url)
        .header("accept", "application/json")
        .timeout(Duration::from_secs(30));
    let mut response = auth
        .send(protocol.headers(request))
        .await
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!(
            "model listing returned HTTP {}",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|bytes| bytes > MAX_RESPONSE_BYTES as u64)
    {
        return Err("model listing exceeds the response size limit".into());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "model listing read failed")?
    {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err("model listing exceeds the response size limit".into());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "model listing is not valid JSON".into())
}

fn listing(body: &Value) -> Result<Vec<Value>, &'static str> {
    let rows = body["data"]
        .as_array()
        .ok_or("model listing has no data array")?;
    let mut ids = HashSet::new();
    let mut models = Vec::new();
    for entry in rows {
        if entry["disabled"] == true
            || entry["enabled"] == false
            || entry["supported_in_api"] == false
            || matches!(entry["visibility"].as_str(), Some("hidden" | "hide"))
        {
            continue;
        }
        let Some(id) = entry["id"].as_str().filter(|id| !id.trim().is_empty()) else {
            continue;
        };
        if ids.contains(id) {
            continue;
        }
        let Ok(model) = listing_entry(entry, id) else {
            continue;
        };
        ids.insert(id);
        models.push(model);
    }
    if !rows.is_empty() && models.is_empty() {
        return Err("model listing contains no usable enabled models");
    }
    Ok(models)
}

/// Fill only missing labels and context from the same installed provider, listing and API.
fn enrich(models: &mut [Value], provider: Option<&str>, listing: &Url, protocol: Protocol) {
    let Some(provider) = provider else { return };
    for model in models {
        let Some(id) = model["id"].as_str() else {
            continue;
        };
        let Some(installed) = super::model_defaults::discovery_metadata(provider, id) else {
            continue;
        };
        if installed["id"].as_str() != Some(id)
            || installed["api"].as_str().and_then(Protocol::parse) != Some(protocol)
            || installed["baseUrl"]
                .as_str()
                .and_then(|base| listing_endpoint(base).ok())
                .as_ref()
                != Some(listing)
        {
            continue;
        }
        if model.get("name").is_none() {
            if let Some(name) = installed["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
            {
                model["name"] = json!(name);
            }
        }
        if model.get("contextWindow").is_none() {
            if let Some(context) = installed["contextWindow"]
                .as_u64()
                .filter(|n| (1..=MAX_SAFE_INTEGER).contains(n))
            {
                model["contextWindow"] = json!(context);
            }
        }
    }
}

pub(super) fn listing_entry(entry: &Value, id: &str) -> Result<Value, &'static str> {
    let mut model = json!({"id":id});
    if let Some(name) = ["name", "display_name"]
        .into_iter()
        .find_map(|key| entry[key].as_str().filter(|label| !label.is_empty()))
    {
        model["name"] = json!(name);
    }
    for (field, candidates) in [
        (
            "contextWindow",
            &["context_window", "context_length", "max_input_tokens"][..],
        ),
        ("maxTokens", &["max_output_tokens", "max_tokens"][..]),
    ] {
        if let Some(value) = candidates.iter().find_map(|key| {
            entry[*key]
                .as_u64()
                .filter(|n| (1..=MAX_SAFE_INTEGER).contains(n))
        }) {
            model[field] = json!(value);
        }
    }
    if let Some(value) = [
        "supported_endpoints",
        "supported_endpoint_types",
        "endpoints",
    ]
    .into_iter()
    .find_map(|key| entry.get(key))
    {
        let values = value
            .as_array()
            .filter(|rows| !rows.is_empty())
            .ok_or("model listing contains invalid endpoint metadata")?;
        let mut endpoints = Vec::new();
        for value in values {
            let path = value
                .as_str()
                .ok_or("model listing contains invalid endpoint metadata")?
                .trim()
                .trim_start_matches('/');
            let path = path.strip_prefix("v1/").unwrap_or(path);
            let path = match path {
                "chat-completion" | "chat-completions" => "chat/completions",
                "image-generation" => "images/generations",
                "image-edit" => "images/edits",
                "video-generation" => "videos",
                path => path,
            };
            if !valid_endpoint(path) {
                return Err("model listing contains invalid endpoint metadata");
            }
            if !endpoints.contains(&path) {
                endpoints.push(path);
            }
        }
        model["endpoints"] = json!(endpoints);
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_or_disabled_entries_leave_valid_siblings_in_endpoint_order() {
        let models = listing(&json!({"data":[
            null, 7, {}, {"id":" "},
            {"id":"disabled","disabled":true},
            {"id":"inactive","enabled":false},
            {"id":"unavailable","supported_in_api":false},
            {"id":"hidden","visibility":"hidden"},
            {"id":"bad-path","endpoints":["https://outside.invalid/models"]},
            {"id":"good","display_name":"Live Good","context_length":8192},
            {"id":"bad-shape","supported_endpoints":{}},
            {"id":"second","supported_endpoint_types":["/v1/chat-completions","chat/completions","future/job"]}
        ]})).unwrap();
        assert_eq!(
            models,
            vec![
                json!({"id":"good","name":"Live Good","contextWindow":8192}),
                json!({"id":"second","endpoints":["chat/completions","future/job"]})
            ]
        );
    }

    #[test]
    fn only_an_admitted_row_reserves_its_duplicate_id() {
        let models = listing(&json!({"data":[
            {"id":"same","supported_endpoints":[]},
            {"id":"same","disabled":true},
            {"id":"same","name":"Valid later row","supported_endpoints":["/v1/image-generation"]},
            {"id":"same","name":"Later duplicate"},
            {"id":"last"}
        ]}))
        .unwrap();
        assert_eq!(
            models,
            vec![
                json!({"id":"same","name":"Valid later row","endpoints":["images/generations"]}),
                json!({"id":"last"})
            ]
        );
    }

    #[test]
    fn empty_listings_remain_empty_but_unusable_nonempty_listings_fail() {
        assert_eq!(listing(&json!({"data":[]})).unwrap(), Vec::<Value>::new());
        for body in [
            Value::Null,
            json!({}),
            json!({"data":null}),
            json!({"data":{}}),
            json!({"data":[{},null,7,{"id":""}]}),
            json!({"data":[{"id":"disabled","disabled":true}]}),
            json!({"data":[{"id":"inactive","enabled":false}]}),
            json!({"data":[{"id":"hidden","visibility":"hide"}]}),
            json!({"data":[{"id":"unavailable","supported_in_api":false}]}),
            json!({"data":[{"id":"bad","supported_endpoints":[false]}]}),
        ] {
            assert!(listing(&body).is_err(), "unexpected usable listing: {body}");
        }
    }

    #[test]
    fn listing_capacity_uses_only_positive_safe_values_reported_by_the_endpoint() {
        let models = listing(&json!({"data":[
            {"id":"explicit","context_window":0,"context_length":8192,
             "max_output_tokens":-1,"max_tokens":128},
            {"id":"unset","context_length":9007199254740992_u64,
             "max_tokens":0,"max_output_tokens":1.5},
            {"id":"unreported"}
        ]}))
        .unwrap();
        assert_eq!(
            models,
            vec![
                json!({"id":"explicit","contextWindow":8192,"maxTokens":128}),
                json!({"id":"unset"}),
                json!({"id":"unreported"})
            ]
        );
    }

    #[test]
    fn exact_installed_transport_enriches_only_missing_name_and_context() {
        let mut models = vec![
            json!({"id":"gpt-4o"}),
            json!({"id":"not-an-installed-model"}),
        ];
        let protocol = Protocol::parse("openai-responses").unwrap();
        let url = listing_endpoint("https://api.openai.com/v1").unwrap();
        enrich(&mut models, Some("openai"), &url, protocol);
        let installed =
            super::super::model_defaults::discovery_metadata("openai", "gpt-4o").unwrap();
        assert_eq!(
            models[0],
            json!({"id":"gpt-4o","name":installed["name"],
            "contextWindow":installed["contextWindow"]})
        );
        assert_eq!(models[1], json!({"id":"not-an-installed-model"}));
        assert!(models[0].get("maxTokens").is_none());

        let mut advertised =
            vec![json!({"id":"gpt-4o","name":"Live name","contextWindow":4096,"maxTokens":256})];
        let original = advertised.clone();
        enrich(&mut advertised, Some("openai"), &url, protocol);
        assert_eq!(advertised, original);
    }

    #[test]
    fn custom_destinations_other_protocols_and_provider_aliases_receive_no_installed_metadata() {
        for (provider, base, api) in [
            (
                Some("openai"),
                "https://custom.invalid/v1",
                "openai-responses",
            ),
            (
                Some("openai"),
                "https://api.openai.com/other/v1",
                "openai-responses",
            ),
            (
                Some("openai"),
                "https://api.openai.com/v1",
                "openai-completions",
            ),
            (
                Some("custom-openai"),
                "https://api.openai.com/v1",
                "openai-responses",
            ),
            (None, "https://api.openai.com/v1", "openai-responses"),
        ] {
            let mut models = vec![json!({"id":"gpt-4o"})];
            enrich(
                &mut models,
                provider,
                &listing_endpoint(base).unwrap(),
                Protocol::parse(api).unwrap(),
            );
            assert_eq!(
                models,
                vec![json!({"id":"gpt-4o"})],
                "{provider:?} {base} {api}"
            );
        }
    }
}
