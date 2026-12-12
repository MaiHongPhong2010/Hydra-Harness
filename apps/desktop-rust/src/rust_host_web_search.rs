//! Search provider protocols, bounded JSON mapping, and deterministic multi-query assembly.

use super::{aborted, cancelled, check_cancel, config, http, trimmed, Config, Error, SearchArgs};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE, USER_AGENT},
    Client, Method, Url,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    time::Duration,
};
use tokio::sync::watch;

// Legacy search APIs declare no response-byte setting. Bound hostile upstream JSON independently of output caps.
const MAX_LEGACY_JSON: usize = 32 * 1024 * 1024;

enum Mapping {
    Http(Box<config::HttpSearch>),
    DeepSeek,
    Exa,
    Perplexity,
}
pub struct Plan {
    provider: String,
    url: Url,
    method: Method,
    headers: HeaderMap,
    backup_headers: Vec<HeaderMap>,
    body: Value,
    map: Mapping,
    timeout: Duration,
    max_bytes: usize,
    keys: Vec<String>,
    backup_models: Vec<String>,
    record: Option<Value>,
    legacy: bool,
}

fn registered(config: &Config, id: &str) -> bool {
    config.enabled.web
        && match id {
            "deepseek-official" => config.enabled.deepseek,
            "exa" => config.enabled.exa,
            "perplexity" => config.enabled.perplexity,
            _ => config.enabled.http_search && config.http_provider(id).is_some(),
        }
}
fn available(config: &Config, keys: &BTreeMap<String, String>, id: &str) -> bool {
    match id {
        "deepseek-official" => Url::parse(&config.deepseek.base_url).is_ok(),
        "exa" => {
            config
                .exa
                .api_key
                .as_ref()
                .is_some_and(|key| !key.is_empty())
                || keys.contains_key("EXA_API_KEY")
        }
        "perplexity" => {
            config
                .perplexity
                .api_key
                .as_ref()
                .is_some_and(|key| !key.is_empty())
                || keys.contains_key("PERPLEXITY_API_KEY")
        }
        _ => config
            .http_provider(id)
            .is_some_and(|settings| !settings.endpoint.is_empty()),
    }
}

pub fn selection(
    config: &Config,
    keys: &BTreeMap<String, String>,
    probe: Option<&str>,
) -> Result<Vec<String>, Error> {
    if let Some(id) = probe.or_else(|| {
        config
            .service
            .require_search_selection
            .then_some(config.search.provider.as_str())
    }) {
        if !registered(config, id) || !available(config, keys, id) {
            return Err(Error::search(id, "CONFIG_ERROR", None));
        }
        return Ok(vec![id.into()]);
    }
    if let Some(primary) = &config.service.search_provider {
        let ids = std::iter::once(primary)
            .chain(config.service.search_fallback_providers.iter())
            .cloned()
            .collect::<Vec<_>>();
        if ids.iter().any(|id| !registered(config, id)) {
            return Err(Error::new(
                "WEB_PROVIDER_CONFIGURED_MISSING",
                "Configured search provider is not registered.",
            ));
        }
        return Ok(ids);
    }
    let ids = ["deepseek-official"]
        .into_iter()
        .chain(config.http_providers().map(|(id, _)| id))
        .chain(["exa", "perplexity"])
        .filter(|id| registered(config, id) && available(config, keys, id))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    match ids.len() {
        0 => Err(Error::new(
            "WEB_PROVIDER_UNAVAILABLE",
            "no usable web provider is registered",
        )),
        1 => Ok(ids),
        _ => Err(Error::new(
            "WEB_PROVIDER_AMBIGUOUS",
            "multiple usable web providers are registered; configure one explicitly",
        )),
    }
}

fn header(headers: &mut HeaderMap, name: &str, value: &str, provider: &str) -> Result<(), Error> {
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| Error::search(provider, "CONFIG_ERROR", None))?;
    let value =
        HeaderValue::from_str(value).map_err(|_| Error::search(provider, "CONFIG_ERROR", None))?;
    headers.insert(name, value);
    Ok(())
}
fn key<'a>(
    keys: &'a BTreeMap<String, String>,
    reference: &str,
    provider: &str,
) -> Result<&'a str, Error> {
    keys.get(reference)
        .filter(|value| !value.is_empty())
        .map(String::as_str)
        .ok_or_else(|| Error::search(provider, "CONFIG_ERROR", None))
}

