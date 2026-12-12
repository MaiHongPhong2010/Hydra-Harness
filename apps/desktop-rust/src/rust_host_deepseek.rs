//! The dedicated DeepSeek provider's configuration, advisory models and home-scoped identity.

use cap_std::{ambient_authority, fs::Dir};
use reqwest::{Client, Url};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use uuid::Uuid;

use super::{
    credentials::{CredentialSnapshot, valid_reference},
    deepseek_api_extensions,
    documents,
    model::{Auth, Model, Protocol},
    reasoning::{Level, Offers, Policy},
};

pub(super) const NAMESPACE: &str = "llm-deepseek";
pub(super) const PROVIDER: &str = "deepseek-official";
pub(super) const ACCOUNT_PROVIDER: &str = "deepseek-account";
pub(super) const ID_FILE: &str = ".anonymous-user-id";
const PUBLIC_URL: &str = "https://api.deepseek.com/anthropic";
const DEFAULT_INLINE_QUANTUM: u64 = 10 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Entry {
    pub id: String,
    name: Option<String>,
    description: Option<String>,
    context_window: Option<u64>,
    max_tokens: Option<u64>,
    images: bool,
    modalities: Vec<String>,
    endpoints: Vec<String>,
    image_pixel_budget: Option<u64>,
    image_target_bytes: Option<usize>,
    system_prompt_update: Option<&'static str>,
    tool_update: Option<&'static str>,
}

#[derive(Clone)]
pub(super) struct Config {
    base_url: Option<String>,
    proxy: Option<String>,
    api_key_env: String,
    fallback_refs: Vec<String>,
    disabled_thinking: bool,
    effort: Level,
    max_tokens: u64,
    context_window: u64,
    pub idle_ms: f64,
    pub image_bytes: u64,
    pub max_request_files_bytes: u64,
    pub max_images_per_request: usize,
    pub image_offload_byte_quantum: u64,
    pub inline_image_offload_byte_quantum: u64,
    pub image_offload_count_quantum: usize,
    pub files_policy: super::deepseek_files::Policy,
    pub models: Vec<Entry>,
    retry: super::retry::Policy,
}

impl Config {
    pub fn base_url(&self, credentials: &CredentialSnapshot<'_>) -> String {
        self.base_url
            .clone()
            .or_else(|| {
                credentials
                    .environment("DEEPSEEK_BASE_URL")
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| PUBLIC_URL.into())
    }

    pub fn max_tokens(&self) -> u64 {
        self.max_tokens
    }

    pub fn listing_client(&self, runtime: &Runtime) -> Result<Client, &'static str> {
        runtime.client(self.proxy.as_deref(), self.idle_ms)
    }

    pub fn inline_image_budget(&self) -> super::image_offload::Budget {
        self.image_budgets().inline
    }

    pub fn image_budgets(&self) -> ImageBudgets {
        let inline = super::image_offload::Budget {
            max_images: Some(self.max_images_per_request),
            max_bytes: Some(self.image_bytes),
            count_quantum: self.image_offload_count_quantum,
            byte_quantum: self.inline_image_offload_byte_quantum,
        };
        let files = super::image_offload::Budget {
            max_images: Some(self.max_images_per_request),
            max_bytes: Some(self.max_request_files_bytes),
            count_quantum: self.image_offload_count_quantum,
            byte_quantum: self.image_offload_byte_quantum,
        };
        ImageBudgets { files, inline }
    }
}

pub(super) struct ImageBudgets {
    pub files: super::image_offload::Budget,
    pub inline: super::image_offload::Budget,
}

fn count(value: &Value, field: &str, default: u64) -> Result<u64, &'static str> {
    let result = super::usage::number(value.get(field))
        .map_err(|_| "DeepSeek counts must be safe integers")?
        .unwrap_or(default);
    if result == 0 {
        return Err("DeepSeek counts must be positive");
    }
    Ok(result)
}

fn bounded(
    value: &Value,
    field: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, &'static str> {
    let number = super::usage::number(value.get(field))
        .map_err(|_| "DeepSeek counts must be safe integers")?
        .unwrap_or(default);
    if !(min..=max).contains(&number) {
        return Err("DeepSeek count is outside its supported range");
    }
    Ok(number)
}

fn timer(value: &Value, field: &str, default: f64) -> Result<f64, &'static str> {
    value
        .get(field)
        .map(|value| {
            value
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0 && *value <= 2147483647.0)
                .ok_or("DeepSeek timeout must be positive and no greater than 2147483647ms")
        })
        .unwrap_or(Ok(default))
}

fn text(value: &Value, field: &str) -> Result<Option<String>, &'static str> {
    value
        .get(field)
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or("DeepSeek text fields must be strings")
        })
        .transpose()
}

fn fields(value: &Value, allowed: &[&str]) -> Result<(), &'static str> {
    let object = value
        .as_object()
        .ok_or("DeepSeek configuration must be a mapping")?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("unknown DeepSeek configuration field");
    }
    Ok(())
}

impl Config {
    pub fn defaults() -> Value {
        json!({"apiKeyEnv":"DEEPSEEK_API_KEY","maxTokens":256000,"defaultContextWindow":1000000,
        "streamIdleTimeoutMs":300000,"maxRequestFilesBytes":134217728,"maxInlineRequestImageBytes":20971520,
        "maxImagesPerRequest":600,"imageOffloadByteQuantum":67108864,"inlineImageOffloadByteQuantum":10485760,"imageOffloadCountQuantum":20,
        "fileUploadConcurrency":3,"fileUploadMaxRetries":2,"fileUploadRetryDelayMs":500,"filesApiTimeoutMs":20000,
        "fileExpiresAfterSeconds":604800,"fileRefreshMarginSeconds":3600,"fileQuotaCleanupBatch":100,"models":[
            {"id":"deepseek-v4-flash","name":"DeepSeek-V4-Flash","contextWindow":1000000,"inputModalities":["text"]},
            {"id":"deepseek-v4-pro","name":"DeepSeek-V4-Pro","contextWindow":1000000,"inputModalities":["text"]},
            {"id":"deepseek-v4-flash-vision-exp","name":"DeepSeek-V4-Flash-Vision-Exp","contextWindow":1000000,"inputModalities":["text","image"]},
            {"id":"deepseek-flash","name":"DeepSeek-V4.1-Flash","contextWindow":1048576,"inputModalities":["text","image"],"systemPromptUpdate":"in-history","toolUpdate":"addition-only"}
        ]})
    }

