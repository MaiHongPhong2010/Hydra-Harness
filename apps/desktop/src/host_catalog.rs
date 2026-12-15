//! Resolve explicitly configured model providers from a settings snapshot.

use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    num::NonZeroU64,
};

use super::{
    code,
    compat::Compat,
    credentials::{valid_reference, CredentialSnapshot},
    model::{Auth, Model, Protocol},
    profile::{Selection, Snapshot, PROVIDER_SETTINGS},
    reasoning::{Budgets, Level, Offers, Policy},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Provider {
    #[serde(rename = "baseURL")]
    base_url: Option<String>,
    api: Option<String>,
    display_name: Option<String>,
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key_fallback_envs: Vec<String>,
    default_input: Option<Vec<Input>>,
    default_context_window: Option<NonZeroU64>,
    default_max_tokens: Option<NonZeroU64>,
    pub models: Vec<ConfiguredModel>,
    reasoning: Option<Level>,
    thinking_budgets: Option<Budgets>,
    compat: Option<Compat>,
    #[serde(default)]
    retry_policy: super::retry::Policy,
    #[serde(skip)]
    image_policy: super::pi_ai_image_policy::Policy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ConfiguredModel {
    pub id: String,
    pub api: String,
    #[serde(rename = "baseURL")]
    pub base_url: String,
    output_capacity: NonZeroU64,
    name: Option<String>,
    #[serde(alias = "inputModalities")]
    input: Option<Vec<Input>>,
    max_tokens: Option<NonZeroU64>,
    context_window: Option<NonZeroU64>,
    pub endpoints: Option<Vec<String>>,
    #[serde(default)]
    reasoning_efforts: Offers,
    compat: Option<Compat>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Input {
    Text,
    Image,
}

struct Route {
    deepseek: Option<std::sync::Arc<super::deepseek::Provider>>,
    models: BTreeMap<String, Model>,
    entries: Vec<Value>,
    name: String,
    probe: Option<Probe>,
}

pub(super) struct Probe {
    pub listing: Url,
    pub auth: Auth,
    pub protocol: Protocol,
}

pub(super) struct Catalog {
    pub default: Selection,
    pub tool_mode: code::Mode,
    speed: super::service_tier::Tier,
    routes: BTreeMap<String, Route>,
    directory: Vec<Value>,
    failures: Vec<Value>,
    deepseek_account: Option<super::deepseek_account_catalog::Catalog>,
    deepseek_account_enabled: bool,
    pub account_probe: Result<Probe, &'static str>,
    pub account_pool: std::sync::Arc<super::account_pool::Pool>,
}

pub(super) use super::deepseek::ACCOUNT_PROVIDER as DEEPSEEK_ACCOUNT;
const DEEPSEEK_ACCOUNT_NAME: &str = "DeepSeek Account";

impl Catalog {
    pub fn load(
        settings: Snapshot,
        fallback: Option<&Model>,
        client: &Client,
        credentials: &CredentialSnapshot<'_>,
        pool: std::sync::Arc<super::account_pool::Pool>,
        deepseek: (std::sync::Arc<super::deepseek::Runtime>, bool),
        owner: &std::sync::Arc<std::fs::File>,
    ) -> Self {
        let mut catalog = Self {
            default: settings.default.clone(),
            tool_mode: settings.tool_mode,
            speed: settings.speed(),
            routes: BTreeMap::new(),
            directory: Vec::new(),
            failures: Vec::new(),
            deepseek_account: None,
            deepseek_account_enabled: false,
            account_probe: Err("ChatGPT model listing is unavailable"),
            account_pool: std::sync::Arc::clone(&pool),
        };
        if let Some(model) = fallback {
            let id = &model.provider;
            catalog.routes.insert(
                id.clone(),
                Route {
                    deepseek: None,
                    name: "Chat Completions".into(),
                    models: BTreeMap::from([(model.id.clone(), model.clone())]),
                    entries: vec![json!({"id":model.id,"name":model.id})],
                    probe: None,
                },
            );
            catalog.directory.push(json!({"provider":id,"displayName":"Chat Completions","settingsNs":"","settingsPath":[],"active":true}));
        }
        let preparation = settings.request_image();
        let deepseek_enabled = deepseek.1;
        if deepseek_enabled {
            let provider = super::deepseek::Provider::new(
                settings.deepseek(),
                credentials,
                deepseek.0,
                preparation,
            );
            catalog.directory.push(json!({"provider":super::deepseek::PROVIDER,"displayName":"DeepSeek","settingsNs":super::deepseek::NAMESPACE,"settingsPath":[],"active":provider.is_ok(),"declared":false}));
            match provider {
                Ok(provider) => {
                    let entries = provider.entries();
                    catalog.routes.insert(
                        super::deepseek::PROVIDER.into(),
                        Route {
                            deepseek: Some(std::sync::Arc::new(provider)),
                            models: BTreeMap::new(),
                            entries,
                            name: "DeepSeek".into(),
                            probe: None,
                        },
                    );
                }
                Err(error) => catalog.failures.push(
                    json!({"id":super::deepseek::PROVIDER,"name":"DeepSeek","message":error}),
                ),
            }
        }
        if let Some(providers) = settings.provider_settings()["providers"].as_object() {
            for (id, spec) in providers {
                if id == DEEPSEEK_ACCOUNT {
                    catalog.failures.push(json!({"id":id,"name":DEEPSEEK_ACCOUNT_NAME,
                        "message":"The DeepSeek account provider uses its dedicated account settings."}));
                    continue;
                }
                let name = spec["displayName"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(id);
                let route = if id.trim().is_empty()
                    || catalog.routes.contains_key(id)
                    || deepseek_enabled && id == super::deepseek::PROVIDER
                {
                    catalog.routes.remove(id);
                    catalog.directory.retain(|entry| entry["provider"] != *id);
                    Err("provider ID is empty or already registered")
                } else {
                    build_route(
                        id,
                        name,
                        spec,
                        settings.provider_settings(),
                        client,
                        credentials,
                        preparation,
                        owner,
                    )
                };
                let active = route.is_ok();
                match route {
                    Ok(route) => {
                        catalog.routes.insert(id.clone(), route);
                    }
                    Err(error) => catalog
                        .failures
                        .push(json!({"id":id,"name":name,"message":error})),
                }
                catalog.directory.push(json!({"provider":id,"displayName":name,"settingsNs":PROVIDER_SETTINGS,"settingsPath":["providers",id],"active":active,"declared":!super::model_defaults::known(id)}));
            }
        }
        let configured = settings.provider_settings()["providers"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        for id in super::model_defaults::ids() {
            if !configured.contains_key(id) && parse_provider(id, &json!({})).is_ok() {
                catalog.directory.push(
                    json!({"provider":id,"displayName":id,"settingsNs":PROVIDER_SETTINGS,
                    "settingsPath":["providers",id],"active":false,"declared":false}),
                );
            }
        }
        let configured = settings.account_settings()["providers"].get(super::chatgpt::PROVIDER);
        let collision = catalog.routes.contains_key(super::chatgpt::PROVIDER);
        let mut account_active = false;
        match super::chatgpt::Config::parse(configured.unwrap_or(&json!({}))) {
            Ok(config) => {
                catalog.account_probe = Ok(Probe {
                    listing: config.listing.clone(),
                    auth: Auth::ChatGpt(std::sync::Arc::clone(&pool)),
                    protocol: Protocol::Codex,
                });
                if configured.is_some() {
                    match account_route(config,pool,configured.expect("configured ChatGPT provider")) {
                        Ok(route) if !catalog.routes.contains_key(super::chatgpt::PROVIDER)=>{catalog.routes.insert(super::chatgpt::PROVIDER.into(),route);account_active=true;},
                        Ok(_)=>catalog.failures.push(json!({"id":"chatgpt","name":"ChatGPT","message":"provider ID is already registered"})),
                        Err(error)=>catalog.failures.push(json!({"id":"chatgpt","name":"ChatGPT","message":error})),
                    }
                }
            }
            Err(error) => catalog
                .failures
                .push(json!({"id":"chatgpt","name":"ChatGPT","message":error})),
        }
        if !collision || configured.is_some() {
            catalog.directory.push(json!({"provider":"chatgpt","displayName":"ChatGPT","settingsNs":super::chatgpt::NAMESPACE,
            "settingsPath":["providers","chatgpt"],"active":account_active,"declared":false}));
        }
        if let Some(providers) = settings.account_settings()["providers"].as_object() {
            for (id, spec) in providers
                .iter()
                .filter(|(id, _)| id.as_str() != super::chatgpt::PROVIDER)
            {
                if id == "gemini-web" {
                    let route = if catalog.routes.contains_key(id) {
                        Err("provider ID is already registered")
                    } else {
                        gemini_media_route(spec)
                    };
                    let active = route.is_ok();
                    match route {
                        Ok(route) => {
                            catalog.routes.insert(id.clone(), route);
                        }
                        Err(error) => catalog
                            .failures
                            .push(json!({"id":id,"name":"Gemini Web","message":error})),
                    }
                    catalog.directory.push(json!({"provider":id,"displayName":"Gemini Web","settingsNs":super::chatgpt::NAMESPACE,
                        "settingsPath":["providers",id],"active":active,"declared":false}));
                    continue;
                }
                catalog.failures.push(json!({"id":id,"name":id,"message":"this account provider is unavailable in the native Host"}));
            }
        }
        catalog
    }

    pub fn models(&self) -> Value {
        let groups: Vec<_> = self
            .routes
            .iter()
            .map(|(id, route)| json!({"id":id,"name":route.name,"models":route.entries}))
            .collect();
        json!({"groups":groups,"failures":self.failures})
    }

    pub fn providers(&self) -> Value {
        json!({"providers":self.directory})
    }

    pub fn probe(&self, provider: &str) -> Option<&Probe> {
        self.routes.get(provider)?.probe.as_ref()
    }

    pub fn deepseek(&self) -> Option<&super::deepseek::Provider> {
        self.routes
            .get(super::deepseek::PROVIDER)?
            .deepseek
            .as_deref()
    }

    pub fn set_deepseek_account(
        &mut self,
        enabled: bool,
        provider: Result<
            Option<(
                super::deepseek::Provider,
                super::deepseek_account_catalog::Catalog,
            )>,
            String,
        >,
    ) {
        self.deepseek_account_enabled = enabled;
        let active = matches!(provider, Ok(Some(_)));
        let mut entry = json!({"provider":DEEPSEEK_ACCOUNT,"displayName":DEEPSEEK_ACCOUNT_NAME,
            "settingsNs":super::deepseek_account_catalog::NAMESPACE,"settingsPath":[],"active":active,"declared":false});
        match provider {
            Ok(Some((provider, account))) => {
                let entries = account.decorate_entries(provider.entries());
                if !account.override_errors.is_empty() {
                    entry["error"] = json!(account.override_errors.join("; "));
                }
                self.deepseek_account = Some(account);
                self.routes.insert(
                    DEEPSEEK_ACCOUNT.into(),
                    Route {
                        deepseek: Some(std::sync::Arc::new(provider)),
                        models: BTreeMap::new(),
                        entries,
                        name: DEEPSEEK_ACCOUNT_NAME.into(),
                        probe: None,
                    },
                );
            }
            Ok(None) => {}
            Err(message) => self.failures.push(
                json!({"id":DEEPSEEK_ACCOUNT,"name":DEEPSEEK_ACCOUNT_NAME,"message":message}),
            ),
        }
        self.directory.push(entry);
    }

    pub fn deepseek_account_entries(&self) -> &[Value] {
        self.routes
            .get(DEEPSEEK_ACCOUNT)
            .map_or(&[], |route| &route.entries)
    }

    pub fn deepseek_account_enabled(&self) -> bool {
        self.deepseek_account_enabled
    }

    pub fn resolve(&self, selection: &Selection) -> io::Result<Model> {
        self.resolve_model(selection, true)
    }

    /// Resolves current route metadata even when its authentication is unavailable.
    pub fn access_model(&self, selection: &Selection) -> io::Result<Model> {
        self.resolve_model(selection, false)
    }

    fn resolve_model(&self, selection: &Selection, require_ready: bool) -> io::Result<Model> {
        if selection.provider == DEEPSEEK_ACCOUNT {
            if !self.deepseek_account_enabled {
                return Err(super::model_failure::new(
                    "PROVIDER_DISABLED",
                    "The DeepSeek account provider is disabled. Add it in Models settings to use it.",
                ));
            }
            if let Some(error) = self
                .deepseek_account
                .as_ref()
                .and_then(|account| account.refusal(&selection.model))
            {
                return Err(error);
            }
            if !self.routes.contains_key(DEEPSEEK_ACCOUNT)
                && self
                    .directory
                    .iter()
                    .any(|entry| entry["provider"] == DEEPSEEK_ACCOUNT)
            {
                return Err(super::model_failure::new(
                    "ACCOUNT_SIGN_IN_REQUIRED",
                    "Sign in to DeepSeek to use the account provider.",
                ));
            }
        }
        let route = self.routes.get(&selection.provider).ok_or_else(|| {
            io::Error::other("the selected model is unavailable in the current profile")
        })?;
        let mut model = if let Some(provider) = &route.deepseek {
            provider.model(&selection.model)?
        } else {
            route.models.get(&selection.model).cloned().ok_or_else(|| {
                io::Error::other("the selected model is unavailable in the current profile")
            })?
        };
        if require_ready {
            model.require_ready()?;
        }
        model.select_reasoning(selection.reasoning_effort.as_deref())?;
        model.tier = super::service_tier::Resolved::resolve(
            model.protocol,
            selection.service_tier,
            self.speed,
        )?;
        Ok(model)
    }
}

fn gemini_media_route(spec: &Value) -> Result<Route, &'static str> {
    let models = super::media_gemini_web::provider_models(spec)?;
    let entries = models
        .into_iter()
        .map(|model| {
            let configured = spec["models"]
                .as_array()
                .and_then(|models| models.iter().find(|entry| entry["id"] == model.id));
            let label = configured
                .and_then(|entry| entry["name"].as_str())
                .unwrap_or(if model.id == "gemini-web-image" {
                    "Gemini Web Image"
                } else {
                    "Gemini Web Video"
                });
            let mut entry = json!({"id":model.id,"name":label,"endpoints":model.endpoints});
            if let Some(input) = configured.and_then(|entry| entry.get("inputModalities")) {
                entry["inputModalities"] = input.clone();
            }
            entry
        })
        .collect();
    Ok(Route {
        deepseek: None,
        models: BTreeMap::new(),
        entries,
        name: "Gemini Web".into(),
        probe: None,
    })
}

fn account_route(
    config: super::chatgpt::Config,
    pool: std::sync::Arc<super::account_pool::Pool>,
    spec: &Value,
) -> Result<Route, &'static str> {
    let client = config
        .client()
        .map_err(|_| "ChatGPT HTTP client could not be created")?;
    let mut route = Route {
        deepseek: None,
        models: BTreeMap::new(),
        entries: Vec::new(),
        name: "ChatGPT".into(),
        probe: None,
    };
    let images = super::media_routes::chatgpt_models(spec)?;
    let image_ids: HashSet<String> = images
        .iter()
        .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
        .collect();
    for entry in config.entries {
        if super::media_routes::chatgpt_builtin_image(&entry.id)
            || image_ids.contains(entry.id.as_str())
        {
            continue;
        }
        let reasoning = Policy::new(
            Protocol::Codex,
            &entry.reasoning_efforts,
            config.reasoning,
            None,
            None,
            Some(entry.output_capacity.get()),
        )?;
        let endpoints = entry.endpoints.unwrap_or_else(|| vec!["responses".into()]);
        let mut metadata = json!({"id":entry.id,"name":entry.name.as_deref().filter(|name|!name.is_empty()).unwrap_or(&entry.id),"endpoints":endpoints,"serviceTiers":["standard","priority"]});
        if let Some(reasoning) = reasoning.metadata() {
            metadata["reasoning"] = reasoning;
        }
        route.entries.push(metadata);
        if endpoints.iter().any(|path| path == "responses") {
            let mut model = Model::route(
                &client,
                config.endpoint.clone(),
                super::chatgpt::PROVIDER.into(),
                entry.id.clone(),
                Auth::ChatGpt(std::sync::Arc::clone(&pool)),
                entry.input.iter().any(|value| value == "image"),
                None,
                Protocol::Codex,
            );
            model.output_capacity = Some(entry.output_capacity.get());
            model.context_window = Some(entry.context_window.get());
            model.reasoning = reasoning;
            model.account_options = Some(config.options.clone());
            model.retry_policy = Some(config.retry_policy.clone());
            route.models.insert(entry.id, model);
        }
    }
    route.entries.extend(images);
    Ok(route)
}

pub(super) fn parse_provider(id: &str, spec: &Value) -> Result<Provider, &'static str> {
    let mut normalized = super::model_defaults::materialize(id, spec)?;
    let image_policy = super::pi_ai_image_policy::Policy::parse(&normalized)?;
    for field in super::pi_ai_image_policy::FIELDS {
        normalized.as_object_mut().unwrap().remove(field);
    }
    let mut config: Provider = serde_json::from_value(normalized)
        .map_err(|_| "invalid provider or model configuration")?;
    config.image_policy = image_policy;
    if config
        .api
        .as_deref()
        .is_some_and(|api| Protocol::parse(api).is_none() && api != super::media_routes::GOOGLE)
    {
        return Err("this provider protocol is unavailable in the native Host");
    }
    for cap in [config.default_context_window, config.default_max_tokens]
        .into_iter()
        .flatten()
    {
        if cap.get() > super::session_log::MAX_SAFE_INTEGER {
            return Err("default capacities must be positive safe integers");
        }
    }
    if config.default_input.as_ref().is_some_and(Vec::is_empty) {
        return Err("defaultInput must be nonempty");
    }
    if config
        .api_key_env
        .iter()
        .chain(&config.api_key_fallback_envs)
        .any(|name| !valid_reference(name))
    {
        return Err("credential references must be environment variable names");
    }
    let mut ids = HashSet::new();
    for entry in &config.models {
        let protocol = Protocol::parse(&entry.api);
        if let Some(protocol) = protocol {
            model_endpoint(&entry.base_url, protocol)?;
        } else if entry.api == super::media_routes::GOOGLE {
            resource_url(&entry.base_url, &[])?;
        } else {
            return Err("this installed model protocol is unavailable in the native Host");
        }
        if entry.id.trim().is_empty()
            || !ids.insert(&entry.id)
            || [
                entry.max_tokens,
                entry.context_window,
                Some(entry.output_capacity),
            ]
            .into_iter()
            .flatten()
            .any(|cap| cap.get() > super::session_log::MAX_SAFE_INTEGER)
            || entry
                .max_tokens
                .zip(entry.context_window)
                .is_some_and(|(max, context)| max > context)
        {
            return Err("invalid model ID or capacity");
        }
        if let Some(protocol) = protocol {
            let compat = Compat::merged(&config.compat, &entry.compat);
            compat.validate(protocol)?;
            Policy::new(
                protocol,
                &entry.reasoning_efforts,
                config.reasoning,
                config.thinking_budgets,
                compat.force_adaptive_thinking,
                Some(entry.output_capacity.get()),
            )?;
        }
        if entry.endpoints.as_ref().is_some_and(|values| {
            values.is_empty() || values.iter().any(|value| !valid_endpoint(value))
        }) {
            return Err("invalid model endpoints");
        }
        if protocol.is_some()
            && entry
                .input
                .as_ref()
                .filter(|list| !list.is_empty())
                .or(config.default_input.as_ref())
                .is_some_and(|list| list.contains(&Input::Image))
        {
            config
                .image_policy
                .bind(super::model_defaults::image_resize(id, &entry.id))?;
        }
    }
    Ok(config)
}

pub(super) fn valid_endpoint(path: &str) -> bool {
    path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/{}:._-".contains(&b))
        && !path.contains("://")
}

pub(super) fn validate_provider(id: &str, spec: &Value) -> Result<(), &'static str> {
    if id.trim().is_empty() || id == super::model::PROVIDER {
        return Err("provider ID is empty or reserved");
    }
    parse_provider(id, spec).map(|_| ())
}

fn build_route(
    id: &str,
    name: &str,
    spec: &Value,
    generation: &Value,
    client: &Client,
    credentials: &CredentialSnapshot<'_>,
    preparation: super::request_image::Config,
    owner: &std::sync::Arc<std::fs::File>,
) -> Result<Route, &'static str> {
    let config = parse_provider(id, spec)?;
    let first = config.models.first().expect("nonempty model catalog");
    let probe_api = Protocol::parse(&first.api);
    let probe_base = config.base_url.as_deref().unwrap_or(&first.base_url);
    let auth = super::provider_auth::resolve(
        id,
        config
            .api_key_env
            .iter()
            .chain(&config.api_key_fallback_envs)
            .map(String::as_str),
        credentials,
    );
    let name = config
        .display_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| name.into());
    let mut route = Route {
        deepseek: None,
        models: BTreeMap::new(),
        entries: Vec::new(),
        name,
        probe: probe_api
            .map(|probe_api| -> Result<Probe, &'static str> {
                Ok(Probe {
                    listing: listing_endpoint(probe_base)?,
                    auth: auth.clone().for_protocol(probe_api),
                    protocol: probe_api,
                })
            })
            .transpose()?,
    };
    for entry in config.models {
        let mut endpoints =
            super::media_routes::model_endpoints(&entry.id, &entry.api, entry.endpoints.as_deref());
        super::media_routes::enroll_preferences(generation, id, &entry.id, &mut endpoints);
        let Some(protocol) = Protocol::parse(&entry.api) else {
            // Google has a media transport only; its conversation endpoint must never be advertised.
            endpoints.retain(|endpoint| {
                !matches!(
                    endpoint.as_str(),
                    "generateContent" | "chat/completions" | "responses" | "messages"
                )
            });
            if !endpoints.is_empty() {
                route.entries.push(json!({"id":entry.id,"name":entry.name.as_deref().unwrap_or(&entry.id),"endpoints":endpoints}));
            }
            continue;
        };
        let endpoint = model_endpoint(&entry.base_url, protocol)?;
        let compat = Compat::merged(&config.compat, &entry.compat);
        let reasoning = Policy::new(
            protocol,
            &entry.reasoning_efforts,
            config.reasoning,
            config.thinking_budgets,
            compat.force_adaptive_thinking,
            Some(entry.output_capacity.get()),
        )?;
        let label = entry
            .name
            .as_deref()
            .filter(|label| !label.trim().is_empty())
            .unwrap_or(&entry.id);
        let mut metadata = json!({"id":entry.id,"name":label,"endpoints":endpoints});
        if super::service_tier::Tier::supported(protocol) {
            metadata["serviceTiers"] = json!(["standard", "priority"]);
        }
        if let Some(reasoning) = reasoning.metadata() {
            metadata["reasoning"] = reasoning;
        }
        route.entries.push(metadata);
        if endpoints.iter().any(|endpoint| endpoint == protocol.path()) {
            let images = entry
                .input
                .as_ref()
                .filter(|list| !list.is_empty())
                .or(config.default_input.as_ref())
                .is_some_and(|list| list.contains(&Input::Image));
            let mut model = Model::route(
                client,
                endpoint.clone(),
                id.into(),
                entry.id.clone(),
                auth.clone().for_protocol(protocol),
                images,
                entry.max_tokens.map(NonZeroU64::get).or_else(|| {
                    (protocol == Protocol::Anthropic).then_some(entry.output_capacity.get())
                }),
                protocol,
            );
            model.reasoning = reasoning;
            model.output_capacity = Some(entry.output_capacity.get());
            model.context_window = entry.context_window.map(NonZeroU64::get);
            model.compat = compat;
            model.retry_policy = Some(config.retry_policy.clone());
            if images {
                model.pi_ai_images = Some(super::pi_ai_images::RouteImages {
                    policy: config
                        .image_policy
                        .bind(super::model_defaults::image_resize(id, &entry.id))?,
                    preparation,
                    owner: std::sync::Arc::clone(owner),
                });
            }
            route.models.insert(entry.id, model);
        }
    }
    if route.entries.is_empty() {
        return Err("this provider has no models supported by the native Host");
    }
    Ok(route)
}