fn set_primary_auth<'a>(
    plan: &mut Plan,
    values: impl Iterator<Item = &'a str>,
    set: impl Fn(&mut HeaderMap, &str, &str) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut seen = HashSet::new();
    for value in values.filter(|value| !value.is_empty() && seen.insert(*value)) {
        let mut headers = plan.headers.clone();
        set(&mut headers, value, &plan.provider)?;
        plan.backup_headers.push(headers);
        plan.keys.push(value.into());
    }
    if plan.backup_headers.is_empty() {
        return Err(Error::search(&plan.provider, "CONFIG_ERROR", None));
    }
    plan.headers = plan.backup_headers.remove(0);
    Ok(())
}
fn endpoint(value: &str, provider: &str, base: bool) -> Result<Url, Error> {
    let url = Url::parse(value).map_err(|_| Error::search(provider, "CONFIG_ERROR", None))?;
    if !["http", "https"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || base && url.query().is_some()
    {
        return Err(Error::search(provider, "CONFIG_ERROR", None));
    }
    Ok(url)
}
fn put(target: &mut Value, path: &str, value: Option<Value>) -> Result<(), Error> {
    if path.is_empty() {
        return Ok(());
    }
    let Some(value) = value else {
        return Ok(());
    };
    let parts = config::path_parts(path)?;
    let mut cursor = target;
    for part in &parts[..parts.len() - 1] {
        if !cursor[*part].is_object() {
            cursor[*part] = json!({});
        }
        cursor = &mut cursor[*part];
    }
    cursor[parts[parts.len() - 1]] = value;
    Ok(())
}
fn at<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return None;
    }
    let mut cursor = value;
    for part in path.split('.') {
        cursor = cursor.as_object()?.get(part)?;
    }
    Some(cursor)
}