    pub fn parse(value: &Value) -> Result<Self, &'static str> {
        fields(
            value,
            &[
                "apiKeyEnv",
                "apiKeyFallbackEnvs",
                "baseURL",
                "proxy",
                "thinking",
                "reasoningEffort",
                "maxTokens",
                "defaultContextWindow",
                "models",
                "streamIdleTimeoutMs",
                "maxRequestImageBytes",
                "maxRequestFilesBytes",
                "maxInlineRequestImageBytes",
                "maxImagesPerRequest",
                "imageOffloadByteQuantum",
                "inlineImageOffloadByteQuantum",
                "imageOffloadCountQuantum",
                "fileUploadConcurrency",
                "fileUploadMaxRetries",
                "fileUploadRetryDelayMs",
                "filesApiTimeoutMs",
                "fileExpiresAfterSeconds",
                "fileRefreshMarginSeconds",
                "fileQuotaCleanupBatch",
                "retryPolicy",
            ],
        )?;
        let api_key_env = text(value, "apiKeyEnv")?.unwrap_or_else(|| "DEEPSEEK_API_KEY".into());
        if !valid_reference(&api_key_env) {
            return Err("DeepSeek requires a credential reference name");
        }
        let mut fallback_refs = Vec::new();
        if let Some(refs) = value.get("apiKeyFallbackEnvs") {
            for reference in refs
                .as_array()
                .ok_or("DeepSeek fallback references must be a list")?
            {
                let reference = reference
                    .as_str()
                    .filter(|name| valid_reference(name))
                    .ok_or("invalid DeepSeek fallback reference")?;
                if reference != api_key_env
                    && !fallback_refs.iter().any(|existing| existing == reference)
                {
                    fallback_refs.push(reference.into());
                }
            }
        }
        let disabled_thinking = match value.get("thinking") {
            None => false,
            Some(Value::String(mode)) if mode == "enabled" => false,
            Some(Value::String(mode)) if mode == "disabled" => true,
            _ => return Err("DeepSeek thinking must be enabled or disabled"),
        };
        let effort = match value.get("reasoningEffort") {
            None => {
                if disabled_thinking {
                    Level::Off
                } else {
                    Level::High
                }
            }
            Some(Value::String(effort)) => match effort.as_str() {
                "off" => Level::Off,
                "low" => Level::Low,
                "high" => Level::High,
                "max" => Level::Max,
                _ => return Err("unsupported DeepSeek reasoning effort"),
            },
            Some(_) => return Err("DeepSeek reasoning effort must be a string"),
        };
        if disabled_thinking && effort != Level::Off {
            return Err("DeepSeek thinking disabled permits only off effort");
        }
        let base_url = text(value, "baseURL")?;
        if let Some(base) = &base_url {
            route(base, None)?;
        }
        let proxy = text(value, "proxy")?.filter(|proxy| !proxy.trim().is_empty());
        if let Some(proxy) = &proxy {
            proxy_url(proxy)?;
        }
        let idle_ms = match value.get("streamIdleTimeoutMs") {
            None => 300000.0,
            Some(value) => value
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0 && *value <= 2147483647.0)
                .ok_or("invalid DeepSeek stream idle time")?,
        };
        let defaults = Self::defaults();
        let models = value
            .get("models")
            .unwrap_or(&defaults["models"])
            .as_array()
            .ok_or("DeepSeek models must be a list")?;
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for model in models {
            fields(
                model,
                &[
                    "id",
                    "name",
                    "description",
                    "contextWindow",
                    "maxTokens",
                    "inputModalities",
                    "endpoints",
                    "imagePixelBudget",
                    "imageTargetBytes",
                    "systemPromptUpdate",
                    "toolUpdate",
                ],
            )?;
            let id = text(model, "id")?
                .filter(|id| !id.is_empty())
                .ok_or("DeepSeek model requires an id")?;
            if !seen.insert(id.clone()) {
                return Err("duplicate DeepSeek model id");
            }
            let name = text(model, "name")?;
            let system_prompt_update = match model.get("systemPromptUpdate") {
                None => None,
                Some(Value::String(mode)) if mode == "in-history" => Some("in-history"),
                _ => return Err("DeepSeek systemPromptUpdate must be in-history when present"),
            };
            let tool_update = match model.get("toolUpdate") {
                None => None,
                Some(Value::String(mode)) if mode == "in-history" => Some("in-history"),
                Some(Value::String(mode)) if mode == "addition-only" => Some("addition-only"),
                _ => {
                    return Err(
                        "DeepSeek toolUpdate must be in-history or addition-only when present",
                    );
                }
            };
            if name.as_ref().is_some_and(String::is_empty) {
                return Err("DeepSeek model name must be nonempty");
            }
            let modalities = model
                .get("inputModalities")
                .cloned()
                .unwrap_or_else(|| json!(["text"]));
            let modalities = modalities
                .as_array()
                .filter(|values| !values.is_empty())
                .ok_or("DeepSeek modalities must be a nonempty list")?;
            let mut unique = HashSet::new();
            for modality in modalities {
                let name = modality
                    .as_str()
                    .filter(|name| matches!(*name, "text" | "image"))
                    .ok_or("unsupported DeepSeek modality")?;
                if !unique.insert(name) {
                    return Err("duplicate DeepSeek modality");
                }
            }
            let mut endpoints = Vec::new();
            if let Some(paths) = model.get("endpoints") {
                for path in paths
                    .as_array()
                    .ok_or("DeepSeek endpoints must be a list")?
                {
                    let path = path
                        .as_str()
                        .filter(|path| super::catalog::valid_endpoint(path))
                        .ok_or("DeepSeek endpoints must be relative paths")?;
                    endpoints.push(path.to_owned());
                }
            }
            if !unique.contains("image")
                && (model.get("imagePixelBudget").is_some()
                    || model.get("imageTargetBytes").is_some())
            {
                return Err("text-only DeepSeek models cannot declare image limits");
            }
            let image_pixel_budget = match model.get("imagePixelBudget") {
                None => None,
                Some(Value::String(value)) if value == "low" => Some(512 * 512),
                Some(_) => Some(count(model, "imagePixelBudget", 1)?),
            };
            let image_target_bytes = if unique.contains("image") {
                Some(bounded(
                    model,
                    "imageTargetBytes",
                    2097152,
                    1,
                    MAX_IMAGE_BYTES as u64,
                )? as usize)
            } else {
                None
            };
            entries.push(Entry {
                id,
                name,
                description: text(model, "description")?,
                context_window: model
                    .get("contextWindow")
                    .map(|_| count(model, "contextWindow", 1))
                    .transpose()?,
                max_tokens: model
                    .get("maxTokens")
                    .map(|_| count(model, "maxTokens", 1))
                    .transpose()?,
                images: unique.contains("image"),
                modalities: modalities
                    .iter()
                    .map(|value| value.as_str().unwrap().to_owned())
                    .collect(),
                endpoints,
                image_pixel_budget,
                image_target_bytes,
                system_prompt_update,
                tool_update,
            });
        }
        let retry = super::retry::Policy::parse(value.get("retryPolicy"))?;
        let legacy_inline = value
            .get("maxRequestImageBytes")
            .map(|_| count(value, "maxRequestImageBytes", 20971520))
            .transpose()?;
        let image_bytes = if value.get("maxInlineRequestImageBytes").is_some() {
            count(value, "maxInlineRequestImageBytes", 20971520)?
        } else {
            legacy_inline.unwrap_or(20971520)
        };
        let max_request_files_bytes = count(value, "maxRequestFilesBytes", 134217728)?;
        let max_images_per_request = usize::try_from(count(value, "maxImagesPerRequest", 600)?)
            .map_err(|_| "DeepSeek image count exceeds this platform")?;
        let image_offload_byte_quantum = count(value, "imageOffloadByteQuantum", 67108864)?;
        let legacy_quantum = legacy_inline.is_some()
            && value.get("maxInlineRequestImageBytes").is_none()
            && image_bytes < DEFAULT_INLINE_QUANTUM;
        let inline_image_offload_byte_quantum = count(
            value,
            "inlineImageOffloadByteQuantum",
            if legacy_quantum {
                1
            } else {
                DEFAULT_INLINE_QUANTUM
            },
        )?;
        let image_offload_count_quantum =
            usize::try_from(count(value, "imageOffloadCountQuantum", 20)?)
                .map_err(|_| "DeepSeek image count quantum exceeds this platform")?;
        if image_offload_byte_quantum > max_request_files_bytes
            || inline_image_offload_byte_quantum > image_bytes
            || image_offload_count_quantum > max_images_per_request
        {
            return Err("DeepSeek image offload quantum must not exceed its request budget");
        }
        let expires_after_seconds =
            bounded(value, "fileExpiresAfterSeconds", 604800, 3600, 2592000)?;
        let refresh_margin_seconds = bounded(
            value,
            "fileRefreshMarginSeconds",
            3600,
            0,
            expires_after_seconds - 1,
        )?;
        let files_policy = super::deepseek_files::Policy {
            expires_after_seconds,
            refresh_margin_seconds,
            quota_cleanup_batch: bounded(value, "fileQuotaCleanupBatch", 100, 1, 1000)? as usize,
            upload_concurrency: bounded(value, "fileUploadConcurrency", 3, 1, 3)? as usize,
            upload_timeout_ms: timer(value, "filesApiTimeoutMs", 20000.0)?,
            upload_max_retries: bounded(value, "fileUploadMaxRetries", 2, 0, 2)? as usize,
            upload_retry_delay_ms: bounded(value, "fileUploadRetryDelayMs", 500, 1, 2147483647)?,
        };
        Ok(Self {
            base_url,
            proxy,
            api_key_env,
            fallback_refs,
            disabled_thinking,
            effort,
            max_tokens: count(value, "maxTokens", 256000)?,
            context_window: count(value, "defaultContextWindow", 1000000)?,
            idle_ms,
            image_bytes,
            max_request_files_bytes,
            max_images_per_request,
            image_offload_byte_quantum,
            inline_image_offload_byte_quantum,
            image_offload_count_quantum,
            files_policy,
            models: entries,
            retry,
        })
    }

    pub fn schema() -> Value {
        let positive = json!({"type":"number"});
        let models = json!({"type":"list","inner":{"type":"object","dict":{
            "id":{"type":"string"},"name":{"type":"string"},"description":{"type":"string"},
            "contextWindow":positive,"maxTokens":positive,
            "inputModalities":{"type":"list","inner":{"type":"union","list":[{"type":"const","value":"text"},{"type":"const","value":"image"}]}},
            "endpoints":{"type":"list","inner":{"type":"string"}},
            "imagePixelBudget":{"type":"union","list":[positive,{"type":"const","value":"low"}]},
            "imageTargetBytes":{"type":"number","min":1,"max":MAX_IMAGE_BYTES,"step":1},
            "systemPromptUpdate":{"type":"const","value":"in-history"},
            "toolUpdate":{"type":"union","list":[{"type":"const","value":"in-history"},{"type":"const","value":"addition-only"}]}
        }}});
        let mut result = json!({"apiKeyEnv":{"type":"string"},"apiKeyFallbackEnvs":{"type":"list","inner":{"type":"string"}},
            "baseURL":{"type":"string"},"proxy":{"type":"string"},
            "thinking":{"type":"union","list":[{"type":"const","value":"enabled"},{"type":"const","value":"disabled"}]},
            "reasoningEffort":{"type":"union","list":(["off","low","high","max"].map(|value|json!({"type":"const","value":value})))},
            "maxTokens":positive,"defaultContextWindow":positive,"streamIdleTimeoutMs":positive,"maxRequestImageBytes":positive});
        let budgets = json!({"maxRequestFilesBytes":positive,"maxInlineRequestImageBytes":positive,"maxImagesPerRequest":positive,
            "imageOffloadByteQuantum":positive,"inlineImageOffloadByteQuantum":positive,"imageOffloadCountQuantum":positive});
        let files = json!({"fileUploadConcurrency":{"type":"number","min":1,"max":3,"step":1},"fileUploadMaxRetries":{"type":"number","min":0,"max":2,"step":1},
            "fileUploadRetryDelayMs":positive,"filesApiTimeoutMs":positive,"fileExpiresAfterSeconds":{"type":"number","min":3600,"max":2592000,"step":1},
            "fileRefreshMarginSeconds":{"type":"number","min":0,"step":1},"fileQuotaCleanupBatch":{"type":"number","min":1,"max":1000,"step":1}});
        let fields = result.as_object_mut().unwrap();
        fields.extend(budgets.as_object().unwrap().clone());
        fields.extend(files.as_object().unwrap().clone());
        fields.insert("models".into(), models);
        fields.insert("retryPolicy".into(), super::retry::Policy::schema());
        result
    }

    /// Resolve the prior inline-byte name before default fields can hide its supplied value.
    pub fn resolve(value: &Value) -> Result<Value, &'static str> {
        let parsed = Self::parse(value)?;
        let mut resolved = Self::defaults();
        resolved
            .as_object_mut()
            .unwrap()
            .extend(value.as_object().unwrap().clone());
        if value.get("maxRequestImageBytes").is_some()
            && value.get("maxInlineRequestImageBytes").is_none()
        {
            resolved["maxInlineRequestImageBytes"] = json!(parsed.image_bytes);
            if value.get("inlineImageOffloadByteQuantum").is_none() {
                resolved["inlineImageOffloadByteQuantum"] =
                    json!(parsed.inline_image_offload_byte_quantum);
            }
        }
        Self::parse(&resolved)?;
        Ok(resolved)
    }

    fn reasoning(&self, protocol: Protocol) -> Result<Policy, &'static str> {
        if self.disabled_thinking {
            return Ok(Policy::locked_off());
        }
        let mut levels = BTreeMap::from([(Level::Off, None)]);
        for level in [Level::Low, Level::High, Level::Max] {
            levels.insert(level, Some(level.id().into()));
        }
        Policy::new(
            protocol,
            &Offers::Levels(levels),
            Some(self.effort),
            None,
            None,
            None,
        )
    }
}