fn model_endpoint(base: &str, protocol: Protocol) -> Result<Url, &'static str> {
    resource_url(base, &protocol.path().split('/').collect::<Vec<_>>())
}

pub(super) fn listing_endpoint(base: &str) -> Result<Url, &'static str> {
    resource_url(base, &["models"])
}

fn resource_url(base: &str, resource: &[&str]) -> Result<Url, &'static str> {
    let mut endpoint = Model::endpoint(base)
        .filter(|url| url.query().is_none())
        .ok_or("expected an HTTPS or IPv4 loopback base URL without a query")?;
    let path = endpoint.path().trim_end_matches('/');
    let path = path
        .strip_suffix("/chat/completions")
        .or_else(|| path.strip_suffix("/responses"))
        .or_else(|| path.strip_suffix("/messages"))
        .unwrap_or(path)
        .to_owned();
    endpoint.set_path(&path);
    endpoint
        .path_segments_mut()
        .map_err(|_| "invalid provider base URL")?
        .pop_if_empty()
        .extend(resource);
    Ok(endpoint)
}

#[cfg(test)]
mod media_tests {
    use super::*;

    #[tokio::test]
    async fn unavailable_authentication_keeps_exact_route_metadata_without_making_it_routable() {
        let home = tempfile::tempdir().unwrap();
        let settings = std::sync::Arc::new(
            super::super::profile::Settings::open(
                home.path(),
                Selection::new("provider-a", "same-model"),
            )
            .unwrap(),
        );
        let credentials =
            std::sync::Arc::new(super::super::credentials::Credentials::open(home.path()).unwrap());
        let pool = super::super::account_pool::Pool::new(
            credentials,
            settings,
            tokio::sync::broadcast::channel(8).0,
            tokio::sync::watch::channel(false).0,
        );
        let mut routes = BTreeMap::new();
        for (provider, context) in [("provider-a", 4096), ("provider-b", 8192)] {
            let mut model = Model::route(
                &Client::new(),
                Url::parse("https://fixture.example/v1/responses").unwrap(),
                provider.into(),
                "same-model".into(),
                Auth::Unavailable("missing key"),
                false,
                None,
                Protocol::Responses,
            );
            model.context_window = Some(context);
            routes.insert(
                provider.into(),
                Route {
                    deepseek: None,
                    name: provider.into(),
                    models: BTreeMap::from([("same-model".into(), model)]),
                    entries: vec![],
                    probe: None,
                },
            );
        }
        let catalog = Catalog {
            default: Selection::new("provider-a", "same-model"),
            tool_mode: code::Mode::default(),
            speed: super::super::service_tier::Tier::default(),
            routes,
            directory: vec![],
            failures: vec![],
            deepseek_account: None,
            deepseek_account_enabled: false,
            account_probe: Err("unavailable"),
            account_pool: pool,
        };
        for (provider, context) in [("provider-a", 4096), ("provider-b", 8192)] {
            let selection = Selection::new(provider, "same-model");
            assert!(catalog.resolve(&selection).is_err());
            assert_eq!(
                catalog.access_model(&selection).unwrap().access().await,
                json!({"provider":provider,"model":"same-model","mode":"unknown","contextWindow":context})
            );
        }
        assert!(catalog
            .access_model(&Selection::new("provider-c", "same-model"))
            .is_err());
        assert!(catalog
            .access_model(&Selection::new("provider-a", "missing-model"))
            .is_err());
    }