pub fn plan(
    config: &Config,
    keys: &BTreeMap<String, String>,
    id: &str,
    query: &str,
    args: &SearchArgs,
    max: usize,
    service_timeout_ms: Option<u64>,
) -> Result<Plan, Error> {
    if !available(config, keys, id) {
        let mut error = Error::new(
            "WEB_PROVIDER_CONFIGURED_UNAVAILABLE",
            "Configured search provider is unavailable.",
        );
        error.retryable = true;
        return Err(error);
    }
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    let mut plan = Plan {
        provider: id.into(),
        url: Url::parse("https://invalid.invalid").unwrap(),
        method: Method::POST,
        headers,
        backup_headers: vec![],
        body: Value::Null,
        map: Mapping::DeepSeek,
        timeout: Duration::from_millis(config.search.timeout_ms),
        max_bytes: MAX_LEGACY_JSON,
        keys: vec![],
        backup_models: vec![],
        record: None,
        legacy: false,
    };
    match id {
        "serper" | "firecrawl" | "tinyfish" | "custom" => {
            let settings = config
                .http_provider(id)
                .ok_or_else(|| Error::search(id, "CONFIG_ERROR", None))?;
            settings.validate()?;
            plan.url = endpoint(&settings.endpoint, id, false)?;
            plan.method = if settings.method == "GET" {
                Method::GET
            } else {
                Method::POST
            };
            plan.timeout = Duration::from_millis(settings.timeout_ms);
            plan.max_bytes = settings.max_response_bytes;
            let refs = config::object_json(&settings.header_refs, true)?;
            for (name, reference) in refs.as_object().unwrap() {
                let value = key(keys, reference.as_str().unwrap(), id)?;
                header(&mut plan.headers, name, value, id)?;
                plan.keys.push(value.into());
            }
            if settings.auth != "none" {
                let name = if settings.auth == "bearer" {
                    "Authorization"
                } else {
                    &settings.auth_header
                };
                let values = std::iter::once(&settings.api_key_env)
                    .chain(&settings.api_key_fallback_envs)
                    .filter_map(|reference| keys.get(reference).map(String::as_str));
                set_primary_auth(&mut plan, values, |headers, value, id| {
                    if settings.auth == "bearer" {
                        header(headers, name, &format!("Bearer {value}"), id)
                    } else {
                        header(headers, name, value, id)
                    }
                })?;
            }
            plan.body = config::object_json(&settings.static_body, false)?;
            put(&mut plan.body, &settings.query_field, Some(json!(query)))?;
            put(
                &mut plan.body,
                &settings.limit_field,
                Some(json!(max.min(settings.max_results))),
            )?;
            put(
                &mut plan.body,
                &settings.country_field,
                args.country.as_ref().map(|value| json!(value)),
            )?;
            put(
                &mut plan.body,
                &settings.language_field,
                args.language.as_ref().map(|value| json!(value)),
            )?;
            put(&mut plan.body, &settings.type_field, Some(json!("web")))?;
            if plan.method == Method::GET {
                for (name, value) in plan.body.as_object().unwrap() {
                    let encoded = value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string());
                    let mut pairs = plan
                        .url
                        .query_pairs()
                        .filter(|(key, _)| key != name)
                        .map(|(key, value)| (key.into_owned(), value.into_owned()))
                        .collect::<Vec<_>>();
                    pairs.push((name.clone(), encoded));
                    plan.url.query_pairs_mut().clear().extend_pairs(pairs);
                }
            }
            plan.map = Mapping::Http(Box::new(settings.clone()));
        }
        "deepseek-official" => {
            let settings = &config.deepseek;
            endpoint(&settings.base_url, id, true)?;
            let primary = settings
                .api_key
                .as_deref()
                .filter(|value| !value.is_empty())
                .or_else(|| keys.get(&settings.api_key_env).map(String::as_str));
            header(
                &mut plan.headers,
                "anthropic-version",
                &settings.api_version,
                id,
            )?;
            let values = primary.into_iter().chain(
                settings
                    .api_key_fallback_envs
                    .iter()
                    .filter_map(|reference| keys.get(reference).map(String::as_str)),
            );
            set_primary_auth(&mut plan, values, |headers, value, id| {
                header(headers, "x-api-key", value, id)?;
                header(headers, "authorization", &format!("Bearer {value}"), id)
            })?;
            plan.url = endpoint(&format!("{}/messages", settings.base_url), id, true)?;
            let mut text = format!("Perform a web search for the query: {query}");
            if let Some(country) = &args.country {
                text.push_str(&format!("\nSearch country: {country}."));
            }
            if let Some(language) = &args.language {
                text.push_str(&format!("\nSearch language: {language}."));
            }
            plan.body = json!({"model":settings.model,"max_tokens":settings.max_tokens,"messages":[{"role":"user","content":[{"type":"text","text":text}]}],
                "tools":[{"type":"web_search_20250305","name":"web_search","max_uses":settings.max_uses}]});
            plan.record = Some(
                json!({"endpoint":plan.url.as_str(),"apiVersion":settings.api_version,"body":plan.body}),
            );
            let mut seen = HashSet::from([settings.model.as_str()]);
            plan.backup_models = settings
                .model_fallbacks
                .iter()
                .filter(|model| seen.insert(model.as_str()))
                .cloned()
                .collect();
        }
        "exa" => {
            let settings = &config.exa;
            let value = settings
                .api_key
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(Ok)
                .unwrap_or_else(|| key(keys, "EXA_API_KEY", id))?;
            header(
                &mut plan.headers,
                "authorization",
                &format!("Bearer {value}"),
                id,
            )?;
            plan.keys.push(value.into());
            plan.url = endpoint(&format!("{}/search", settings.base_url), id, false)?;
            plan.body = json!({"query":query,"type":settings.search_type,"numResults":max,"contents":{"highlights":{"highlightsPerUrl":settings.highlights_per_result}}});
            plan.map = Mapping::Exa;
            plan.legacy = true;
        }
        "perplexity" => {
            let settings = &config.perplexity;
            let value = settings
                .api_key
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(Ok)
                .unwrap_or_else(|| key(keys, "PERPLEXITY_API_KEY", id))?;
            header(
                &mut plan.headers,
                "authorization",
                &format!("Bearer {value}"),
                id,
            )?;
            plan.keys.push(value.into());
            plan.url = endpoint(
                &format!("{}/chat/completions", settings.base_url),
                id,
                false,
            )?;
            plan.body = json!({"model":settings.model,"max_tokens":settings.max_tokens,"messages":[{"role":"user","content":query}]});
            if let Some(recency) = &settings.search_recency {
                plan.body["search_recency_filter"] = json!(recency);
            }
            plan.map = Mapping::Perplexity;
            plan.legacy = true;
        }
        _ => return Err(Error::search(id, "CONFIG_ERROR", None)),
    }
    if !matches!(plan.map, Mapping::Http(_)) {
        plan.headers
            .insert(USER_AGENT, HeaderValue::from_static("hydra-harness/0.0.1"));
    }
    if let Some(timeout) = service_timeout_ms {
        plan.timeout = plan.timeout.min(Duration::from_millis(timeout));
    }
    Ok(plan)
}

impl Plan {
    fn failure(&self, code: &'static str, status: Option<u16>) -> Error {
        if self.legacy {
            let mut error = Error::new(
                "WEB_PROVIDER_ERROR",
                format!(
                    "{} search provider failed{}.",
                    self.provider,
                    status.map_or(String::new(), |value| format!(" (HTTP {value})"))
                ),
            );
            error.retryable = true;
            error.status_code = status;
            error.provider = Some(self.provider.clone());
            error
        } else {
            Error::search(&self.provider, code, status)
        }
    }
    async fn send<F, Fut>(&self, signal: &watch::Receiver<bool>, record: &F) -> Result<Value, Error>
    where
        F: Fn(Value) -> Fut + Sync,
        Fut: Future<Output = Result<(), Error>>,
    {
        let mut failure = None;
        for headers in std::iter::once(&self.headers).chain(&self.backup_headers) {
            for model in std::iter::once(None).chain(self.backup_models.iter().map(Some)) {
                let mut body = self.body.clone();
                let mut entry = self.record.clone();
                if let Some(model) = model {
                    body["model"] = json!(model);
                    if let Some(entry) = &mut entry {
                        entry["body"] = body.clone();
                    }
                }
                let result = self
                    .send_attempt(headers, &body, entry, signal, record)
                    .await;
                match result {
                    Err(error) if matches!(error.status_code, Some(401 | 402 | 403 | 429)) => {
                        failure = Some(error);
                        break;
                    }
                    Err(error)
                        if error.status_code == Some(404) && self.backup_models.last() != model =>
                    {
                        failure = Some(error);
                    }
                    result => return result,
                }
            }
        }
        Err(failure.expect("each configured credential has an attempt"))
    }