pub(super) fn endpoint(base: &str, suffix: &str) -> Result<Url, &'static str> {
    let mut url = Url::parse(base).map_err(|_| "DeepSeek requires an HTTP(S) base URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("DeepSeek requires an HTTP(S) base URL without userinfo, query or fragment");
    }
    let path = format!("{}/{}", url.path().trim_end_matches('/'), suffix);
    url.set_path(&path);
    Ok(url)
}

fn route(base: &str, endpoints: Option<&[String]>) -> Result<(Url, Protocol), &'static str> {
    let mut url = endpoint(base, "")?;
    let path = url.path().trim_end_matches('/').to_owned();
    let explicit_messages = path.ends_with("/messages");
    let explicit_completions = path.ends_with("/chat/completions");
    let messages_only = endpoints.is_some_and(|paths| {
        paths.iter().any(|path| path == "messages")
            && !paths.iter().any(|path| path == "chat/completions")
    });
    let anthropic_base = path.ends_with("/anthropic") || path.ends_with("/anthropic/v1");
    let protocol = if explicit_messages {
        Protocol::DeepSeekMessages
    } else if explicit_completions {
        Protocol::Completions
    } else if anthropic_base || messages_only {
        Protocol::DeepSeekMessages
    } else {
        Protocol::Completions
    };
    let required = if protocol == Protocol::Completions {
        "chat/completions"
    } else {
        "messages"
    };
    if endpoints
        .is_some_and(|paths| !paths.is_empty() && !paths.iter().any(|path| path == required))
    {
        return Err("the DeepSeek model does not support the configured conversation endpoint");
    }
    if explicit_messages || explicit_completions {
        url.set_path(&path);
    } else if protocol == Protocol::Completions {
        url.set_path(&format!("{path}/chat/completions"));
    } else {
        url.set_path(&format!(
            "{path}{}/messages",
            if path.ends_with("/v1") { "" } else { "/v1" }
        ));
    }
    Ok((url, protocol))
}

