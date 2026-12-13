//! Validated Web deployment sections; resolved credentials never enter these descriptors.

use super::{trimmed, Enabled, Error};
use reqwest::{header::HeaderName, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub const NAMESPACES: &[&str] = &[
    "web",
    "web-search",
    "web-search-deepseek",
    "web-search-serper",
    "web-search-firecrawl",
    "web-search-tinyfish",
    "web-search-custom",
    "web-search-exa",
    "web-search-perplexity",
    "web-fetch-http",
    "tool-web",
    "web-formatter",
];

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Formatter {
    pub memory_limit_mb: usize,
    pub stack_limit_kb: usize,
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub concurrency: usize,
}
impl Default for Formatter {
    fn default() -> Self {
        Self {
            memory_limit_mb: 24,
            stack_limit_kb: 384,
            max_input_bytes: 16 * 1024 * 1024,
            max_output_bytes: 16 * 1024 * 1024,
            concurrency: 2,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Service {
    pub require_search_selection: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetch_provider: Option<String>,
    pub search_fallback_providers: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_blank_checks_follow_ecmascript_bom_nel_rules() {
        assert!(validate(
            "web",
            &json!({"searchProvider":"serper","searchFallbackProviders":["\u{feff}"]})
        )
        .is_err());
        validate(
            "web",
            &json!({"searchProvider":"serper","searchFallbackProviders":["\u{0085}"]}),
        )
        .unwrap();
    }

    #[test]
    fn unsafe_saved_request_configuration_is_rejected() {
        for value in [
            json!({"staticBody":"{\"nested\":[{\"api_token\":\"literal\"}]}"}),
            json!({"endpoint":"https://example.com/?api_key=literal"}),
            json!({"endpoint":"https://user:pass@example.com/"}),
            json!({"queryField":"constructor.value"}),
            json!({"resultsPath":"items[0]"}),
            json!({"headerRefs":"{\"Host\":\"MY_KEY\"}"}),
            json!({"headerRefs":"{\"Authorization\":\"a literal key\"}"}),
            json!({"unknown":true}),
        ] {
            assert!(validate("web-search-custom", &value).is_err(), "{value}");
        }
        validate("web-search-custom", &json!({"endpoint":"http://127.0.0.1:1234/search?mode=web","auth":"none","queryField":"search.q","headerRefs":"{\"Authorization\":\"MY_KEY\"}","staticBody":"{\"nested\":[{\"category\":\"docs\"}]}"})).unwrap();
    }

    #[test]
    fn exact_origin_grants_and_search_limits_are_validated() {
        assert_eq!(
            exact_origin("https://EXAMPLE.com:443/").unwrap(),
            "https://example.com"
        );
        for origin in [
            "http://localhost/private",
            "http://*.example.com",
            "http://user:pass@localhost",
            "http://localhost/?q=1",
            "http://localhost/#fragment",
            "file:///tmp",
        ] {
            assert!(exact_origin(origin).is_err(), "{origin}");
        }
        for value in [
            json!({"maxQueries":0}),
            json!({"maxResults":101}),
            json!({"timeoutMs":600001}),
            json!({"maxQueries":1.5}),
        ] {
            assert!(validate("web-search", &value).is_err(), "{value}");
        }
        validate("web", &json!({"searchFallbackProviders":["serper"]})).unwrap();
        assert!(validate(
            "web",
            &json!({"searchProvider":"serper","searchFallbackProviders":["serper"]})
        )
        .is_err());
        validate(
            "web",
            &json!({"searchProvider":"serper","searchFallbackProviders":["custom"]}),
        )
        .unwrap();
    }

    #[test]
    fn descriptors_expose_reference_roles_and_never_literal_secret_defaults() {
        for namespace in [
            "web-search-deepseek",
            "web-search-exa",
            "web-search-perplexity",
        ] {
            assert_eq!(schema(namespace)["apiKey"]["role"], "secret");
            assert!(defaults(namespace).get("apiKey").is_none());
        }
        assert_eq!(
            schema("web-search-custom")["apiKeyEnv"]["role"],
            "credential-ref"
        );
        assert_eq!(defaults("web-search-serper")["resultsPath"], "organic");
        assert_eq!(defaults("web-search-serper")["urlField"], "link");
    }
}
impl Default for Service {
    fn default() -> Self {
        Self {
            require_search_selection: true,
            search_provider: None,
            fetch_provider: None,
            search_fallback_providers: vec![],
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Search {
    pub enabled: bool,
    pub provider: String,
    pub max_queries: usize,
    pub max_results: usize,
    pub timeout_ms: u64,
}
impl Default for Search {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: String::new(),
            max_queries: 4,
            max_results: 8,
            timeout_ms: 60_000,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Tools {
    pub search: bool,
    pub fetch: bool,
    pub search_max_results: usize,
    pub search_max_queries: usize,
    pub fetch_timeout_ms: u64,
    pub search_timeout_ms: u64,
    pub fetch_max_output_chars: usize,
}
impl Default for Tools {
    fn default() -> Self {
        Self {
            search: true,
            fetch: true,
            search_max_results: 8,
            search_max_queries: 4,
            fetch_timeout_ms: 30_000,
            search_timeout_ms: 60_000,
            fetch_max_output_chars: 200_000,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Fetch {
    pub max_url_length: f64,
    pub max_response_bytes: f64,
    pub max_body_chars: f64,
    pub timeout_ms: f64,
    pub max_redirects: usize,
    pub user_agent: String,
    pub allowed_origins: Vec<String>,
}
impl Default for Fetch {
    fn default() -> Self {
        Self {
            max_url_length: 2048.0,
            max_response_bytes: 5_000_000.0,
            max_body_chars: 100_000.0,
            timeout_ms: 45_000.0,
            max_redirects: 5,
            user_agent: "hydra-harness/0.0.1 (+https://github.com/MaiHongPhong1902/Hydra-Harness)"
                .into(),
            allowed_origins: vec![],
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct DeepSeek {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub api_key_env: String,
    pub api_key_fallback_envs: Vec<String>,
    #[serde(rename = "baseURL")]
    pub base_url: String,
    pub model: String,
    pub model_fallbacks: Vec<String>,
    pub api_version: String,
    pub max_tokens: u64,
    pub max_uses: u64,
}
impl Default for DeepSeek {
    fn default() -> Self {
        Self {
            api_key: None,
            api_key_env: "DEEPSEEK_API_KEY".into(),
            api_key_fallback_envs: vec![],
            base_url: "https://api.deepseek.com/anthropic/v1".into(),
            model: "deepseek-v4-flash".into(),
            model_fallbacks: vec![],
            api_version: "2023-06-01".into(),
            max_tokens: 4096,
            max_uses: 5,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Exa {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(rename = "baseURL")]
    pub base_url: String,
    pub search_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub num_results: Option<usize>,
    pub highlights_per_result: usize,
}
impl Default for Exa {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: "https://api.exa.ai".into(),
            search_type: "auto".into(),
            num_results: None,
            highlights_per_result: 1,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Perplexity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(rename = "baseURL")]
    pub base_url: String,
    pub model: String,
    pub max_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_recency: Option<String>,
}
impl Default for Perplexity {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: "https://api.perplexity.ai".into(),
            model: "sonar".into(),
            max_tokens: 1024,
            search_recency: None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpSearch {
    pub display_name: String,
    pub endpoint: String,
    pub method: String,
    pub auth: String,
    pub auth_header: String,
    pub api_key_env: String,
    pub api_key_fallback_envs: Vec<String>,
    pub query_field: String,
    pub limit_field: String,
    pub results_path: String,
    pub title_field: String,
    pub url_field: String,
    pub snippet_field: String,
    pub published_at_field: String,
    pub score_field: String,
    pub position_field: String,
    pub country_field: String,
    pub language_field: String,
    pub type_field: String,
    pub date_field: String,
    pub header_refs: String,
    pub static_body: String,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub max_results: usize,
}
impl Default for HttpSearch {
    fn default() -> Self {
        Self {
            display_name: "My Search Provider".into(),
            endpoint: String::new(),
            method: "POST".into(),
            auth: "api_key_header".into(),
            auth_header: "X-API-KEY".into(),
            api_key_env: "CUSTOM_SEARCH_API_KEY".into(),
            api_key_fallback_envs: vec![],
            query_field: "q".into(),
            limit_field: "num".into(),
            results_path: "results".into(),
            title_field: "title".into(),
            url_field: "url".into(),
            snippet_field: "snippet".into(),
            published_at_field: String::new(),
            score_field: String::new(),
            position_field: String::new(),
            country_field: String::new(),
            language_field: String::new(),
            type_field: String::new(),
            date_field: String::new(),
            header_refs: "{}".into(),
            static_body: "{}".into(),
            timeout_ms: 60_000,
            max_response_bytes: 5_000_000,
            max_results: 8,
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub enabled: Enabled,
    pub service: Service,
    pub search: Search,
    pub tools: Tools,
    pub fetch: Fetch,
    pub deepseek: DeepSeek,
    pub exa: Exa,
    pub perplexity: Perplexity,
    pub serper: HttpSearch,
    pub firecrawl: HttpSearch,
    pub tinyfish: HttpSearch,
    pub custom: HttpSearch,
    pub formatter: Formatter,
    pub(super) deepseek_base_explicit: bool,
    pub(super) search_selection_explicit: bool,
}

pub fn defaults(namespace: &str) -> Value {
    match namespace {
        "web" => json!(Service::default()),
        "web-search" => json!(Search::default()),
        "tool-web" => json!(Tools::default()),
        "web-formatter" => json!(Formatter::default()),
        "web-fetch-http" => json!(Fetch::default()),
        "web-search-deepseek" => json!(DeepSeek::default()),
        "web-search-exa" => json!(Exa::default()),
        "web-search-perplexity" => json!(Perplexity::default()),
        "web-search-custom" => json!(HttpSearch::default()),
        "web-search-serper" => http_defaults(&[
            ("endpoint", "https://google.serper.dev/search"),
            ("apiKeyEnv", "SERPER_API_KEY"),
            ("resultsPath", "organic"),
            ("urlField", "link"),
            ("positionField", "position"),
            ("countryField", "gl"),
            ("languageField", "hl"),
        ]),
        "web-search-firecrawl" => http_defaults(&[
            ("endpoint", "https://api.firecrawl.dev/v2/search"),
            ("auth", "bearer"),
            ("apiKeyEnv", "FIRECRAWL_API_KEY"),
            ("queryField", "query"),
            ("limitField", "limit"),
            ("countryField", "country"),
            ("resultsPath", "data.web"),
            ("snippetField", "description"),
        ]),
        "web-search-tinyfish" => http_defaults(&[
            ("endpoint", "https://api.search.tinyfish.ai"),
            ("method", "GET"),
            ("apiKeyEnv", "TINYFISH_API_KEY"),
            ("queryField", "query"),
            ("limitField", ""),
            ("countryField", "location"),
            ("languageField", "language"),
            ("publishedAtField", "date"),
            ("positionField", "position"),
        ]),
        _ => Value::Null,
    }
}

fn http_defaults(fields: &[(&str, &str)]) -> Value {
    let mut value = json!(HttpSearch::default());
    for &(key, item) in fields {
        value[key] = json!(item);
    }
    value
}

fn section<T: serde::de::DeserializeOwned>(
    sections: &BTreeMap<String, Value>,
    namespace: &str,
) -> Result<T, Error> {
    let mut value = defaults(namespace);
    if let Some(overrides) = sections.get(namespace) {
        let object = overrides
            .as_object()
            .ok_or_else(|| Error::config("Web settings section must be a mapping."))?;
        value
            .as_object_mut()
            .expect("known Web namespace")
            .extend(object.clone());
    }
    serde_json::from_value(value)
        .map_err(|_| Error::config("Web settings contain unknown fields or invalid value types."))
}

impl Config {
    pub fn parse(sections: &BTreeMap<String, Value>, enabled: &Enabled) -> Result<Self, Error> {
        let config = Self {
            enabled: *enabled,
            service: section(sections, "web")?,
            search: section(sections, "web-search")?,
            tools: section(sections, "tool-web")?,
            fetch: section(sections, "web-fetch-http")?,
            deepseek: section(sections, "web-search-deepseek")?,
            exa: section(sections, "web-search-exa")?,
            perplexity: section(sections, "web-search-perplexity")?,
            serper: section(sections, "web-search-serper")?,
            firecrawl: section(sections, "web-search-firecrawl")?,
            tinyfish: section(sections, "web-search-tinyfish")?,
            custom: section(sections, "web-search-custom")?,
            formatter: section(sections, "web-formatter")?,
            deepseek_base_explicit: sections
                .get("web-search-deepseek")
                .and_then(|value| value.get("baseURL"))
                .is_some(),
            search_selection_explicit: sections
                .get("web-search")
                .and_then(|value| value.get("provider"))
                .is_some(),
        };
        config.validate()?;
        Ok(config)
    }

    pub(super) fn http_providers(&self) -> [(&'static str, &HttpSearch); 4] {
        [
            ("serper", &self.serper),
            ("firecrawl", &self.firecrawl),
            ("tinyfish", &self.tinyfish),
            ("custom", &self.custom),
        ]
    }

    pub(super) fn http_provider(&self, id: &str) -> Option<&HttpSearch> {
        self.http_providers()
            .into_iter()
            .find_map(|(provider, settings)| (provider == id).then_some(settings))
    }

    fn validate(&self) -> Result<(), Error> {
        let bad = || {
            Error::config(
                "Invalid Web settings limits, provider configuration, or credential reference.",
            )
        };
        if self.search.max_queries == 0
            || self.search.max_queries > 100
            || self.search.max_results == 0
            || self.search.max_results > 100
            || self.search.timeout_ms == 0
            || self.search.timeout_ms > 600_000
            || self.tools.search_max_results == 0
            || self.tools.search_max_queries == 0
            || self.tools.fetch_timeout_ms == 0
            || self.tools.search_timeout_ms == 0
            || self.tools.fetch_max_output_chars == 0
        {
            return Err(bad());
        }
        for number in [
            self.fetch.max_url_length,
            self.fetch.max_response_bytes,
            self.fetch.max_body_chars,
            self.fetch.timeout_ms,
        ] {
            if !number.is_finite() || number <= 0.0 {
                return Err(bad());
            }
        }
        if self.fetch.timeout_ms > 2_147_483_647.0 {
            return Err(bad());
        }
        for duration in [
            std::time::Duration::from_millis(self.search.timeout_ms),
            std::time::Duration::from_millis(self.tools.fetch_timeout_ms),
            std::time::Duration::from_millis(self.tools.search_timeout_ms),
            std::time::Duration::from_secs_f64(self.fetch.timeout_ms / 1000.0),
        ] {
            if std::time::Instant::now().checked_add(duration).is_none() {
                return Err(bad());
            }
        }
        if !(1..=1024).contains(&self.formatter.memory_limit_mb)
            || !(64..=8192).contains(&self.formatter.stack_limit_kb)
            || !(1..=64 * 1024 * 1024).contains(&self.formatter.max_input_bytes)
            || !(1..=64 * 1024 * 1024).contains(&self.formatter.max_output_bytes)
            || !(1..=128).contains(&self.formatter.concurrency)
        {
            return Err(bad());
        }
        reqwest::header::HeaderValue::from_str(&self.fetch.user_agent).map_err(|_| bad())?;
        for origin in &self.fetch.allowed_origins {
            exact_origin(origin)?;
        }
        let mut providers = HashSet::new();
        if let Some(primary) = &self.service.search_provider {
            providers.insert(primary);
        }
        if self
            .service
            .search_fallback_providers
            .iter()
            .any(|id| trimmed(id).is_empty() || !providers.insert(id))
        {
            return Err(bad());
        }
        if self.deepseek.max_tokens == 0
            || self.deepseek.max_uses == 0
            || !super::super::credentials::valid_reference(&self.deepseek.api_key_env)
            || self
                .deepseek
                .api_key_fallback_envs
                .iter()
                .any(|name| !super::super::credentials::valid_reference(name))
            || self
                .deepseek
                .model_fallbacks
                .iter()
                .any(|model| trimmed(model).is_empty())
            || self.exa.highlights_per_result == 0
            || self.exa.num_results == Some(0)
            || !["auto", "keyword", "neural"].contains(&self.exa.search_type.as_str())
            || self.perplexity.max_tokens == 0
            || self
                .perplexity
                .search_recency
                .as_ref()
                .is_some_and(|value| !["day", "week", "month", "year"].contains(&value.as_str()))
        {
            return Err(bad());
        }
        for (_, settings) in self.http_providers() {
            settings.validate()?;
        }
        Ok(())
    }
}

pub fn validate(namespace: &str, value: &Value) -> Result<(), Error> {
    if !NAMESPACES.contains(&namespace) {
        return Err(Error::config("Unknown Web settings namespace."));
    }
    Config::parse(
        &BTreeMap::from([(namespace.into(), value.clone())]),
        &Enabled::default(),
    )
    .map(|_| ())
}

pub fn exact_origin(value: &str) -> Result<String, Error> {
    let url = Url::parse(value)
        .map_err(|_| Error::config("allowedOrigins must contain exact HTTP(S) origins."))?;
    if !["http", "https"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none_or(|host| host.contains('*'))
    {
        return Err(Error::config("allowedOrigins must contain exact HTTP(S) origins without credentials, paths, or wildcards."));
    }
    Ok(url.origin().ascii_serialization())
}

pub fn secret_name(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    [
        "authorization",
        "cookie",
        "password",
        "secret",
        "token",
        "api-key",
        "api_key",
        "apikey",
    ]
    .iter()
    .any(|word| value.contains(word))
}

pub fn path_parts(path: &str) -> Result<Vec<&str>, Error> {
    let parts: Vec<_> = path.split('.').collect();
    if parts.iter().any(|part| {
        matches!(*part, "__proto__" | "prototype" | "constructor") || {
            let mut bytes = part.bytes();
            !bytes
                .next()
                .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
                || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        }
    }) {
        return Err(Error::config(
            "Search mapping paths must contain simple dot-separated field names.",
        ));
    }
    Ok(parts)
}

pub fn object_json(text: &str, headers: bool) -> Result<Value, Error> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| Error::config("Search JSON must be a valid object."))?;
    if !value.is_object() {
        return Err(Error::config("Search JSON must be an object."));
    }
    fn visit(value: &Value, headers: bool) -> Result<(), Error> {
        if let Some(object) = value.as_object() {
            for (key, child) in object {
                if matches!(key.as_str(), "__proto__" | "prototype" | "constructor")
                    || !headers && secret_name(key)
                {
                    return Err(Error::config("Store search credentials through the credential controls, not request JSON."));
                }
                visit(child, headers)?;
            }
        } else if let Some(array) = value.as_array() {
            for child in array {
                visit(child, headers)?;
            }
        }
        Ok(())
    }
    visit(&value, headers)?;
    Ok(value)
}

impl HttpSearch {
    pub fn validate(&self) -> Result<(), Error> {
        let bad = || Error::config("Invalid HTTP search configuration.");
        if !["GET", "POST"].contains(&self.method.as_str())
            || !["none", "bearer", "api_key_header", "custom_header"].contains(&self.auth.as_str())
            || !super::super::credentials::valid_reference(&self.api_key_env)
            || self
                .api_key_fallback_envs
                .iter()
                .any(|name| !super::super::credentials::valid_reference(name))
            || self.timeout_ms == 0
            || self.timeout_ms > 600_000
            || self.max_response_bytes == 0
            || self.max_results == 0
            || self.max_results > 100
        {
            return Err(bad());
        }
        if !self.endpoint.is_empty() {
            let url = Url::parse(&self.endpoint).map_err(|_| bad())?;
            if !["http", "https"].contains(&url.scheme())
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
                || url.query_pairs().any(|(key, _)| secret_name(&key))
            {
                return Err(bad());
            }
        }
        for path in [&self.query_field, &self.results_path, &self.url_field] {
            path_parts(path)?;
        }
        for path in [
            &self.limit_field,
            &self.title_field,
            &self.snippet_field,
            &self.published_at_field,
            &self.score_field,
            &self.position_field,
            &self.country_field,
            &self.language_field,
            &self.type_field,
            &self.date_field,
        ] {
            if !path.is_empty() {
                path_parts(path)?;
            }
        }
        if self.auth != "none" && self.auth != "bearer" {
            HeaderName::from_bytes(self.auth_header.as_bytes()).map_err(|_| bad())?;
        }
        let refs = object_json(&self.header_refs, true)?;
        for (header, reference) in refs.as_object().unwrap() {
            HeaderName::from_bytes(header.as_bytes()).map_err(|_| bad())?;
            if ["host", "content-length", "transfer-encoding", "connection"]
                .contains(&header.to_ascii_lowercase().as_str())
                || !reference
                    .as_str()
                    .is_some_and(super::super::credentials::valid_reference)
            {
                return Err(bad());
            }
        }
        object_json(&self.static_body, false)?;
        Ok(())
    }
}

pub fn schema(namespace: &str) -> Value {
    let value = defaults(namespace);
    let Some(fields) = value.as_object() else {
        return Value::Null;
    };
    let mut schema=Value::Object(fields.iter().map(|(key,value)| {
        let mut field=if value.is_array() {
            json!({"type":"list","inner":{"type":"string"}})
        } else {
            json!({"type":if value.is_boolean(){"boolean"}else if value.is_number(){"number"}else{"string"}})
        };
        if key=="apiKey" {field["role"]=json!("secret");}
        if key=="apiKeyEnv" {field["role"]=json!("credential-ref");}
        if key=="apiKeyFallbackEnvs" {field["inner"]["role"]=json!("credential-ref");}
        (key.clone(),field)
    }).collect());
    if [
        "web-search-deepseek",
        "web-search-exa",
        "web-search-perplexity",
    ]
    .contains(&namespace)
    {
        schema["apiKey"] = json!({"type":"string","role":"secret"});
    }
    schema
}