    async fn send_attempt<F, Fut>(
        &self,
        headers: &HeaderMap,
        body: &Value,
        entry: Option<Value>,
        signal: &watch::Receiver<bool>,
        record: &F,
    ) -> Result<Value, Error>
    where
        F: Fn(Value) -> Fut + Sync,
        Fut: Future<Output = Result<(), Error>>,
    {
        check_cancel(signal)?;
        if let Some(request) = entry {
            record(request).await?;
        }
        check_cancel(signal)?;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| self.failure("NETWORK_ERROR", None))?;
        let mut request = client
            .request(self.method.clone(), self.url.clone())
            .headers(headers.clone())
            .timeout(self.timeout);
        if self.method == Method::POST {
            request = request.json(body);
        }
        let mut cancel = signal.clone();
        let response = tokio::select! {biased;_=cancelled(&mut cancel)=>return Err(aborted()),result=request.send()=>result.map_err(|error|self.failure(if error.is_timeout(){"TIMEOUT"}else{"NETWORK_ERROR"},None))?};
        let status = response.status().as_u16();
        if response.status().is_redirection() {
            return Err(self.failure("NETWORK_ERROR", None));
        }
        if !response.status().is_success() {
            return Err(self.failure(
                match status {
                    401 | 403 => "AUTH_ERROR",
                    402 | 429 => "RATE_LIMITED",
                    500.. => "NETWORK_ERROR",
                    _ => "CONFIG_ERROR",
                },
                Some(status),
            ));
        }
        let body = http::read(response, self.max_bytes, false, signal)
            .await
            .map_err(|error| {
                if error.code == "WEB_ABORTED" {
                    error
                } else {
                    self.failure(
                        match error.code {
                            "WEB_FETCH_TOO_LARGE" | "WEB_UNSUPPORTED_CONTENT_TYPE" => {
                                "INVALID_RESPONSE"
                            }
                            "WEB_FETCH_TIMEOUT" => "TIMEOUT",
                            _ => "NETWORK_ERROR",
                        },
                        Some(status),
                    )
                }
            })?;
        let payload: Value = serde_json::from_slice(&body.bytes)
            .map_err(|_| self.failure("INVALID_RESPONSE", Some(status)))?;
        let mut result = self
            .map(&payload)
            .map_err(|_| self.failure("INVALID_RESPONSE", Some(status)))?;
        let mut seen = HashSet::new();
        let sources = result["sources"]
            .as_array_mut()
            .ok_or_else(|| self.failure("INVALID_RESPONSE", Some(status)))?;
        sources.retain(|source| {
            source["url"]
                .as_str()
                .is_some_and(|url| seen.insert(normalized_url(url)))
        });
        for source in sources {
            source["provider"] = json!(self.provider);
        }
        let serialized = result.to_string();
        if self.keys.iter().any(|key| serialized.contains(key)) {
            return Err(self.failure("INVALID_RESPONSE", Some(status)));
        }
        Ok(result)
    }

    fn map(&self, payload: &Value) -> Result<Value, ()> {
        let mut sources = Vec::new();
        let mut result = json!({"sources":[],"truncated":false});
        match &self.map {
            Mapping::Http(config) => {
                for item in at(payload, &config.results_path)
                    .and_then(Value::as_array)
                    .ok_or(())?
                {
                    let url = at(item, &config.url_field)
                        .and_then(Value::as_str)
                        .ok_or(())?;
                    let parsed = Url::parse(url).map_err(|_| ())?;
                    if !["http", "https"].contains(&parsed.scheme()) {
                        return Err(());
                    }
                    let mut source = json!({"url":url});
                    for (key, path) in [
                        ("title", &config.title_field),
                        ("snippet", &config.snippet_field),
                        ("publishedAt", &config.published_at_field),
                    ] {
                        if let Some(value) = at(item, path).filter(|value| !value.is_null()) {
                            source[key] = json!(value.as_str().ok_or(())?);
                        }
                    }
                    for (key, path) in [
                        ("score", &config.score_field),
                        ("position", &config.position_field),
                    ] {
                        if let Some(value) = at(item, path) {
                            if !value.is_number() {
                                return Err(());
                            }
                            source[key] = value.clone();
                        }
                    }
                    sources.push(source);
                }
            }
            Mapping::Exa => {
                for item in array_or_empty(payload, "results")? {
                    let highlights = item
                        .get("highlights")
                        .filter(|value| !value.is_null())
                        .map(|value| value.as_array().ok_or(()))
                        .transpose()?;
                    let Some(snippet) = highlights.and_then(|array| {
                        array
                            .iter()
                            .filter_map(Value::as_str)
                            .find(|text| !trimmed(text).is_empty())
                    }) else {
                        continue;
                    };
                    let mut source =
                        json!({"url":item["url"].as_str().ok_or(())?,"snippet":snippet});
                    for (key, field) in [("title", "title"), ("publishedAt", "publishedDate")] {
                        if let Some(text) = item[field].as_str().filter(|text| !text.is_empty()) {
                            source[key] = json!(text);
                        }
                    }
                    sources.push(source);
                }
            }
            Mapping::Perplexity => {
                if let Some(content) = payload["choices"][0]["message"]["content"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                {
                    result["content"] = json!(content);
                }
                if let Some(items) = payload.get("search_results") {
                    for item in items.as_array().ok_or(())? {
                        let mut source = json!({"url":item["url"].as_str().ok_or(())?});
                        for (key, field) in [
                            ("title", "title"),
                            ("snippet", "snippet"),
                            ("publishedAt", "date"),
                        ] {
                            if let Some(text) = item[field].as_str().filter(|text| !text.is_empty())
                            {
                                source[key] = json!(text);
                            }
                        }
                        sources.push(source);
                    }
                } else {
                    for url in array_or_empty(payload, "citations")? {
                        sources.push(json!({"url":url.as_str().ok_or(())?}));
                    }
                }
            }
            Mapping::DeepSeek => {
                let blocks = array_or_empty(payload, "content")?;
                let mut snippets = BTreeMap::new();
                let mut found = false;
                for block in blocks.iter().filter(|block| block["type"] == "text") {
                    for cite in array_or_empty(block, "citations")? {
                        if let (Some(url), Some(text)) = (
                            cite["url"].as_str().filter(|value| !value.is_empty()),
                            cite["cited_text"]
                                .as_str()
                                .filter(|value| !value.is_empty()),
                        ) {
                            snippets.entry(url).or_insert(text);
                        }
                    }
                }
                let mut seen = HashSet::new();
                for block in blocks
                    .iter()
                    .filter(|block| block["type"] == "web_search_tool_result")
                {
                    found = true;
                    for item in array_or_empty(block, "content")? {
                        if item["type"] != "web_search_result" {
                            continue;
                        }
                        let url = item["url"].as_str().ok_or(())?;
                        if url.is_empty() || !seen.insert(url) {
                            continue;
                        }
                        let mut source = json!({"url":url});
                        for (key, field) in [("title", "title"), ("publishedAt", "page_age")] {
                            if let Some(text) =
                                item[field].as_str().filter(|value| !value.is_empty())
                            {
                                source[key] = json!(text);
                            }
                        }
                        if let Some(snippet) = snippets.get(url) {
                            source["snippet"] = json!(snippet);
                        }
                        sources.push(source);
                    }
                }
                if !found {
                    return Err(());
                }
            }
        }
        if let Mapping::Http(config) = &self.map {
            if config.limit_field.is_empty() && sources.len() > config.max_results {
                sources.truncate(config.max_results);
                result["truncated"] = json!(true);
            }
        }
        result["sources"] = json!(sources);
        Ok(result)
    }
}