fn account_route(
    base: &str,
    endpoints: Option<&[String]>,
) -> Result<(Url, Protocol), &'static str> {
    if endpoints
        .is_some_and(|paths| !paths.is_empty() && !paths.iter().any(|path| path == "messages"))
    {
        return Err("the DeepSeek account model does not support Messages");
    }
    let mut url = endpoint(base, "")?;
    let path = url.path().trim_end_matches('/');
    let path = format!(
        "{path}{}/messages",
        if path.ends_with("/v1") { "" } else { "/v1" }
    );
    url.set_path(&path);
    Ok((url, Protocol::DeepSeekMessages))
}

fn listing_endpoint(base: &str, endpoints: Option<&[String]>) -> Result<Url, &'static str> {
    let (conversation, protocol) = route(base, endpoints)?;
    if protocol == Protocol::DeepSeekMessages {
        let mut url = conversation;
        url.set_path("/models");
        Ok(url)
    } else {
        let mut url = conversation;
        let path = url
            .path()
            .strip_suffix("/chat/completions")
            .unwrap()
            .to_owned();
        url.set_path(&format!("{path}/models"));
        Ok(url)
    }
}

fn proxy_url(value: &str) -> Result<Url, &'static str> {
    let url = Url::parse(value.trim()).map_err(|_| "DeepSeek proxy must be a valid HTTP(S) URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("DeepSeek proxy must use HTTP or HTTPS");
    }
    Ok(url)
}

#[derive(Clone)]
pub(super) struct AnonymousUserId(String);
impl AnonymousUserId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub(super) struct Runtime {
    profile: PathBuf,
    identity: OnceLock<AnonymousUserId>,
    _owner: Arc<std::fs::File>,
    client: std::sync::Mutex<Option<(Option<String>, u64, Client)>>,
    pub files: Arc<super::deepseek_files::Store>,
    pub extensions: deepseek_api_extensions::Registry,
    _subagent_headers: [deepseek_api_extensions::Registration; 2],
}
impl Runtime {
    pub fn new(profile: PathBuf, owner: Arc<std::fs::File>) -> Arc<Self> {
        let extensions = deepseek_api_extensions::Registry::default();
        let session_type = extensions
            .register_header("x-deepseek-harness-session-type", |identity| {
                Ok(identity.subagent.then(|| "subagent".to_owned()))
            })
            .expect("valid built-in subagent session header");
        let parent_id = extensions
            .register_header(
                "x-deepseek-harness-subagent-parent-session-id",
                |identity| {
                    Ok(identity
                        .parent_session_id
                        .filter(|_| identity.subagent)
                        .map(str::to_owned))
                },
            )
            .expect("valid built-in subagent parent header");
        Arc::new(Self {
            files: super::deepseek_files::Store::new(profile.clone(), Some(Arc::clone(&owner))),
            extensions,
            _subagent_headers: [session_type, parent_id],
            profile,
            identity: OnceLock::new(),
            _owner: owner,
            client: std::sync::Mutex::new(None),
        })
    }
    fn client(&self, proxy: Option<&str>, idle_ms: f64) -> Result<Client, &'static str> {
        let idle = idle_ms.floor().max(1.0) as u64;
        let mut cached = self.client.lock().unwrap();
        if let Some((stored, budget, client)) = &*cached {
            if stored.as_deref() == proxy && *budget == idle {
                return Ok(client.clone());
            }
        }
        let client = client(proxy, idle_ms)?;
        *cached = Some((proxy.map(str::to_owned), idle, client.clone()));
        Ok(client)
    }
    pub fn identity(&self) -> &AnonymousUserId {
        self.identity.get_or_init(|| {
            AnonymousUserId((|| {
                let created = Uuid::new_v4().to_string();
                let Ok(dir) = Dir::open_ambient_dir(&self.profile, ambient_authority()) else {
                    return created;
                };
                let read = || {
                    documents::read(&dir, ID_FILE, false).ok().and_then(|text| {
                        let value = text.trim();
                        (value.len() == 36 && Uuid::parse_str(value).is_ok())
                            .then(|| value.to_owned())
                    })
                };
                if let Some(value) = read() {
                    return value;
                }
                let lock = documents::lock(&dir, ID_FILE, Duration::from_secs(2));
                let Ok(_lock) = lock else {
                    return read().unwrap_or(created);
                };
                if let Some(value) = read() {
                    return value;
                }
                let _ = documents::publish(&dir, ID_FILE, format!("{created}\n").as_bytes());
                created
            })())
        })
    }
}

pub(super) struct Provider {
    pub config: Arc<Config>,
    pub client: Client,
    pub base: String,
    pub auth: Auth,
    runtime: Arc<Runtime>,
    preparation: super::request_image::Config,
    keys: Arc<[Key]>,
    provider: &'static str,
}