    #[test]
    fn installed_providers_resolve_every_supported_conversation_protocol_on_a_custom_gateway() {
        let installed: Value =
            serde_json::from_str(include_str!("../resources/model-catalog.json")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let credentials = super::super::credentials::Credentials::open(home.path()).unwrap();
        let snapshot = credentials.snapshot();
        let owner = std::sync::Arc::new(tempfile::tempfile().unwrap());
        let client = Client::new();
        let mut checked = HashSet::new();
        for (id, entries) in installed["providers"].as_object().unwrap() {
            let apis: HashSet<_> = entries
                .as_object()
                .unwrap()
                .values()
                .filter_map(|entry| Protocol::parse(entry["api"].as_str()?).map(|api| api.id()))
                .collect();
            if apis.is_empty() {
                continue;
            }
            let route = build_route(
                id,
                id,
                &json!({"baseURL":"http://127.0.0.1:1/v1"}),
                &json!({}),
                &client,
                &snapshot,
                super::super::request_image::Config::default(),
                &owner,
            )
            .unwrap_or_else(|error| panic!("{id}: {error}"));
            for api in apis {
                let model = route
                    .models
                    .values()
                    .find(|model| model.protocol.id() == api)
                    .unwrap_or_else(|| panic!("no model for {id}/{api}"));
                assert_eq!(&model.provider, id);
                assert_eq!(entries[&model.id]["api"], api);
                checked.insert(api);
            }
        }
        assert_eq!(
            checked,
            Protocol::ALL.map(Protocol::id).into_iter().collect()
        );
    }

    #[test]
    fn provider_routes_require_usable_models_and_preserve_media_and_compatible_endpoints() {
        let home = tempfile::tempdir().unwrap();
        let credentials = super::super::credentials::Credentials::open(home.path()).unwrap();
        let snapshot = credentials.snapshot();
        let owner = std::sync::Arc::new(tempfile::tempfile().unwrap());
        let client = Client::new();
        let build = |id: &str, spec: &Value| {
            build_route(
                id,
                id,
                spec,
                &json!({}),
                &client,
                &snapshot,
                super::super::request_image::Config::default(),
                &owner,
            )
        };
        let unsupported = json!({"api":"google-generative-ai","baseURL":"http://127.0.0.1:1/v1",
            "models":[{"id":"text-only"}]});
        assert!(parse_provider("custom-google", &unsupported).is_ok());
        assert!(matches!(
            build("custom-google", &unsupported),
            Err("this provider has no models supported by the native Host")
        ));

        let media = build("custom-media", &json!({"api":"google-generative-ai",
            "baseURL":"http://127.0.0.1:2/v1","models":[{"id":"image-only","endpoints":["images/generations"]}]})).unwrap();
        assert_eq!(media.entries.len(), 1);
        assert_eq!(media.entries[0]["endpoints"], json!(["images/generations"]));
        assert!(media.models.is_empty());
        assert!(media.probe.is_none());
        for (id, api, endpoint) in [
            (
                "custom-completions",
                "openai-completions",
                "chat/completions",
            ),
            ("custom-messages", "anthropic-messages", "messages"),
        ] {
            let route = build(
                id,
                &json!({"api":api,"baseURL":"http://127.0.0.1:3/v1",
                "models":[{"id":"same-model"}]}),
            )
            .unwrap();
            assert_eq!(route.models.len(), 1);
            assert_eq!(route.entries[0]["endpoints"], json!([endpoint]));
        }
    }

    fn image_provider() -> Value {
        json!({"api":"openai-completions","baseURL":"http://127.0.0.1:1/v1","models":[{"id":"vision","input":["text","image"]}]})
    }

    #[test]
    fn provider_image_policy_is_validated_without_accepting_model_or_internal_aliases() {
        let mut value = image_provider();
        value["maxRequestImages"] = json!(3);
        value["requestImageMaxDimension"] = json!(512);
        let parsed =
            parse_provider("image-fixture", &value).unwrap_or_else(|error| panic!("{error}"));
        let policy = parsed.image_policy.bind(None).unwrap();
        assert_eq!(policy.record()["maxRequestImages"], 3);
        assert_eq!(policy.record()["imageOffloadCountQuantum"], 3);
        assert_eq!(policy.record()["maxWidth"], 512);
        for (key, bad) in [
            ("maxRequestImageBytes", json!(0)),
            ("requestImageBudgetCount", json!(0)),
            ("requestImageMaxBytes", json!(null)),
            ("imageOffloadCountQuantum", json!(4)),
            ("maxImageBytes", json!(1024)),
            ("imageTargetBytes", json!(1024)),
        ] {
            let mut invalid = value.clone();
            invalid[key] = bad;
            assert!(parse_provider("image-fixture", &invalid).is_err(), "{key}");
        }
        let mut invalid = value;
        invalid["models"][0]["inputLimits"] = json!({"images":{"resize":{"maxBytes":4}}});
        assert!(parse_provider("image-fixture", &invalid).is_err());
    }

    #[test]
    fn gemini_media_catalog_never_constructs_a_conversation_or_probe() {
        let route = gemini_media_route(&json!({})).unwrap();
        assert!(route.models.is_empty());
        assert!(route.probe.is_none());
        assert_eq!(
            route.entries,
            json!([
            {"id":"gemini-web-image","name":"Gemini Web Image","endpoints":["images/generations"]},
            {"id":"gemini-web-video","name":"Gemini Web Video","endpoints":["videos"]}])
            .as_array()
            .unwrap()
            .clone()
        );
        let route=gemini_media_route(&json!({"models":[{"id":"gemini-web-video","name":"Configured Video","inputModalities":["text","image"]}]})).unwrap();
        assert_eq!(route.entries,json!([{"id":"gemini-web-video","name":"Configured Video","endpoints":["videos"],"inputModalities":["text","image"]}]).as_array().unwrap().clone());
        assert!(route.models.is_empty());
        assert!(gemini_media_route(
            &json!({"models":[{"id":"conversation-model","endpoints":["chat/completions"]}]})
        )
        .is_err());
    }
}