fn array_or_empty<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], ()> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(array)) => Ok(array),
        _ => Err(()),
    }
}

pub async fn run_candidates<F, Fut>(
    candidates: &[Result<Plan, Error>],
    signal: &watch::Receiver<bool>,
    record: &F,
) -> Result<Value, Error>
where
    F: Fn(Value) -> Fut + Sync,
    Fut: Future<Output = Result<(), Error>>,
{
    let mut failure = None;
    for candidate in candidates {
        check_cancel(signal)?;
        let result = match candidate {
            Ok(plan) => plan.send(signal, record).await,
            Err(error) => Err(error.clone()),
        };
        match result {
            Ok(result) => return Ok(result),
            Err(error) if error.retryable => failure = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(failure.unwrap_or_else(|| Error::config("No search provider configured.")))
}

pub fn normalized_url(value: &str) -> String {
    let Ok(mut url) = Url::parse(value) else {
        return value.into();
    };
    url.set_fragment(None);
    let tracking = |key: &str| {
        let key = key.to_ascii_lowercase();
        key.strip_prefix("utm_").is_some_and(|suffix| {
            !suffix.is_empty() && !suffix.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
        }) || ["fbclid", "gclid", "dclid", "msclkid"].contains(&key.as_str())
    };
    if !url.query_pairs().any(|(key, _)| tracking(&key)) {
        return url.into();
    }
    let pairs = url
        .query_pairs()
        .filter(|(key, _)| !tracking(key))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    if pairs.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
    url.into()
}

pub fn merge(queries: &[String], mut results: Vec<Value>, max: usize) -> Value {
    for result in &mut results {
        let sources = result["sources"].as_array_mut().unwrap();
        if sources.len() > max {
            sources.truncate(max);
            result["truncated"] = json!(true);
        }
    }
    if results.len() == 1 {
        return results.pop().unwrap();
    }
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    let mut dropped = false;
    let ranks = results
        .iter()
        .map(|result| result["sources"].as_array().unwrap().len())
        .max()
        .unwrap_or(0);
    'ranks: for rank in 0..ranks {
        for result in &results {
            if let Some(source) = result["sources"].get(rank) {
                if seen.insert(normalized_url(source["url"].as_str().unwrap())) {
                    if sources.len() == max {
                        dropped = true;
                        break 'ranks;
                    }
                    sources.push(source.clone());
                }
            }
        }
    }
    let answers = results
        .iter()
        .zip(queries)
        .filter_map(|(result, query)| {
            result["content"]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(|value| format!("### {query}\n\n{value}"))
        })
        .collect::<Vec<_>>();
    let mut result = json!({"sources":sources,"truncated":dropped||results.iter().any(|result|result["truncated"]==true)});
    if !answers.is_empty() {
        result["content"] = json!(answers.join("\n\n"));
    }
    result
}

pub fn format(result: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(content) = result["content"].as_str().filter(|value| !value.is_empty()) {
        parts.push(content.into());
    }
    let sources = result["sources"].as_array().unwrap();
    if !sources.is_empty() {
        let lines = sources
            .iter()
            .map(|source| {
                let url = source["url"].as_str().unwrap();
                let label = source["title"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        Url::parse(url)
                            .ok()
                            .and_then(|url| url.host_str().map(str::to_owned))
                            .unwrap_or_else(|| url.into())
                    });
                let mut metadata = Vec::new();
                if let Some(text) = source["snippet"].as_str().filter(|value| !value.is_empty()) {
                    metadata.push(text.into());
                }
                if let Some(date) = source["publishedAt"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                {
                    metadata.push(format!("({date})"));
                }
                format!(
                    "- [{label}]({url}){}",
                    if metadata.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", metadata.join(" "))
                    }
                )
            })
            .collect::<Vec<_>>();
        parts.push(format!("Sources:\n{}", lines.join("\n")));
    } else if parts.is_empty() {
        parts.push("No results found.".into());
    }
    if result["truncated"] == true {
        parts.push(format!(
            "(Showing the first {} sources. Refine the query for more.)",
            sources.len()
        ));
    }
    parts.push("Cite the relevant URLs above as markdown links in your answer.".into());
    parts.join("\n\n")
}