#[derive(Clone)]
enum Key {
    Ready(Auth),
    Failed(&'static str),
}

impl Key {
    fn auth(&self) -> io::Result<Auth> {
        match self {
            Self::Ready(auth) => Ok(auth.clone()),
            Self::Failed(code) => Err(super::model_failure::new(
                code,
                if *code == "MISSING_CREDENTIAL" {
                    "DeepSeek API key reference is unavailable"
                } else {
                    "DeepSeek API key cannot be used in an HTTP header"
                },
            )),
        }
    }
}

#[derive(Clone)]
pub(super) struct Call {
    pub config: Arc<Config>,
    pub runtime: Arc<Runtime>,
    pub cap_from_default: bool,
    pub preparation: super::request_image::Config,
    keys: Arc<[Key]>,
    pub key_index: Option<usize>,
    image_pixel_budget: Option<u64>,
    image_target_bytes: Option<usize>,
}

impl Call {
    pub fn with_auth(&mut self, auth: Auth) {
        self.keys = vec![Key::Ready(auth)].into();
        self.key_index = Some(0);
    }

    pub fn key_count(&self) -> usize {
        self.keys.len()
    }
    pub fn auth(&self) -> io::Result<Auth> {
        self.keys[self.key_index.unwrap_or(0)].auth()
    }
    pub fn idle(&self) -> Duration {
        Duration::from_millis(self.config.idle_ms.floor().max(1.0) as u64)
    }
    pub fn files_base(&self, messages_endpoint: &Url) -> Result<Url, &'static str> {
        let mut root = endpoint(messages_endpoint.as_str(), "")?;
        let path = root
            .path()
            .trim_end_matches('/')
            .strip_suffix("/messages")
            .ok_or("DeepSeek Files require a Messages endpoint")?
            .to_owned();
        root.set_path(&path);
        Ok(root)
    }
    pub fn image_target(
        &self,
        attachment: &super::attachments::Reference,
    ) -> super::request_image::Target {
        let (width, height) = attachment.dimensions();
        let (width, height) = request_dimensions(width, height, self.image_pixel_budget);
        super::request_image::Target {
            width,
            height,
            max_image_bytes: MAX_IMAGE_BYTES,
            image_target_bytes: self.image_target_bytes.unwrap_or(2097152),
        }
    }

    /// Price the route's sent image dimensions using DeepSeek's published v41 token grid.
    pub fn image_visual_tokens(&self, attachment: &super::attachments::Reference) -> u64 {
        let target = self.image_target(attachment);
        image_visual_tokens(target.width, target.height)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ImageGrid {
    width: u64,
    height: u64,
    columns: u64,
    rows: u64,
    tokens: u64,
}

fn image_grid(width: u64, height: u64) -> ImageGrid {
    let columns = (width / 14).div_ceil(3);
    let rows = (height / 14).div_ceil(3);
    ImageGrid {
        width,
        height,
        columns,
        rows,
        tokens: rows * (columns + 1) + 2,
    }
}

fn solve_image_grid(width: u64, height: u64) -> ImageGrid {
    let aspect = height as f64 / width as f64;
    let ideal_width = (1022.0 / aspect + 0.25).sqrt() - 0.5;
    let ideal_height = ideal_width * aspect;
    let (width, height) = if ideal_width < 1.0 {
        (42, 511 * 42)
    } else if ideal_height < 1.0 {
        (1021 * 42, 42)
    } else {
        let scale = (ideal_width.trunc() * 42.0 / width as f64)
            .min(ideal_height.trunc() * 42.0 / height as f64);
        (
            ((width as f64 * scale / 14.0).trunc() * 14.0) as u64,
            ((height as f64 * scale / 14.0).trunc() * 14.0) as u64,
        )
    };
    image_grid(width, height)
}

fn resize_image_grid(width: u64, height: u64) -> ImageGrid {
    let mut width = width;
    let mut height = height;
    let pixels = width * height;
    if pixels > 0 && pixels < 544 * 544 {
        let scale = ((544 * 544) as f64 / pixels as f64).sqrt();
        width = (width as f64 * scale).trunc() as u64;
        height = (height as f64 * scale).trunc() as u64;
    }
    let padded = image_grid(width.div_ceil(14) * 14, height.div_ceil(14) * 14);
    if padded.tokens <= 1024 {
        padded
    } else {
        solve_image_grid(width, height)
    }
}

fn image_visual_tokens(width: u32, height: u32) -> u64 {
    let mut current = resize_image_grid(u64::from(width), u64::from(height));
    for _ in 1..10 {
        let next = resize_image_grid(current.width, current.height);
        if next == current {
            return current.tokens;
        }
        current = next;
    }
    unreachable!("DeepSeek image token grid did not converge")
}

fn long_edge(width: u32, height: u32, edge: u32) -> (u32, u32) {
    if edge >= width.max(height) {
        return (width, height);
    }
    if width >= height {
        (
            edge,
            (f64::from(edge) * f64::from(height) / f64::from(width))
                .round()
                .max(1.0) as u32,
        )
    } else {
        (
            (f64::from(edge) * f64::from(width) / f64::from(height))
                .round()
                .max(1.0) as u32,
            edge,
        )
    }
}

/// Pinned request geometry: explicit pixel caps, otherwise the provider's 14px/3:1 token grid.
fn request_dimensions(width: u32, height: u32, pixels: Option<u64>) -> (u32, u32) {
    let projected = if let Some(pixels) = pixels {
        let scale = (pixels as f64 / (f64::from(width) * f64::from(height)))
            .sqrt()
            .min(1.0);
        if scale == 1.0 {
            (width, height)
        } else {
            let landscape = width >= height;
            let (major, minor) = if landscape {
                (width, height)
            } else {
                (height, width)
            };
            let mut long = (f64::from(major) * scale).floor().max(1.0) as u32;
            let short = |long: u32| {
                (f64::from(long) * f64::from(minor) / f64::from(major))
                    .round()
                    .max(1.0) as u32
            };
            while u64::from(long) * u64::from(short(long)) > pixels && long > 1 {
                long -= 1;
            }
            if landscape {
                (long, short(long))
            } else {
                (short(long), long)
            }
        }
    } else {
        let grid_width = u64::from(width).div_ceil(42);
        let grid_height = u64::from(height).div_ceil(42);
        if grid_height * (grid_width + 1) + 2 <= 1024 {
            (width, height)
        } else {
            let solved = solve_image_grid(u64::from(width), u64::from(height));
            long_edge(
                width,
                height,
                if width >= height {
                    solved.width as u32
                } else {
                    solved.height as u32
                },
            )
        }
    };
    if projected.0.max(projected.1) > 4096 {
        long_edge(width, height, 4096)
    } else {
        projected
    }
}

impl Provider {
    pub fn account(
        config: Config,
        base: String,
        auth: Arc<super::authorization::Runtime>,
        runtime: Arc<Runtime>,
        preparation: super::request_image::Config,
    ) -> Result<Self, &'static str> {
        account_route(&base, None)?;
        let client = runtime.client(config.proxy.as_deref(), config.idle_ms)?;
        let auth = Auth::DeepSeekAccount(auth);
        Ok(Self {
            config: Arc::new(config),
            client,
            base,
            keys: vec![Key::Ready(auth.clone())].into(),
            auth,
            runtime,
            preparation,
            provider: ACCOUNT_PROVIDER,
        })
    }

    pub fn discovery(
        &self,
        base: Option<&str>,
        proxy: Option<&str>,
        key: Option<&str>,
    ) -> Result<(Client, Url, Auth), String> {
        if self.provider == ACCOUNT_PROVIDER {
            return Err("DeepSeek Account discovery requires its account model catalog".into());
        }
        let draft_base = base.unwrap_or(&self.base);
        let endpoints = self
            .config
            .models
            .first()
            .filter(|_| {
                self.config.models.iter().all(|entry| {
                    entry.endpoints.iter().any(|path| path == "messages")
                        && !entry
                            .endpoints
                            .iter()
                            .any(|path| path == "chat/completions")
                })
            })
            .map(|entry| entry.endpoints.as_slice());
        let draft_route = route(draft_base, endpoints)?;
        let configured_route = route(&self.base, endpoints)?;
        let url = listing_endpoint(draft_base, endpoints)?;
        let proxy = proxy
            .map(|value| (!value.trim().is_empty()).then_some(value))
            .unwrap_or(self.config.proxy.as_deref());
        let saved_route = draft_route.0 == configured_route.0
            && draft_route.1 == configured_route.1
            && proxy == self.config.proxy.as_deref();
        let auth = match key {
            Some(key) => Auth::supplied(key).map_err(|error| error.to_string())?,
            None if saved_route => self.keys[0].auth().map_err(|error| error.to_string())?,
            None => {
                return Err("a draft DeepSeek endpoint or proxy requires its own API key".into());
            }
        };
        let client = self.runtime.client(proxy, self.config.idle_ms)?;
        Ok((client, url, auth.for_protocol(draft_route.1)))
    }

    pub fn new(
        config: Config,
        credentials: &CredentialSnapshot<'_>,
        runtime: Arc<Runtime>,
        preparation: super::request_image::Config,
    ) -> Result<Self, &'static str> {
        let base = config.base_url(credentials);
        route(&base, None)?;
        let client = runtime.client(config.proxy.as_deref(), config.idle_ms)?;
        let keys: Arc<[Key]> = std::iter::once(config.api_key_env.as_str())
            .chain(config.fallback_refs.iter().map(String::as_str))
            .map(|reference| match credentials.key(reference) {
                None => Key::Failed("MISSING_CREDENTIAL"),
                Some(value) => match Auth::supplied(value) {
                    Ok(auth) => Key::Ready(auth),
                    Err(_) => Key::Failed("INVALID_CREDENTIAL"),
                },
            })
            .collect::<Vec<_>>()
            .into();
        let auth = keys[0]
            .auth()
            .unwrap_or(Auth::Unavailable("DeepSeek primary API key is unavailable"));
        Ok(Self {
            config: Arc::new(config),
            client,
            base,
            auth,
            runtime,
            preparation,
            keys,
            provider: PROVIDER,
        })
    }

    pub fn entries(&self) -> Vec<Value> {
        let reasoning = self
            .config
            .reasoning(self.route(None).expect("validated DeepSeek base URL").1)
            .expect("validated DeepSeek thinking policy")
            .metadata();
        self.config.models.iter().map(|entry|{
            let mut value=json!({"id":entry.id,"name":entry.name.as_deref().unwrap_or(&entry.id),"inputModalities":entry.modalities,"reasoning":reasoning});
            if let Some(description)=&entry.description {value["description"]=json!(description);}
            if !entry.endpoints.is_empty(){value["endpoints"]=json!(entry.endpoints);}
            if self.route(Some(&entry.endpoints)).is_ok_and(|(_, protocol)| protocol == Protocol::DeepSeekMessages) {
                if let Some(mode) = entry.system_prompt_update {value["systemPromptUpdate"]=json!(mode);}
                if let Some(mode) = entry.tool_update {value["toolUpdate"]=json!(mode);}
            }
            value
        }).collect()
    }

    pub fn model(&self, id: &str) -> io::Result<Model> {
        let entry = self.config.models.iter().find(|entry| entry.id == id);
        let (endpoint, protocol) = self
            .route(entry.map(|entry| entry.endpoints.as_slice()))
            .map_err(|message| super::model_failure::new("UNSUPPORTED_MODEL_ENDPOINT", message))?;
        let mut model = Model::route(
            &self.client,
            endpoint,
            self.provider.into(),
            id.into(),
            self.auth.clone(),
            entry.is_some_and(|entry| entry.images),
            Some(
                entry
                    .and_then(|entry| entry.max_tokens)
                    .unwrap_or(self.config.max_tokens),
            ),
            protocol,
        );
        model.context_window = Some(
            entry
                .and_then(|entry| entry.context_window)
                .unwrap_or(self.config.context_window),
        );
        if protocol == Protocol::DeepSeekMessages {
            model.system_prompt_update = entry.and_then(|entry| entry.system_prompt_update);
            model.tool_update = entry.and_then(|entry| entry.tool_update);
        }
        model.reasoning = self
            .config
            .reasoning(protocol)
            .expect("validated DeepSeek thinking policy");
        model.retry_policy = Some(self.config.retry.clone());
        model.deepseek = Some(Call {
            config: Arc::clone(&self.config),
            runtime: Arc::clone(&self.runtime),
            cap_from_default: true,
            preparation: self.preparation,
            keys: Arc::clone(&self.keys),
            key_index: None,
            image_pixel_budget: entry.and_then(|entry| entry.image_pixel_budget),
            image_target_bytes: entry.and_then(|entry| entry.image_target_bytes),
        });
        Ok(model)
    }

    fn route(&self, endpoints: Option<&[String]>) -> Result<(Url, Protocol), &'static str> {
        if self.provider == ACCOUNT_PROVIDER {
            account_route(&self.base, endpoints)
        } else {
            route(&self.base, endpoints)
        }
    }
}