pub fn descriptors(config: &Config) -> Value {
    let capabilities =
        json!({"web":true,"images":false,"news":false,"videos":false,"academic":false});
    let mut providers = Vec::new();
    if config.enabled.web && config.enabled.deepseek {
        providers.push(json!({"id":"deepseek-official","displayName":"DeepSeek","configurable":true,"capabilities":capabilities,
        "settingsNs":"web-search-deepseek","credentialRef":"DEEPSEEK_API_KEY","fields":[
            {"key":"model","label":"Search Model","kind":"text"},{"key":"maxUses","label":"Max Server Searches","kind":"number"},
        {"key":"modelFallbacks","label":"Fallback Search Models","kind":"text","advanced":true,"hint":"Enter model IDs separated by commas, in the order Hydra should try them."},
            {"key":"maxTokens","label":"Max Output Tokens","kind":"number"},{"key":"baseURL","label":"Endpoint","kind":"text","advanced":true},
            {"key":"apiKeyEnv","label":"Credential Reference","kind":"text","advanced":true}]}));
    }
    if config.enabled.web && config.enabled.http_search {
        let mut fields = Vec::new();
        for (key, label, kind) in [
            ("displayName", "Provider Name", "text"),
            ("endpoint", "Endpoint", "text"),
            ("method", "HTTP Method", "select"),
            ("auth", "Authentication", "select"),
            ("authHeader", "API Key / Custom Header Name", "text"),
            ("queryField", "Query Field", "text"),
            ("limitField", "Limit Field", "text"),
            ("resultsPath", "Results Path", "text"),
            ("titleField", "Title Field", "text"),
            ("urlField", "URL Field", "text"),
            ("snippetField", "Snippet Field", "text"),
            ("maxResults", "Provider Result Limit", "number"),
            ("timeoutMs", "Provider Timeout (ms)", "number"),
            ("maxResponseBytes", "Maximum Response Bytes", "number"),
            ("headerRefs", "Custom Headers", "json"),
            ("staticBody", "Static Request JSON", "json"),
            ("countryField", "Country Field", "text"),
            ("languageField", "Language Field", "text"),
            ("typeField", "Search Type Field", "text"),
            ("dateField", "Date Field", "text"),
            ("publishedAtField", "Published Date Mapping", "text"),
            ("scoreField", "Score Mapping", "text"),
            ("apiKeyEnv", "Credential Reference", "text"),
        ] {
            let mut field = json!({"key":key,"label":label,"kind":kind});
            if key == "method" {
                field["options"] = json!(["POST", "GET"]);
            }
            if key == "auth" {
                field["options"] = json!(["none", "bearer", "api_key_header", "custom_header"]);
            }
            if fields.len() >= 12 {
                field["advanced"] = json!(true);
            }
            if key == "headerRefs" {
                field["hint"]=json!("JSON mapping header names to credential references; store values through Credentials.");
            }
            if key == "staticBody" {
                field["hint"] = json!("Non-secret request fields only.");
            }
            fields.push(field);
        }
        for (id, name, reference) in [
            ("serper", "Serper.dev", "SERPER_API_KEY"),
            ("firecrawl", "Firecrawl", "FIRECRAWL_API_KEY"),
            ("tinyfish", "TinyFish", "TINYFISH_API_KEY"),
            ("custom", "Other", "CUSTOM_SEARCH_API_KEY"),
        ] {
            let controls = fields
                .iter()
                .filter(|field| {
                    id == "custom"
                        || ["maxResults", "apiKeyEnv", "timeoutMs", "maxResponseBytes"]
                            .contains(&field["key"].as_str().unwrap())
                })
                .cloned()
                .collect::<Vec<_>>();
            providers.push(json!({"id":id,"displayName":name,"configurable":true,"capabilities":capabilities,"settingsNs":format!("web-search-{id}"),"credentialRef":reference,"fields":controls}));
        }
    }
    json!({"providers":providers})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(sections: &[(&str, Value)]) -> Config {
        Config::parse(
            &sections
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
            &super::super::Enabled {
                exa: true,
                perplexity: true,
                ..Default::default()
            },
        )
        .unwrap()
    }
    fn args() -> SearchArgs {
        SearchArgs {
            queries: vec!["topic".into()],
            country: Some("vn".into()),
            language: Some("vi".into()),
        }
    }

    #[test]
    fn provider_requests_use_current_references_and_secret_free_deepseek_record() {
        let config = config(&[(
            "web-search-custom",
            json!({"endpoint":"http://localhost/search","auth":"bearer","headerRefs":"{\"X-Account\":\"ACCOUNT_KEY\"}","queryField":"search.query","limitField":"search.limit","countryField":"search.country","languageField":"search.language","staticBody":"{\"category\":\"docs\"}"}),
        )]);
        let keys = BTreeMap::from([
            ("CUSTOM_SEARCH_API_KEY".into(), "fixture-primary-key".into()),
            ("ACCOUNT_KEY".into(), "fixture-account-key".into()),
            ("DEEPSEEK_API_KEY".into(), "fixture-deepseek-key".into()),
        ]);
        let custom = plan(&config, &keys, "custom", "topic", &args(), 5, Some(800)).unwrap();
        assert_eq!(
            custom.headers["authorization"],
            "Bearer fixture-primary-key"
        );
        assert_eq!(custom.headers["x-account"], "fixture-account-key");
        assert_eq!(
            custom.body,
            json!({"category":"docs","search":{"query":"topic","limit":5,"country":"vn","language":"vi"}})
        );
        assert_eq!(custom.timeout, Duration::from_millis(800));
        let deepseek = plan(
            &config,
            &keys,
            "deepseek-official",
            "topic",
            &args(),
            5,
            Some(800),
        )
        .unwrap();
        assert_eq!(deepseek.headers["x-api-key"], "fixture-deepseek-key");
        assert_eq!(deepseek.body["tools"][0]["type"], "web_search_20250305");
        assert!(
            deepseek.record.as_ref().unwrap()["body"]["messages"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Search country: vn.")
        );
        assert!(!deepseek
            .record
            .unwrap()
            .to_string()
            .contains("fixture-deepseek-key"));
    }

    #[test]
    fn exa_highlight_blank_checks_follow_ecmascript_bom_nel_rules() {
        let config = config(&[]);
        let keys = BTreeMap::from([("EXA_API_KEY".into(), "fixture-key".into())]);
        let exa = plan(&config, &keys, "exa", "topic", &args(), 5, None).unwrap();
        let value=exa.map(&json!({"results":[{"url":"https://example.com","highlights":["\u{feff}","\u{0085}","later"]}]})).unwrap();
        assert_eq!(value["sources"][0]["snippet"], "\u{0085}");
    }

    #[test]
    fn mapping_preserves_native_search_results_and_rejects_incompatible_json() {
        let config = config(&[]);
        let keys = BTreeMap::from([
            ("DEEPSEEK_API_KEY".into(), "fixture-key".into()),
            ("PERPLEXITY_API_KEY".into(), "fixture-key".into()),
            ("EXA_API_KEY".into(), "fixture-key".into()),
            ("SERPER_API_KEY".into(), "fixture-key".into()),
        ]);
        let deepseek = plan(
            &config,
            &keys,
            "deepseek-official",
            "topic",
            &args(),
            5,
            None,
        )
        .unwrap();
        let value=deepseek.map(&json!({"content":[{"type":"text","text":"not a search answer","citations":[{"url":"https://example.com","cited_text":"quoted source"}]},{"type":"web_search_tool_result","content":[{"type":"web_search_result","url":"https://example.com","title":"Page"},{"type":"web_search_result","url":"https://example.com"}]}]})).unwrap();
        assert_eq!(
            value["sources"],
            json!([{"url":"https://example.com","title":"Page","snippet":"quoted source"}])
        );
        assert!(value.get("content").is_none());
        assert!(deepseek
            .map(&json!({"content":[{"type":"text","text":"hallucinated answer"}]}))
            .is_err());
        let perplexity = plan(&config, &keys, "perplexity", "topic", &args(), 5, None).unwrap();
        assert_eq!(
            perplexity
                .map(&json!({"search_results":[],"citations":["https://ignored.example"]}))
                .unwrap()["sources"],
            json!([])
        );
        assert_eq!(
            perplexity
                .map(&json!({"citations":["https://example.com"]}))
                .unwrap()["sources"],
            json!([{"url":"https://example.com"}])
        );
        let exa = plan(&config, &keys, "exa", "topic", &args(), 5, None).unwrap();
        assert_eq!(exa.map(&json!({"results":[{"url":"https://ignored.example","highlights":[" "]},{"url":"https://example.com","highlights":["","excerpt"]}]})).unwrap()["sources"],json!([{"url":"https://example.com","snippet":"excerpt"}]));
        let serper = plan(&config, &keys, "serper", "topic", &args(), 5, None).unwrap();
        assert!(serper
            .map(&json!({"organic":[{"link":"file:///etc/passwd"}]}))
            .is_err());
        assert!(serper
            .map(&json!({"organic":[{"link":"https://example.com","position":null}]}))
            .is_err());
    }

    #[test]
    fn selection_never_uses_registration_order_or_unknown_fallbacks() {
        let mut config = config(&[]);
        let keys = BTreeMap::new();
        assert_eq!(
            selection(&config, &keys, None).err().unwrap().code,
            "CONFIG_ERROR"
        );
        config.service.require_search_selection = false;
        assert_eq!(
            selection(&config, &keys, None).err().unwrap().code,
            "WEB_PROVIDER_AMBIGUOUS"
        );
        config.service.search_provider = Some("serper".into());
        config.service.search_fallback_providers = vec!["missing".into()];
        assert_eq!(
            selection(&config, &keys, None).err().unwrap().code,
            "WEB_PROVIDER_CONFIGURED_MISSING"
        );
        config.service.search_fallback_providers = vec!["custom".into()];
        assert_eq!(
            selection(&config, &keys, None).unwrap(),
            vec!["serper", "custom"]
        );
    }

    #[test]
    fn round_robin_merge_keeps_meaningful_urls_and_marks_actual_cap() {
        assert_eq!(
            normalized_url("https://EXAMPLE.com/a?utm_source=x&q=a%20b#section"),
            "https://example.com/a?q=a+b"
        );
        assert_eq!(
            normalized_url("https://example.com/a?q=a%20b#section"),
            "https://example.com/a?q=a%20b"
        );
        assert_ne!(
            normalized_url("https://example.com/a/"),
            normalized_url("https://example.com/a")
        );
        let value = merge(
            &["first".into(), "second".into()],
            vec![
                json!({"sources":[{"url":"https://a.example"},{"url":"https://c.example"}],"content":"answer1","truncated":false}),
                json!({"sources":[{"url":"https://b.example"},{"url":"https://a.example/?utm_medium=test"},{"url":"https://d.example"}],"content":"answer2","truncated":false}),
            ],
            3,
        );
        assert_eq!(
            value["sources"],
            json!([{"url":"https://a.example"},{"url":"https://b.example"},{"url":"https://c.example"}])
        );
        assert_eq!(value["truncated"], true);
        assert_eq!(
            value["content"],
            "### first\n\nanswer1\n\n### second\n\nanswer2"
        );
        assert!(format(&value)
            .ends_with("Cite the relevant URLs above as markdown links in your answer."));
    }
}