pub(super) fn client(proxy: Option<&str>, idle_ms: f64) -> Result<Client, &'static str> {
    let mut builder = Model::client_builder()
        .connect_timeout(Duration::from_millis(idle_ms.floor().max(1.0) as u64));
    if let Some(proxy) = proxy {
        builder = builder.proxy(
            reqwest::Proxy::all(proxy_url(proxy)?).map_err(|_| "invalid DeepSeek HTTP proxy")?,
        );
    }
    builder
        .build()
        .map_err(|_| "could not create the DeepSeek HTTP client")
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn model_update_capabilities_use_exact_pinned_values_and_defaults() {
        let defaults = Config::parse(&json!({})).unwrap();
        let flash = defaults
            .models
            .iter()
            .find(|entry| entry.id == "deepseek-flash")
            .unwrap();
        assert_eq!(flash.system_prompt_update, Some("in-history"));
        assert_eq!(flash.tool_update, Some("addition-only"));
        let pro = defaults
            .models
            .iter()
            .find(|entry| entry.id == "deepseek-v4-pro")
            .unwrap();
        assert_eq!(pro.system_prompt_update, None);
        assert_eq!(pro.tool_update, None);
        for (field, value) in [
            ("systemPromptUpdate", json!("leading-only")),
            ("systemPromptUpdate", Value::Null),
            ("toolUpdate", json!("leading-only")),
            ("toolUpdate", json!(false)),
        ] {
            let mut model = json!({"id":"configured"});
            model[field] = value;
            assert!(Config::parse(&json!({"models":[model]})).is_err());
        }
        for tools in ["in-history", "addition-only"] {
            let config = Config::parse(&json!({"models":[{"id":"configured","systemPromptUpdate":"in-history","toolUpdate":tools}]})).unwrap();
            assert_eq!(config.models[0].system_prompt_update, Some("in-history"));
            assert_eq!(config.models[0].tool_update, Some(tools));
        }
    }

    fn capability_provider(base: &str, provider: &'static str) -> (tempfile::TempDir, Provider) {
        let profile = tempfile::tempdir().unwrap();
        let owner = Arc::new(std::fs::File::create(profile.path().join("owner")).unwrap());
        let runtime = Runtime::new(profile.path().to_owned(), owner);
        let config = Arc::new(Config::parse(&json!({})).unwrap());
        let client = client(None, config.idle_ms).unwrap();
        let provider = Provider {
            config,
            client,
            base: base.into(),
            auth: Auth::Anonymous,
            runtime,
            preparation: super::super::request_image::Config::default(),
            keys: vec![Key::Ready(Auth::Anonymous)].into(),
            provider,
        };
        (profile, provider)
    }

    #[test]
    fn messages_routes_publish_and_record_declared_capabilities_but_legacy_routes_do_not() {
        for provider in [PROVIDER, ACCOUNT_PROVIDER] {
            let (_profile, provider) = capability_provider(PUBLIC_URL, provider);
            let model = provider.model("deepseek-flash").unwrap();
            assert!(model.protocol == Protocol::DeepSeekMessages);
            assert_eq!(model.system_prompt_update, Some("in-history"));
            assert_eq!(model.tool_update, Some("addition-only"));
            let entry = provider
                .entries()
                .into_iter()
                .find(|entry| entry["id"] == "deepseek-flash")
                .unwrap();
            assert_eq!(entry["systemPromptUpdate"], "in-history");
            assert_eq!(entry["toolUpdate"], "addition-only");
            let header = model.header(&[], None);
            assert_eq!(header["config"]["systemPromptUpdate"], "in-history");
            assert_eq!(header["config"]["toolUpdate"], "addition-only");
            let unknown = provider.model("uncatalogued").unwrap();
            assert_eq!(unknown.system_prompt_update, None);
            assert_eq!(unknown.tool_update, None);
        }
        let (_profile, provider) = capability_provider("https://example.test/v1", PROVIDER);
        let model = provider.model("deepseek-flash").unwrap();
        assert!(model.protocol == Protocol::Completions);
        assert_eq!(model.system_prompt_update, None);
        assert_eq!(model.tool_update, None);
        let header = model.header(&[], None);
        assert!(header["config"].get("systemPromptUpdate").is_none());
        assert!(header["config"].get("toolUpdate").is_none());
        assert!(
            provider
                .entries()
                .iter()
                .all(|entry| entry.get("systemPromptUpdate").is_none()
                    && entry.get("toolUpdate").is_none())
        );
    }

    #[test]
    fn account_routes_always_use_messages_and_enforce_listed_endpoint_support() {
        for (base, path) in [
            ("https://example.test/custom", "/custom/v1/messages"),
            ("https://example.test/custom/v1/", "/custom/v1/messages"),
            (PUBLIC_URL, "/anthropic/v1/messages"),
        ] {
            let (url, protocol) = account_route(base, None).unwrap();
            assert_eq!(url.path(), path);
            assert!(protocol == Protocol::DeepSeekMessages);
        }
        assert!(account_route("https://example.test", Some(&["chat/completions".into()])).is_err());
        assert!(account_route("https://example.test", Some(&["messages".into()])).is_ok());
        assert!(account_route("https://user:secret@example.test", None).is_err());
    }

    #[test]
    fn dedicated_messages_defaults_preserve_explicit_legacy_routes() {
        for (base, path, protocol) in [
            (
                PUBLIC_URL,
                "/anthropic/v1/messages",
                Protocol::DeepSeekMessages,
            ),
            (
                "https://example.test/v1/",
                "/v1/chat/completions",
                Protocol::Completions,
            ),
            (
                "https://example.test/v1/chat/completions",
                "/v1/chat/completions",
                Protocol::Completions,
            ),
            (
                "https://example.test/anthropic/v1",
                "/anthropic/v1/messages",
                Protocol::DeepSeekMessages,
            ),
            (
                "https://example.test/custom/messages",
                "/custom/messages",
                Protocol::DeepSeekMessages,
            ),
            (
                "https://example.test/custom/v1/messages",
                "/custom/v1/messages",
                Protocol::DeepSeekMessages,
            ),
            (
                "https://example.test/custom",
                "/custom/chat/completions",
                Protocol::Completions,
            ),
            (
                "https://example.test",
                "/chat/completions",
                Protocol::Completions,
            ),
            (
                "https://example.test/different",
                "/different/chat/completions",
                Protocol::Completions,
            ),
        ] {
            let actual = route(base, None).unwrap();
            assert_eq!(actual.0.path(), path);
            assert!(actual.1 == protocol);
        }
        let chat = vec!["chat/completions".into()];
        assert!(
            route("https://example.test/custom", Some(&chat)).unwrap().1 == Protocol::Completions
        );
        assert!(route("https://example.test/custom/messages", Some(&chat)).is_err());
        let messages = vec!["messages".into()];
        let only_messages = route("https://example.test/v1", Some(&messages)).unwrap();
        assert!(only_messages.1 == Protocol::DeepSeekMessages);
        assert_eq!(only_messages.0.path(), "/v1/messages");
        assert!(route("https://example.test/v1/chat/completions", Some(&messages)).is_err());
        assert_eq!(
            listing_endpoint("https://example.test/custom/messages", None)
                .unwrap()
                .path(),
            "/models"
        );
        assert_eq!(
            listing_endpoint("https://example.test/v1/chat/completions", None)
                .unwrap()
                .path(),
            "/v1/models"
        );
        assert_eq!(
            listing_endpoint("https://example.test", None)
                .unwrap()
                .path(),
            "/models"
        );
        assert_eq!(
            listing_endpoint("https://example.test/different", None)
                .unwrap()
                .path(),
            "/different/models"
        );
        assert_eq!(
            listing_endpoint("https://example.test/v1", Some(&messages))
                .unwrap()
                .path(),
            "/models"
        );
        for invalid in [
            "https://user:secret@example.test/anthropic",
            "https://example.test/?credential=x",
            "https://example.test/#fragment",
            "file:///private",
        ] {
            assert!(route(invalid, None).is_err());
        }
    }

    #[test]
    fn files_policy_and_image_limits_use_the_canonical_pinned_defaults() {
        let config = Config::parse(&json!({})).unwrap();
        let budgets = config.image_budgets();
        assert_eq!(budgets.files.max_bytes, Some(134217728));
        assert_eq!(budgets.files.byte_quantum, 67108864);
        assert_eq!(budgets.inline.max_bytes, Some(20971520));
        assert_eq!(budgets.inline.byte_quantum, 10485760);
        assert_eq!(budgets.files.max_images, Some(600));
        assert_eq!(budgets.files.count_quantum, 20);
        assert_eq!(config.files_policy.upload_concurrency, 3);
        assert_eq!(config.files_policy.upload_max_retries, 2);
        assert_eq!(config.files_policy.upload_timeout_ms, 20000.0);
        assert_eq!(config.files_policy.expires_after_seconds, 604800);
        assert_eq!(config.files_policy.refresh_margin_seconds, 3600);
        assert_eq!(config.files_policy.quota_cleanup_batch, 100);
        assert!(
            config
                .models
                .iter()
                .any(|entry| entry.id == "deepseek-flash" && entry.images)
        );
        assert!(
            config
                .models
                .iter()
                .any(|entry| entry.id == "deepseek-v4-flash-vision-exp")
        );
        assert_eq!(
            Config::schema()["models"]["inner"]["dict"]["imageTargetBytes"]["max"],
            MAX_IMAGE_BYTES
        );
    }

    #[test]
    fn invalid_files_policies_fail_before_request_or_upload_admission() {
        for invalid in [
            json!({"fileUploadConcurrency":0}),
            json!({"fileUploadConcurrency":4}),
            json!({"fileUploadMaxRetries":3}),
            json!({"fileUploadRetryDelayMs":0}),
            json!({"filesApiTimeoutMs":0}),
            json!({"fileExpiresAfterSeconds":3599}),
            json!({"fileExpiresAfterSeconds":2592001}),
            json!({"fileRefreshMarginSeconds":604800}),
            json!({"fileQuotaCleanupBatch":1001}),
            json!({"maxRequestFilesBytes":100}),
            json!({"maxInlineRequestImageBytes":100}),
            json!({"maxImagesPerRequest":1}),
            json!({"protocol":"anthropic-messages"}),
            json!({"models":[{"id":"text","imagePixelBudget":"low"}]}),
            json!({"models":[{"id":"image","inputModalities":["text","image"],"imageTargetBytes":33554433}]}),
        ] {
            assert!(Config::parse(&invalid).is_err(), "{invalid}");
        }
        let config=Config::parse(&json!({"fileUploadMaxRetries":0,"filesApiTimeoutMs":0.5,"fileExpiresAfterSeconds":3600,"fileRefreshMarginSeconds":0})).unwrap();
        assert_eq!(config.files_policy.upload_max_retries, 0);
        assert_eq!(config.files_policy.upload_timeout_ms, 0.5);
    }

    #[test]
    fn legacy_inline_byte_alias_survives_profile_default_merging() {
        let resolved = Config::resolve(&json!({"maxRequestImageBytes":100})).unwrap();
        assert_eq!(resolved["maxInlineRequestImageBytes"], 100);
        assert_eq!(resolved["inlineImageOffloadByteQuantum"], 1);
        let config = Config::parse(&resolved).unwrap();
        assert_eq!(config.inline_image_budget().max_bytes, Some(100));
        let canonical = Config::resolve(
            &json!({"maxRequestImageBytes":100,"maxInlineRequestImageBytes":20971520}),
        )
        .unwrap();
        assert_eq!(Config::parse(&canonical).unwrap().image_bytes, 20971520);
    }

    #[test]
    fn request_targets_match_pinned_pixel_and_token_grid_geometry() {
        assert_eq!(request_dimensions(100, 50, None), (100, 50));
        assert_eq!(request_dimensions(4000, 4000, None), (1302, 1302));
        assert_eq!(request_dimensions(4000, 2000, None), (1848, 924));
        assert_eq!(request_dimensions(8192, 1, None), (4096, 1));
        assert_eq!(request_dimensions(1024, 1024, Some(512 * 512)), (512, 512));
        assert_eq!(request_dimensions(4000, 2000, Some(512 * 512)), (724, 362));
        assert_eq!(request_dimensions(100, 50, Some(1)), (1, 1));
        assert_eq!(request_dimensions(52910, 1543, None), (4096, 119));
        assert_eq!(request_dimensions(9292, 62844, Some(4194304)), (606, 4096));
        let config=Config::parse(&json!({"models":[{"id":"image","inputModalities":["text","image"],"imagePixelBudget":"low","imageTargetBytes":1024}]})).unwrap();
        assert_eq!(config.models[0].image_pixel_budget, Some(512 * 512));
        assert_eq!(config.models[0].image_target_bytes, Some(1024));
    }

    #[test]
    fn visual_tokens_match_pinned_v41_scale_pad_grid_and_orientation_vectors() {
        for (width, height, tokens) in [
            (1, 1, 184),
            (2, 1, 202),
            (100, 50, 202),
            (512, 512, 184),
            (544, 544, 184),
            (1024, 1024, 652),
            (1302, 1302, 994),
            (4000, 4000, 994),
            (4000, 2000, 992),
            (2000, 4000, 1014),
            (4096, 1, 832),
            (1, 4096, 1024),
            (8192, 1, 1024),
            (724, 362, 202),
            (362, 724, 211),
            (17, 2000, 425),
            (2000, 17, 286),
            (14, 42, 209),
            (42, 14, 194),
        ] {
            assert_eq!(
                image_visual_tokens(width, height),
                tokens,
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn route_visual_pricing_uses_the_same_explicit_request_target_without_image_io() {
        let profile = tempfile::tempdir().unwrap();
        let mut call = Call {
            config: Arc::new(Config::parse(&json!({})).unwrap()),
            runtime: Runtime::new(
                profile.path().join("unopened"),
                Arc::new(tempfile::tempfile().unwrap()),
            ),
            cap_from_default: true,
            preparation: super::super::request_image::Config::default(),
            keys: Vec::new().into(),
            key_index: None,
            image_pixel_budget: None,
            image_target_bytes: None,
        };
        let reference=super::super::attachments::Reference::from_value(&json!({
            "attachmentId":format!("sha256:{}","0".repeat(64)),"mediaType":"image/png","bytes":1,"width":4000,"height":2000,
        })).unwrap();
        assert_eq!(call.image_visual_tokens(&reference), 992);
        call.image_pixel_budget = Some(512 * 512);
        let target = call.image_target(&reference);
        assert_eq!((target.width, target.height), (724, 362));
        assert_eq!(call.image_visual_tokens(&reference), 202);
        call.image_pixel_budget = Some(1);
        assert_eq!(call.image_visual_tokens(&reference), 184);
        assert!(!profile.path().join("unopened").exists());
        assert!(call.runtime.identity.get().is_none());
    }
}
