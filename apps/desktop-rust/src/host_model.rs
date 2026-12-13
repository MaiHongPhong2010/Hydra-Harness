//! Stream configured models without a Node provider process.

use reqwest::{Client, Url, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{borrow::Cow, env, io, path::Path, time::Duration};

use super::{attachments::Reference, chat::message_has_image, pi_ai_images::flush_tool_images};

pub(super) const PROVIDER: &str = "rust-chat-completions";
// Privileged transport buffers cannot grow with an untrusted server's fragment count.
const MAX_BUFFER_BYTES: usize = 64 * 1024 * 1024;
pub(super) const USER_AGENT: &str = concat!(
    "hydra-harness/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/MaiHongPhong1902/Hydra-Harness)"
);

/// Session facts captured before a model call, including the direct creator of a subagent.
pub(super) struct RequestSession<'a> {
    pub id: &'a str,
    pub purpose: Option<&'static str>,
    pub subagent: bool,
    pub parent_session_id: Option<String>,
}

async fn provider_messages<'a>(
    profile: &Path,
    messages: &'a [Value],
    deepseek: Option<&super::deepseek::Call>,
) -> io::Result<Cow<'a, [Value]>> {
    if !messages
        .iter()
        .any(|message| message_has_image(message) || message.get("hydraReasoningOnly").is_some())
    {
        return Ok(Cow::Borrowed(messages));
    }
    let profile = profile.to_owned();
    let messages = messages.to_vec();
    let deepseek = deepseek.cloned();
    let prepared = tokio::task::spawn_blocking(move || {
        // A canceled attachment read retains the profile writer until its blocking work ends.
        let _owner = deepseek
            .as_ref()
            .map(|call| std::sync::Arc::clone(&call.runtime));
        if let Some(call) = &deepseek {
            let mut sizes = Vec::new();
            for message in &messages {
                let parts = if message["role"] == "tool" {
                    message["toolImages"].as_array()
                } else {
                    message["content"].as_array()
                };
                for part in parts
                    .into_iter()
                    .flatten()
                    .filter(|part| part["type"] == "image")
                {
                    let reference =
                        Reference::from_value(&part["attachment"]).map_err(io::Error::other)?;
                    sizes.push(reference.encoded_bytes().map_err(io::Error::other)?);
                }
            }
            let count =
                super::image_offload::required_prefix(&sizes, call.config.inline_image_budget())?;
            if count != 0 {
                return Err(super::model_failure::image_offload(
                    count,
                    "DeepSeek inline",
                ));
            }
        }
        let mut wire = Vec::with_capacity(messages.len());
        let mut pending = Vec::new();
        for mut message in messages {
            let reasoning_only = message
                .as_object_mut()
                .unwrap()
                .remove("hydraReasoningOnly")
                .is_some();
            if reasoning_only && deepseek.is_none() {
                continue;
            }
            if message["role"] == "tool" {
                if let Some(images) = message
                    .as_object_mut()
                    .and_then(|fields| fields.remove("toolImages"))
                {
                    for part in images.as_array().expect("tool image blocks") {
                        pending.push(render_image(part, &profile)?);
                    }
                }
            } else {
                flush_tool_images(&mut wire, &mut pending);
                if let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) {
                    for part in parts.iter_mut().filter(|part| part["type"] == "image") {
                        *part = render_image(part, &profile)?;
                    }
                    if deepseek.is_some() {
                        parts.retain(|part| part["type"] != "text" || part["text"] != "");
                        if !parts.iter().any(|part| part["type"] == "image_url") {
                            message["content"] = json!(
                                parts
                                    .iter()
                                    .filter_map(|part| part["text"].as_str())
                                    .collect::<String>()
                            );
                        }
                    }
                }
            }
            wire.push(message);
        }
        flush_tool_images(&mut wire, &mut pending);
        Ok(wire)
    })
    .await??;
    Ok(Cow::Owned(prepared))
}

fn render_image(part: &Value, profile: &Path) -> io::Result<Value> {
    Reference::from_value(&part["attachment"])
        .and_then(|reference| reference.model_part(profile))
        .map_err(io::Error::other)
}

#[derive(Clone)]
pub(super) struct Model {
    client: Client,
    endpoint: Url,
    auth: Auth,
    pub provider: String,
    pub id: String,
    pub images: bool,
    pub max_tokens: Option<u64>,
    pub output_capacity: Option<u64>,
    pub context_window: Option<u64>,
    pub system_prompt_update: Option<&'static str>,
    pub tool_update: Option<&'static str>,
    pub compat: super::compat::Compat,
    pub protocol: Protocol,
    pub reasoning: super::reasoning::Policy,
    pub account_options: Option<super::chatgpt::Options>,
    pub retry_policy: Option<super::retry::Policy>,
    pub tier: super::service_tier::Resolved,
    pub deepseek: Option<super::deepseek::Call>,
    pub pi_ai_images: Option<super::pi_ai_images::RouteImages>,
    pub image_projection: Option<&'static str>,
    pub normalized_image_access: bool,
    pub normalized_file_access: bool,
    pub compaction: bool,
    title_cap: Option<u64>,
    suggestion_cap: Option<u64>,
    requested_reasoning: Option<String>,
    effective_reasoning: Option<super::reasoning::Resolved>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Protocol {
    Completions,
    Responses,
    Anthropic,
    DeepSeekMessages,
    Codex,
}

impl Protocol {
    pub const ALL: [Self; 3] = [Self::Completions, Self::Responses, Self::Anthropic];

    pub fn id(self) -> &'static str {
        match self {
            Self::Completions => "openai-completions",
            Self::Responses => "openai-responses",
            Self::Anthropic => "anthropic-messages",
            Self::DeepSeekMessages => "deepseek-messages",
            Self::Codex => "openai-codex-responses",
        }
    }
    pub fn parse(api: &str) -> Option<Self> {
        match api {
            "openai-completions" => Some(Self::Completions),
            "openai-responses" => Some(Self::Responses),
            "anthropic-messages" => Some(Self::Anthropic),
            _ => None,
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            Self::Completions => "chat/completions",
            Self::Responses => "responses",
            Self::Anthropic | Self::DeepSeekMessages => "messages",
            Self::Codex => "responses",
        }
    }

    pub fn headers(self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self == Self::Anthropic {
            request.header("anthropic-version", "2023-06-01")
        } else if self == Self::Codex {
            request.header("OpenAI-Beta", "responses=experimental")
        } else {
            request
        }
    }
}

pub(super) struct Completion {
    pub reason: &'static str,
    pub replay: Option<Value>,
    pub service_tier: Option<String>,
}

#[derive(Clone)]
pub(super) enum Auth {
    Anonymous,
    Bearer(std::sync::Arc<[String]>),
    FixedBearer(std::sync::Arc<[String]>),
    Unavailable(&'static str),
    Anthropic(std::sync::Arc<[String]>),
    ChatGpt(std::sync::Arc<super::account_pool::Pool>),
    AccountLease(std::sync::Arc<super::account_pool::Lease>),
    DeepSeekAccount(std::sync::Arc<super::authorization::Runtime>),
    DeepSeekAccountCredential(
        std::sync::Arc<super::authorization::deepseek_account::RequestCredential>,
    ),
}

impl Auth {
    pub fn from_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> Self {
        let keys = keys
            .into_iter()
            .filter_map(|key| normalize_key(key).ok())
            .collect::<Vec<_>>();
        Self::Bearer(keys.into())
    }

    pub fn supplied(value: &str) -> io::Result<Self> {
        Ok(Self::Bearer([normalize_key(value)?].into()))
    }

    pub fn fixed_bearer(key: &str) -> Self {
        let Self::Bearer(keys) = Self::from_keys([key]) else {
            unreachable!()
        };
        Self::FixedBearer(keys)
    }

    fn require_ready(&self) -> io::Result<()> {
        match self {
            Self::ChatGpt(pool) => pool.ready(),
            Self::Unavailable(message) => Err(io::Error::other(*message)),
            Self::Bearer(keys) | Self::FixedBearer(keys) | Self::Anthropic(keys)
                if keys.is_empty() =>
            {
                Err(io::Error::other(
                    "credential reference is unavailable for the configured route",
                ))
            }
            _ => Ok(()),
        }
    }

    pub fn for_protocol(self, protocol: Protocol) -> Self {
        if protocol == Protocol::Anthropic {
            if let Self::Bearer(keys) | Self::Anthropic(keys) | Self::FixedBearer(keys) = &self {
                if keys.iter().any(|key| key.contains("sk-ant-oat")) {
                    return Self::Unavailable(
                        "Anthropic OAuth tokens require a native account adapter",
                    );
                }
            }
        }
        match self {
            Self::Bearer(keys) | Self::Anthropic(keys) => {
                if matches!(protocol, Protocol::Anthropic | Protocol::DeepSeekMessages) {
                    Self::Anthropic(keys)
                } else {
                    Self::Bearer(keys)
                }
            }
            value @ (Self::Anonymous
            | Self::FixedBearer(_)
            | Self::Unavailable(_)
            | Self::ChatGpt(_)
            | Self::AccountLease(_)
            | Self::DeepSeekAccount(_)
            | Self::DeepSeekAccountCredential(_)) => value,
        }
    }

    fn deepseek_messages_headers(&self) -> io::Result<(header::HeaderMap, String)> {
        if let Self::DeepSeekAccountCredential(credential) = self {
            return Ok((credential.headers.clone(), credential.identity.clone()));
        }
        if let Self::Bearer(keys) = self {
            if let [key] = keys.as_ref() {
                let identity = digest(key.as_bytes());
                let mut value = header::HeaderValue::from_str(key).map_err(|_| {
                    super::model_failure::new(
                        "INVALID_CREDENTIAL",
                        "DeepSeek API key cannot be used in an HTTP header",
                    )
                })?;
                value.set_sensitive(true);
                let mut headers = header::HeaderMap::new();
                headers.insert("x-api-key", value);
                return Ok((headers, identity));
            }
        }
        Err(super::model_failure::new(
            "MISSING_CREDENTIAL",
            "DeepSeek Messages requires a selected API key",
        ))
    }

    pub async fn send(&self, request: reqwest::RequestBuilder) -> io::Result<reqwest::Response> {
        self.send_scoped(|_| {
            request
                .try_clone()
                .ok_or_else(|| io::Error::other("provider request body cannot be reused"))
        })
        .await
        .map(|(response, _)| response)
    }

    async fn send_scoped(
        &self,
        mut build: impl FnMut(&str) -> io::Result<reqwest::RequestBuilder>,
    ) -> io::Result<(reqwest::Response, String)> {
        self.require_ready()?;
        let send_error = super::model_failure::transport;
        if matches!(
            self,
            Self::DeepSeekAccount(_) | Self::DeepSeekAccountCredential(_)
        ) {
            return Err(super::model_failure::new(
                "ACCOUNT_SIGN_IN_REQUIRED",
                "DeepSeek account credentials require their dedicated Messages route",
            ));
        }
        if let Self::AccountLease(lease) = self {
            return lease
                .headers(build(&lease.identity)?)
                .send()
                .await
                .map(|response| (response, lease.identity.clone()))
                .map_err(send_error);
        }
        if matches!(self, Self::ChatGpt(_)) {
            return Err(io::Error::other(
                "account request requires a selected credential",
            ));
        }
        let (Self::Bearer(keys) | Self::FixedBearer(keys) | Self::Anthropic(keys)) = self else {
            return build("anonymous")?
                .send()
                .await
                .map(|response| (response, "anonymous".into()))
                .map_err(send_error);
        };
        for (index, key) in keys.iter().enumerate() {
            let identity = digest(
                json!([
                    if matches!(self, Self::Anthropic(_)) {
                        "x-api-key"
                    } else {
                        "authorization"
                    },
                    key
                ])
                .to_string()
                .as_bytes(),
            );
            let request = build(&identity)?;
            let response = if matches!(self, Self::Anthropic(_)) {
                request.header("x-api-key", key)
            } else {
                request.bearer_auth(key)
            }
            .send()
            .await
            .map_err(send_error)?;
            if index + 1 == keys.len() || !matches!(response.status().as_u16(), 401 | 403) {
                return Ok((response, identity));
            }
        }
        unreachable!("a nonempty credential list returns its last response")
    }
}

fn deepseek_signed_out() -> io::Error {
    super::model_failure::new(
        "ACCOUNT_SIGN_IN_REQUIRED",
        "The DeepSeek account signed out before this request finished. Sign in to DeepSeek to use the account provider.",
    )
}

fn deepseek_account_error(error: io::Error) -> io::Error {
    let facts = super::model_failure::facts(&error);
    if facts["code"] == "QUOTA" {
        super::model_failure::with_code(&error, "ACCOUNT_QUOTA_EXCEEDED")
    } else if facts["status"] == 401 {
        super::model_failure::with_code(&error, "ACCOUNT_TOKEN_INVALID")
    } else {
        error
    }
}

fn normalize_key(value: &str) -> io::Result<String> {
    let key = value.trim();
    if key.is_empty() || !key.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err(io::Error::other(
            "provider API key is empty or contains unsupported characters",
        ));
    }
    Ok(key.to_owned())
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Part {
    Text,
    Reasoning,
}

pub(super) enum Update {
    ToolComplete {
        index: u64,
    },
    Usage(super::usage::Usage),
    Text(Part, String),
    TextAt(u64, Part, String),
    Tool {
        index: u64,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Reasoning => "reasoning",
        }
    }
}

impl Model {
    pub fn configured() -> io::Result<Option<Self>> {
        let Some(endpoint) = env::var_os("HYDRA_RUST_CHAT_ENDPOINT") else {
            return Ok(None);
        };
        let endpoint = endpoint.to_str().and_then(Self::endpoint).ok_or_else(|| {
            io::Error::other("Rust chat needs an HTTPS or IPv4 loopback Chat Completions endpoint")
        })?;
        let id = env::var("HYDRA_RUST_CHAT_MODEL")
            .ok()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| io::Error::other("Rust chat requires HYDRA_RUST_CHAT_MODEL"))?;
        let auth = env::var("HYDRA_RUST_CHAT_API_KEY")
            .ok()
            .filter(|key| !key.is_empty())
            .map_or(Ok(Auth::Anonymous), |key| Auth::supplied(&key))?;
        Ok(Some(Self {
            client: Self::client()?,
            endpoint,
            auth,
            provider: PROVIDER.into(),
            id,
            images: true,
            max_tokens: None,
            output_capacity: None,
            context_window: None,
            system_prompt_update: None,
            tool_update: None,
            compat: super::compat::Compat::default(),
            protocol: Protocol::Completions,
            reasoning: super::reasoning::Policy::default(),
            account_options: None,
            retry_policy: None,
            tier: super::service_tier::Resolved::default(),
            deepseek: None,
            pi_ai_images: None,
            image_projection: None,
            normalized_image_access: false,
            normalized_file_access: false,
            compaction: false,
            title_cap: None,
            suggestion_cap: None,
            requested_reasoning: None,
            effective_reasoning: None,
        }))
    }

    pub fn client_builder() -> reqwest::ClientBuilder {
        Client::builder()
            .user_agent(USER_AGENT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
    }

    pub fn client() -> io::Result<Client> {
        Self::client_builder()
            .read_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(io::Error::other)
    }

    pub fn endpoint_url(&self) -> &Url {
        &self.endpoint
    }

    /// Reports only the authentication resolved for this exact route, without refreshing accounts.
    pub async fn access(&self) -> Value {
        let mut value = json!({"provider":self.provider,"model":self.id,"mode":"unknown"});
        if let Some(context) = self.context_window {
            value["contextWindow"] = json!(context);
        }
        if let Some(output) = self.output_capacity.or(self.max_tokens) {
            value["maxOutputTokens"] = json!(output);
        }
        let auth = match self
            .deepseek
            .as_ref()
            .map(super::deepseek::Call::auth)
            .transpose()
        {
            Ok(auth) => auth.unwrap_or_else(|| self.auth.clone()),
            Err(_) => return value,
        };
        match auth {
            Auth::Bearer(keys) | Auth::FixedBearer(keys) | Auth::Anthropic(keys)
                if !keys.is_empty() =>
            {
                value["mode"] = json!("api-key");
            }
            Auth::ChatGpt(pool)
                if self.provider == super::chatgpt::PROVIDER
                    && self.protocol == Protocol::Codex =>
            {
                if let Ok(Ok(account)) =
                    tokio::task::spawn_blocking(move || pool.status_account()).await
                {
                    value["mode"] = json!("account");
                    value["authorizationKey"] = json!(super::accounts::CHATGPT);
                    if let Some(account) = account {
                        value["accountId"] = json!(account);
                    }
                }
            }
            Auth::DeepSeekAccount(runtime)
                if self.provider == super::deepseek::ACCOUNT_PROVIDER
                    && self.protocol == Protocol::DeepSeekMessages =>
            {
                if let Ok(Some(credential)) = runtime.deepseek_credential(&self.endpoint).await {
                    value["mode"] = json!("account");
                    value["authorizationKey"] = json!(super::authorization::deepseek_account::KEY);
                    value["accountId"] = json!(credential.revision);
                }
            }
            _ => {}
        }
        value
    }

    pub fn http(&self) -> Client {
        self.client.clone()
    }

    pub fn endpoint(value: &str) -> Option<Url> {
        let url = Url::parse(value).ok()?;
        ((url.scheme() == "https"
            || (url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none())
        .then_some(url)
    }

    pub fn route(
        client: &Client,
        endpoint: Url,
        provider: String,
        id: String,
        auth: Auth,
        images: bool,
        max_tokens: Option<u64>,
        protocol: Protocol,
    ) -> Self {
        Self {
            client: client.clone(),
            endpoint,
            provider,
            id,
            auth,
            images,
            max_tokens,
            output_capacity: None,
            context_window: None,
            system_prompt_update: None,
            tool_update: None,
            compat: super::compat::Compat::default(),
            protocol,
            reasoning: super::reasoning::Policy::default(),
            account_options: None,
            retry_policy: None,
            tier: super::service_tier::Resolved::default(),
            deepseek: None,
            pi_ai_images: None,
            image_projection: None,
            normalized_image_access: false,
            normalized_file_access: false,
            compaction: false,
            title_cap: None,
            suggestion_cap: None,
            requested_reasoning: None,
            effective_reasoning: None,
        }
    }

    pub fn key_count(&self) -> usize {
        if let Some(call) = &self.deepseek {
            return call.key_count();
        }
        match &self.auth {
            Auth::Bearer(keys) | Auth::FixedBearer(keys) | Auth::Anthropic(keys) => keys.len(),
            _ => 0,
        }
    }
    pub fn select_key(&mut self, index: usize) {
        if let Some(call) = &mut self.deepseek {
            call.key_index = Some(index);
            return;
        }
        self.auth = match &self.auth {
            Auth::Bearer(keys) => Auth::Bearer(keys[index..=index].to_vec().into()),
            Auth::FixedBearer(keys) => Auth::FixedBearer(keys[index..=index].to_vec().into()),
            Auth::Anthropic(keys) => Auth::Anthropic(keys[index..=index].to_vec().into()),
            other => other.clone(),
        };
    }

    pub fn require_ready(&self) -> io::Result<()> {
        if self.deepseek.is_some() {
            Ok(())
        } else {
            self.auth.require_ready()
        }
    }

    pub fn override_output_cap(&mut self, cap: u64) {
        if let Some(call) = &mut self.deepseek {
            self.max_tokens = Some(cap);
            call.cap_from_default = false;
        } else {
            self.max_tokens = Some(
                self.max_tokens
                    .or(self.output_capacity)
                    .map_or(cap, |limit| limit.min(cap)),
            );
        }
    }

    /// Capture the auxiliary cap and choose title reasoning independently of conversation defaults.
    pub fn prepare_title(&mut self, max_tokens: u64) -> io::Result<()> {
        self.title_cap = Some(max_tokens);
        self.compaction = false;
        if let Some(call) = &mut self.deepseek {
            call.cap_from_default = false;
        }
        self.refresh_reasoning()
    }

    /// Preserve the selected reasoning policy for an independent prompt suggestion request.
    pub fn prepare_suggestions(&mut self, max_tokens: u64) -> io::Result<()> {
        self.title_cap = None;
        self.suggestion_cap = Some(max_tokens);
        self.compaction = false;
        self.max_tokens = (self.protocol != Protocol::Codex).then_some(max_tokens);
        if let Some(call) = &mut self.deepseek {
            call.cap_from_default = false;
        }
        self.refresh_reasoning()
    }

    /// The caller's cap, before an adapter adds a thinking budget or omits an unsupported wire field.
    pub fn requested_output_cap(&self) -> Option<u64> {
        self.title_cap.or(self.suggestion_cap).or(self.max_tokens)
    }

    /// Whether this request is an auxiliary session-title call.
    pub fn is_title_call(&self) -> bool {
        self.title_cap.is_some()
    }

    pub fn is_auxiliary_call(&self) -> bool {
        self.is_title_call() || self.suggestion_cap.is_some()
    }

    pub fn select_reasoning(&mut self, requested: Option<&str>) -> io::Result<()> {
        self.requested_reasoning = requested.map(str::to_owned);
        self.refresh_reasoning()
    }

    pub fn refresh_reasoning(&mut self) -> io::Result<()> {
        if let Some(cap) = self.title_cap {
            let policy = if self.deepseek.is_some() {
                super::reasoning::Policy::locked_off()
            } else {
                self.reasoning.clone()
            };
            let (reasoning, cap) = policy.title(self.protocol, cap, self.output_capacity)?;
            self.max_tokens = Some(cap);
            self.effective_reasoning = Some(reasoning);
        } else if self.protocol == Protocol::Codex && self.max_tokens.is_some() {
            return Err(io::Error::other(
                "ChatGPT Codex does not accept an output token cap",
            ));
        } else {
            self.effective_reasoning = self.reasoning.resolve(
                self.protocol,
                self.requested_reasoning.as_deref(),
                self.max_tokens.or(self.output_capacity),
            )?;
        }
        if self.protocol == Protocol::Completions && self.deepseek.is_none() {
            if let Some(resolved) = &mut self.effective_reasoning {
                resolved.parameters = self.compat.parameters(
                    &resolved.parameters,
                    self.reasoning.is_reasoning(),
                    Some(resolved.level != super::reasoning::Level::Off),
                );
            }
        }
        Ok(())
    }

    pub fn reasoning_parameters(&self) -> Option<&Value> {
        self.effective_reasoning
            .as_ref()
            .map(|reasoning| &reasoning.parameters)
    }

    pub fn header(&self, tools: &[Value], system: Option<&str>) -> Value {
        let mut config = json!({"provider":self.provider,"model":self.id});
        if self.protocol == Protocol::DeepSeekMessages {
            if let Some(mode) = self.system_prompt_update {
                config["systemPromptUpdate"] = json!(mode);
            }
            if let Some(mode) = self.tool_update {
                config["toolUpdate"] = json!(mode);
            }
        }
        if let Some(max_tokens) = self.max_tokens {
            config["maxTokens"] = json!(max_tokens);
        }
        if let Some(reasoning) = &self.effective_reasoning {
            config["reasoningEffort"] = json!(reasoning.level);
            config["nativeReasoning"] =
                json!({"version":1,"api":self.protocol.id(),"parameters":reasoning.parameters});
        }
        let compat = self.compat.record();
        if compat.as_object().is_some_and(|fields| !fields.is_empty()) {
            config["nativeCompat"] = json!({"version":1,"controls":compat});
        }
        if let Some(options) = &self.account_options {
            config["nativeCodex"] = options.record();
        }
        if let Some(images) = &self.pi_ai_images {
            config["nativePiAiImages"] = images.record();
        }
        if let Some(projection) = self.image_projection {
            config["imageProjection"] = json!(projection);
        }
        if self.normalized_image_access {
            config["normalizedImageAccess"] = json!(super::image_access::LOCAL);
        }
        if self.normalized_file_access {
            config["normalizedFileAccess"] = json!(super::image_access::LOCAL);
        }
        let mut header = json!({"config":config,"tools":tools});
        if self
            .effective_reasoning
            .as_ref()
            .is_some_and(|reasoning| reasoning.from_default)
        {
            header["adapterDefaults"] = json!({"reasoningEffort":true});
        }
        if let Some(system) = system {
            header["system"] = json!(system);
        }
        if let Some(call) = &self.deepseek {
            header["config"]["nativeDeepSeek"] = json!({"version":1,"streamIdleTimeoutMs":call.config.idle_ms,"maxRequestImageBytes":call.config.image_bytes});
            if self.protocol == Protocol::DeepSeekMessages {
                let budgets = call.config.image_budgets();
                let route = &mut header["config"]["nativeDeepSeek"];
                route["maxRequestFilesBytes"] = json!(budgets.files.max_bytes);
                route["maxInlineRequestImageBytes"] = json!(budgets.inline.max_bytes);
                route["maxImagesPerRequest"] = json!(budgets.files.max_images);
                route["preparation"] = call.preparation.record();
            }
            if call.cap_from_default {
                if header.get("adapterDefaults").is_none() {
                    header["adapterDefaults"] = json!({});
                }
                header["adapterDefaults"]["maxTokens"] = json!(true);
            }
        }
        self.tier.header(&mut header);
        header
    }

    pub async fn stream(
        &self,
        profile: &Path,
        session: &RequestSession<'_>,
        messages: &[Value],
        tools: &[Value],
        system: Option<&str>,
        deltas: tokio::sync::mpsc::Sender<Update>,
    ) -> io::Result<Completion> {
        let (send, receive) = tokio::sync::mpsc::channel(8);
        let run = Box::pin(self.stream_inner(profile, session, messages, tools, system, send));
        let (result, observed) = forward(run, receive, &deltas).await?;
        match result {
            Ok(completion)
                if observed.usage.as_ref().is_some_and(|usage| {
                    self.context_window.is_some_and(|window| {
                        let prompt = usage.input_tokens + usage.cache_read_tokens.unwrap_or(0);
                        completion.reason == "stop" && prompt > window
                            || completion.reason == "max-tokens"
                                && usage.output_tokens == 0
                                && prompt as f64 >= window as f64 * 0.99
                    })
                }) =>
            {
                Err(super::model_failure::new(
                    "CONTEXT_WINDOW_EXCEEDED",
                    "provider usage exceeded the routed context window",
                ))
            }
            Ok(completion) if completion.reason == "stop" && !observed.content => Err(
                super::model_failure::new("EMPTY_RESPONSE", "model completed without content"),
            ),
            result => result,
        }
    }

    async fn stream_inner(
        &self,
        profile: &Path,
        session: &RequestSession<'_>,
        messages: &[Value],
        tools: &[Value],
        system: Option<&str>,
        deltas: tokio::sync::mpsc::Sender<Update>,
    ) -> io::Result<Completion> {
        if let Auth::DeepSeekAccount(runtime) = &self.auth {
            if self.protocol != Protocol::DeepSeekMessages
                || self.provider != super::deepseek::ACCOUNT_PROVIDER
            {
                return Err(super::model_failure::new(
                    "ACCOUNT_SIGN_IN_REQUIRED",
                    "DeepSeek account credentials require their dedicated Messages route",
                ));
            }
            let mut revocation = runtime.deepseek_revocation();
            let credential = runtime.deepseek_credential(&self.endpoint).await?
                .ok_or_else(|| super::model_failure::new("ACCOUNT_SIGN_IN_REQUIRED", "Sign in to DeepSeek to use the account provider. The request destination must allow account authentication."))?;
            let credential = std::sync::Arc::new(credential);
            let auth = Auth::DeepSeekAccountCredential(std::sync::Arc::clone(&credential));
            let mut model = self.clone();
            model.auth = auth.clone();
            model
                .deepseek
                .as_mut()
                .expect("account Messages has native DeepSeek settings")
                .with_auth(auth);
            let request = model.stream_once(profile, session, messages, tools, system, deltas);
            tokio::pin!(request);
            let result = loop {
                tokio::select! {
                    biased;
                    changed = revocation.changed() => {
                        if changed.is_err() || !runtime.deepseek_credential_is_current(&credential.revision).await? {
                            return Err(deepseek_signed_out());
                        }
                    }
                    result = &mut request => break result,
                }
            };
            return match result {
                Ok(completion) => Ok(completion),
                Err(error) => {
                    if !runtime
                        .deepseek_credential_is_current(&credential.revision)
                        .await?
                    {
                        return Err(deepseek_signed_out());
                    }
                    let facts = super::model_failure::facts(&error);
                    if facts["status"] == 401 {
                        // Reject only the grant this request carried; a later sign-in remains valid.
                        if runtime
                            .reject_deepseek_account(&credential.revision)
                            .await
                            .is_err()
                        {
                            return Err(error);
                        }
                    }
                    Err(deepseek_account_error(error))
                }
            };
        }
        if let Some(call) = &self.deepseek {
            if call.key_index.is_none() && call.key_count() > 1 {
                let mut failure = None;
                for index in 0..call.key_count() {
                    if deltas.is_closed() {
                        return Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "model turn closed",
                        ));
                    }
                    let mut model = self.clone();
                    model.select_key(index);
                    let (send, mut receive) = tokio::sync::mpsc::channel(8);
                    let run = Box::pin(
                        model.stream_once(profile, session, messages, tools, system, send),
                    );
                    let capture = async {
                        let mut rows = Vec::new();
                        let mut bytes = 0usize;
                        while let Some(update) = receive.recv().await {
                            bytes = bytes.saturating_add(
                                std::mem::size_of::<Update>()
                                    + match &update {
                                        Update::Text(_, text) | Update::TextAt(_, _, text) => {
                                            text.len()
                                        }
                                        Update::Tool {
                                            id,
                                            name,
                                            arguments,
                                            ..
                                        } => {
                                            id.as_ref().map_or(0, String::len)
                                                + name.as_ref().map_or(0, String::len)
                                                + arguments.len()
                                        }
                                        Update::Usage(_) | Update::ToolComplete { .. } => 0,
                                    },
                            );
                            if bytes > MAX_BUFFER_BYTES {
                                return Err(super::model_failure::new(
                                    "PROTOCOL",
                                    "model credential-attempt buffer exceeds the Host limit",
                                ));
                            }
                            rows.push(update);
                        }
                        Ok::<_, io::Error>(rows)
                    };
                    let (result, rows) =
                        tokio::try_join!(async { Ok::<_, io::Error>(run.await) }, capture)?;
                    match result {
                        Ok(done) => {
                            for update in rows {
                                deltas
                                    .send(update)
                                    .await
                                    .map_err(|_| io::Error::other("model turn closed"))?;
                            }
                            return Ok(done);
                        }
                        Err(error) => failure = Some(error),
                    }
                }
                return Err(failure.expect("a DeepSeek key sequence has a primary reference"));
            }
        }
        if let Auth::ChatGpt(pool) = &self.auth {
            let pool = std::sync::Arc::clone(pool);
            let selection = std::sync::Arc::clone(&pool);
            let deadline = tokio::time::Instant::now()
                + self
                    .account_options
                    .as_ref()
                    .expect("account route options")
                    .timeout;
            let ids = tokio::time::timeout_at(
                deadline,
                tokio::task::spawn_blocking(move || selection.ordered()),
            )
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ChatGPT request expired"))???;
            let mut failure = io::Error::other("no ChatGPT account is available");
            for id in ids {
                if pool.stopped() || deltas.is_closed() {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "model turn closed",
                    ));
                }
                let lease = match pool.lease(id, deadline).await {
                    Ok(lease) => lease,
                    Err(error) => {
                        failure = error;
                        continue;
                    }
                };
                let mut model = self.clone();
                model.auth = Auth::AccountLease(std::sync::Arc::new(lease));
                let (send, receive) = tokio::sync::mpsc::channel(8);
                let run = async {
                    tokio::time::timeout_at(
                        deadline,
                        model.stream_once(profile, session, messages, tools, system, send),
                    )
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ChatGPT request expired"))
                    .and_then(|result| result)
                };
                let (result, visible) = forward(run, receive, &deltas).await?;
                match result {
                    Ok(completion) => return Ok(completion),
                    Err(error) if visible.seen => return Err(error),
                    Err(error) => failure = error,
                }
            }
            return Err(failure);
        }
        self.stream_once(profile, session, messages, tools, system, deltas)
            .await
    }

    async fn stream_once(
        &self,
        profile: &Path,
        session: &RequestSession<'_>,
        messages: &[Value],
        tools: &[Value],
        system: Option<&str>,
        deltas: tokio::sync::mpsc::Sender<Update>,
    ) -> io::Result<Completion> {
        let request_auth = self
            .deepseek
            .as_ref()
            .map(super::deepseek::Call::auth)
            .transpose()?
            .unwrap_or_else(|| self.auth.clone());
        if self.protocol == Protocol::DeepSeekMessages {
            let (headers, identity) = request_auth.deepseek_messages_headers()?;
            let response = super::deepseek_messages::send(
                self,
                &self.client,
                &headers,
                &self.replay_scope(&identity),
                profile,
                super::deepseek_api_extensions::RequestIdentity {
                    session_id: Some(session.id),
                    purpose: session.purpose,
                    subagent: session.subagent,
                    parent_session_id: session.parent_session_id.as_deref(),
                },
                messages,
                tools,
                system,
            )
            .await?;
            return self.consume_sse(response, &identity, None, deltas).await;
        }
        let session = session.id;
        let messages = if let Some(images) = self
            .pi_ai_images
            .as_ref()
            .filter(|_| messages.iter().any(message_has_image))
        {
            Cow::Owned(
                images
                    .provider_messages(
                        profile,
                        messages,
                        self.protocol,
                        self.normalized_image_access,
                    )
                    .await?,
            )
        } else {
            provider_messages(profile, messages, self.deepseek.as_ref()).await?
        };
        if self.protocol == Protocol::Codex {
            let Auth::AccountLease(lease) = &self.auth else {
                return Err(io::Error::other("Codex requires an account lease"));
            };
            return lease
                .sockets
                .stream(self, lease, &messages, tools, system, session, deltas)
                .await;
        }

        let user_id = if let Some(call) = &self.deepseek {
            let runtime = std::sync::Arc::clone(&call.runtime);
            Some(
                tokio::task::spawn_blocking(move || runtime.identity().to_owned())
                    .await
                    .map_err(io::Error::other)?,
            )
        } else {
            None
        };
        let protect_image_prefix = self.pi_ai_images.is_some() || self.image_projection.is_some();
        let mut image_prefix = None;
        let send = request_auth.send_scoped(|identity| {
            let mut body = match self.protocol {
                Protocol::Responses => super::responses::request(self, &messages, tools, system, &self.replay_scope(identity))?,
                Protocol::Codex => unreachable!("Codex uses its account transport"),
                Protocol::DeepSeekMessages => unreachable!("DeepSeek Messages owns its transport"),
                Protocol::Anthropic => super::anthropic::request(self, &messages, tools, system, &self.replay_scope(identity), protect_image_prefix)?,
                Protocol::Completions => {
                    let system = system.map(|text| json!({"role":"system","content":text}));
                    let prompt: Vec<_> = system.iter().chain(messages.iter()).cloned().map(|mut message| {
                        if message["role"] == "assistant" && (self.deepseek.is_some() || self.reasoning.is_reasoning() && message["hydraSource"]["provider"] == self.provider && message["hydraSource"]["model"] == self.id && message["hydraSource"].get("replayState").is_none()) {
                            if let Some(reasoning) = message["hydraReasoning"].as_str().filter(|text| !text.is_empty()) {
                                message["reasoning_content"] = json!(reasoning);
                            }
                        }
                        message.as_object_mut().expect("model message").remove("hydraSource");
                        message.as_object_mut().expect("model message").remove("hydraError");
                        message.as_object_mut().expect("model message").remove("hydraReasoning");
                        message
                    }).collect();
                    let mut body = json!({"model":self.id,"messages":prompt,"stream":true,
                        "tools":tools.iter().map(|tool| json!({"type":"function","function":tool})).collect::<Vec<_>>()});
                    if let Some(max_tokens) = self.max_tokens { body["max_tokens"] = json!(max_tokens); }
                    if self.deepseek.is_some() {
                        if tools.is_empty(){body.as_object_mut().unwrap().remove("tools");}
                        for message in body["messages"].as_array_mut().unwrap().iter_mut().filter(|message|message["role"]=="assistant" && message["content"].is_null()) {message["content"]=json!("");}
                        for message in body["messages"].as_array_mut().unwrap().iter_mut().filter(|message|message["role"]=="tool" && message["content"]=="") {message["content"]=json!("(no output)");}
                        body["stream_options"]=json!({"include_usage":true});
                        body["thinking"]=json!({"type":if self.effective_reasoning.as_ref().expect("DeepSeek resolves a thinking policy").level==super::reasoning::Level::Off {"disabled"}else{"enabled"}});
                        body
                    }else{self.compat.request(body,self.reasoning.is_reasoning(),self.effective_reasoning.as_ref().is_some_and(|resolved|resolved.level != super::reasoning::Level::Off))}
                }
            };
            if self.protocol == Protocol::Completions && self.deepseek.is_none() && self.effective_reasoning.is_none() {
                let parameters = self.compat.parameters(&json!({}),self.reasoning.is_reasoning(),None);
                body.as_object_mut().expect("model request").extend(parameters.as_object().unwrap().clone());
            }
            if let Some(parameters) = self.reasoning_parameters() {
                body.as_object_mut().expect("model request").extend(parameters.as_object().expect("resolved reasoning parameters").clone());
            }
            if self.protocol == Protocol::Anthropic && protect_image_prefix {
                image_prefix = Some(super::anthropic::prefix_digest(&body));
            }
            let mut request=self.client.post(self.endpoint.clone()).header(header::ACCEPT, "text/event-stream").json(&body);
            if let Some(user)=&user_id {
                request=request.header("x-hydra-harness-user-id",user.as_str()).header("x-hydra-harness-session-id",session);
                if self.compaction {request=request.header("x-hydra-harness-compact","1");}
            }
            Ok(self.protocol.headers(request))
        });
        let (response, identity) = if let Some(call) = &self.deepseek {
            tokio::time::timeout(call.idle(), send)
                .await
                .map_err(|_| {
                    super::model_failure::new("TIMEOUT", "DeepSeek provider read timed out")
                })??
        } else {
            send.await?
        };
        drop(messages);
        if !response.status().is_success() {
            return Err(if let Some(call) = &self.deepseek {
                super::model_failure::deepseek_http(response, call.idle()).await
            } else {
                super::model_failure::http(response).await
            });
        }
        self.consume_sse(response, &identity, image_prefix, deltas)
            .await
    }

    async fn consume_sse(
        &self,
        mut response: reqwest::Response,
        identity: &str,
        image_prefix: Option<String>,
        deltas: tokio::sync::mpsc::Sender<Update>,
    ) -> io::Result<Completion> {
        if !super::model_sse::is_event_stream(response.headers()) {
            return Err(super::model_failure::new(
                "PROTOCOL",
                "model did not open an event stream",
            ));
        }
        let mut finish = None;
        let mut tool_slots = std::collections::BTreeSet::new();
        let mut deep_slots = Vec::new();
        let mut deep_usage = None;
        let mut deep_failure = None;
        let mut deep_content = false;
        let mut framing = super::model_sse::Decoder::default();
        let mut responses = super::responses::Stream::default();
        let mut anthropic = super::anthropic::Stream::for_model(&self.provider, &self.id);
        let mut deepseek_messages = super::deepseek_messages_stream::Stream::default();
        while let Some(bytes) = if let Some(call) = &self.deepseek {
            tokio::time::timeout(call.idle(), response.chunk())
                .await
                .map_err(|_| {
                    super::model_failure::new("TIMEOUT", "DeepSeek provider read timed out")
                })?
        } else {
            response.chunk().await
        }
        .map_err(super::model_failure::transport)?
        {
            let mut chunk = bytes.as_ref();
            while let Some(data) = framing
                .next(&mut chunk)
                .map_err(|_| super::model_failure::new("PROTOCOL", "model event is too large"))?
            {
                if data == b"[DONE]" {
                    if self.protocol == Protocol::DeepSeekMessages {
                        return Err(super::deepseek_messages_stream::stream_closed());
                    }
                    if self.deepseek.is_some() {
                        for index in &deep_slots {
                            deltas
                                .send(Update::ToolComplete { index: *index })
                                .await
                                .map_err(|_| io::Error::other("model turn closed"))?;
                        }
                        if let Some(usage) = deep_usage.take() {
                            deltas
                                .send(Update::Usage(usage))
                                .await
                                .map_err(|_| io::Error::other("model turn closed"))?;
                        }
                        if let Some(error) = deep_failure.take() {
                            return Err(error);
                        }
                        if finish.unwrap_or("stop") == "stop" && !deep_content {
                            return Err(super::model_failure::new(
                                "EMPTY_RESPONSE",
                                "model completed without content",
                            ));
                        }
                        return Ok(Completion {
                            reason: finish.unwrap_or("stop"),
                            replay: None,
                            service_tier: None,
                        });
                    }
                    return finish
                        .map(|reason| Completion {
                            reason,
                            replay: None,
                            service_tier: None,
                        })
                        .ok_or_else(|| {
                            super::model_failure::new(
                                "PROTOCOL",
                                "model stream omitted the finish reason",
                            )
                        });
                }
                let value: Value = serde_json::from_slice(data).map_err(|_| {
                    super::model_failure::new(
                        if self.deepseek.is_some() {
                            "MALFORMED_RESPONSE"
                        } else {
                            "PROTOCOL"
                        },
                        "invalid model event",
                    )
                })?;
                if self.protocol == Protocol::Completions {
                    let usage = if self.deepseek.is_some() {
                        super::usage::Usage::deepseek(&value["usage"])
                    } else {
                        super::usage::Usage::openai(&value["usage"], false)
                    }
                    .map_err(super::model_failure::protocol)?;
                    if let Some(usage) = usage {
                        if self.deepseek.is_some() {
                            deep_usage = Some(usage);
                        } else {
                            deltas
                                .send(Update::Usage(usage))
                                .await
                                .map_err(|_| io::Error::other("model turn closed"))?;
                        }
                    }
                }
                if value.get("error").is_some() && self.deepseek.is_none() {
                    return Err(super::model_failure::event(&value));
                }
                if self.protocol == Protocol::Responses {
                    if let Some(completion) = responses
                        .event(value, &deltas)
                        .await
                        .map_err(super::model_failure::protocol)?
                    {
                        return Ok(Completion { reason: completion.0, service_tier: responses.service_tier.clone(), replay: completion.1.map(|items| json!({
                            "response":{"kind":"rust-responses","version":1,"provider":self.provider,
                            "model":self.id,"scope":self.replay_scope(identity),"items":items}
                        })) });
                    }
                    continue;
                }
                if self.protocol == Protocol::Anthropic {
                    if let Some((reason, items)) = anthropic
                        .event(value, &deltas)
                        .await
                        .map_err(super::model_failure::protocol)?
                    {
                        let replay = items.map(|items| {
                            let mut response = json!({"kind":"rust-anthropic","version":1,
                                "provider":self.provider,"model":self.id,
                                "scope":self.replay_scope(identity),"items":items});
                            if let Some(digest) = image_prefix {
                                response["prefixDigest"] = json!(digest);
                            }
                            json!({"response":response})
                        });
                        return Ok(Completion {
                            reason,
                            service_tier: None,
                            replay,
                        });
                    }
                    continue;
                }
                if self.protocol == Protocol::DeepSeekMessages {
                    if let Some((reason, items)) =
                        deepseek_messages.event(value, &deltas).await?
                    {
                        let scope = self.replay_scope(identity);
                        return Ok(Completion {
                            reason,
                            service_tier: None,
                            replay: Some(super::deepseek_messages::replay(
                                self, &scope, &items,
                            )),
                        });
                    }
                    continue;
                }
                let single = &value["choices"][0];
                let choices = if self.deepseek.is_some() {
                    value["choices"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or(&[])
                } else {
                    std::slice::from_ref(single)
                };
                for choice in choices {
                    if !choice.is_null() && finish.is_some() && self.deepseek.is_none() {
                        return Err(super::model_failure::new(
                            "PROTOCOL",
                            "model sent a choice after its finish reason",
                        ));
                    }
                    if self.deepseek.is_some() {
                        deep_content |=
                            ["content", "reasoning_content"].into_iter().any(|field| {
                                choice["delta"][field]
                                    .as_str()
                                    .is_some_and(|text| !text.is_empty())
                            }) || choice["delta"]["tool_calls"]
                                .as_array()
                                .is_some_and(|calls| !calls.is_empty());
                        text_updates(choice, &deltas).await?;
                    }
                    if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
                        for call in calls {
                            let index = call["index"]
                                .as_u64()
                                .filter(|index| *index < 8)
                                .ok_or_else(|| {
                                    super::model_failure::new(
                                        "PROTOCOL",
                                        "invalid model tool call index",
                                    )
                                })?;
                            if tool_slots.insert(index) && self.deepseek.is_some() {
                                deep_slots.push(index);
                            }
                            deltas
                                .send(Update::Tool {
                                    index,
                                    id: call["id"].as_str().map(str::to_owned),
                                    name: call["function"]["name"].as_str().map(str::to_owned),
                                    arguments: call["function"]["arguments"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                                .await
                                .map_err(|_| io::Error::other("model turn closed"))?;
                        }
                    }
                    if self.deepseek.is_none() {
                        text_updates(choice, &deltas).await?;
                    }
                    if let Some(reason) = choice["finish_reason"].as_str() {
                        if self.deepseek.is_some() {
                            deep_failure = None;
                        }
                        finish = Some(match reason {
                            "stop" => "stop",
                            "length" => "max-tokens",
                            "tool_calls" => "tool-calls",
                            _ if self.deepseek.is_some() => {
                                deep_failure = Some(super::model_failure::new(
                                    &reason.to_uppercase(),
                                    "DeepSeek stopped with a provider finish reason",
                                ));
                                "stop"
                            }
                            _ => {
                                return Err(super::model_failure::new(
                                    "PROTOCOL",
                                    "model returned an unsupported finish reason",
                                ));
                            }
                        });
                        if reason != "length" && self.deepseek.is_none() {
                            for index in &tool_slots {
                                deltas
                                    .send(Update::ToolComplete { index: *index })
                                    .await
                                    .map_err(|_| io::Error::other("model turn closed"))?;
                            }
                        }
                    }
                }
            }
        }
        if self.protocol == Protocol::DeepSeekMessages {
            return Err(super::deepseek_messages_stream::stream_closed());
        }
        Err(super::model_failure::new(
            if self.deepseek.is_some() {
                "STREAM_CLOSED"
            } else {
                "TRANSPORT"
            },
            "model stream ended without a complete terminal event",
        ))
    }

    pub fn replay_scope(&self, identity: &str) -> String {
        digest(
            json!([self.endpoint.as_str(), self.provider, self.id, identity])
                .to_string()
                .as_bytes(),
        )
    }
}

async fn text_updates(
    choice: &Value,
    deltas: &tokio::sync::mpsc::Sender<Update>,
) -> io::Result<()> {
    for (field, kind) in [
        ("reasoning_content", Part::Reasoning),
        ("content", Part::Text),
    ] {
        if let Some(text) = choice["delta"][field]
            .as_str()
            .filter(|text| !text.is_empty())
        {
            deltas
                .send(Update::Text(kind, text.to_owned()))
                .await
                .map_err(|_| io::Error::other("model turn closed"))?;
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Observation {
    pub seen: bool,
    pub content: bool,
    pub usage: Option<super::usage::Usage>,
}
impl Observation {
    fn observe(&mut self, update: &Update) {
        self.seen = true;
        match update {
            Update::Usage(usage) => self.usage = Some(usage.clone()),
            Update::ToolComplete { .. } => {}
            _ => self.content = true,
        }
    }
}

/// Drain queued provider updates, distinguishing progress from non-usage content.
pub(super) async fn forward<T>(
    future: impl std::future::Future<Output = T>,
    mut receive: tokio::sync::mpsc::Receiver<Update>,
    deltas: &tokio::sync::mpsc::Sender<Update>,
) -> io::Result<(T, Observation)> {
    let mut visible = Observation::default();
    let mut run = std::pin::pin!(future);
    let result = loop {
        tokio::select! {
            biased;
            Some(update)=receive.recv()=>{visible.observe(&update);deltas.send(update).await.map_err(|_|io::Error::other("model turn closed"))?;},
            result=&mut run=>break result,
        }
    };
    while let Ok(update) = receive.try_recv() {
        visible.observe(&update);
        deltas
            .send(update)
            .await
            .map_err(|_| io::Error::other("model turn closed"))?;
    }
    Ok((result, visible))
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod access_tests {
    use super::super::{
        authorization,
        credentials::Credentials,
        profile::{Selection, Settings},
    };
    use super::*;
    use std::sync::Arc;

    fn route(provider: &str, auth: Auth, protocol: Protocol) -> Model {
        Model::route(
            &Model::client().unwrap(),
            Url::parse("https://api.deepseek.com/anthropic/v1/messages").unwrap(),
            provider.into(),
            "shared-model-id".into(),
            auth,
            false,
            None,
            protocol,
        )
    }

    fn runtime(path: &Path) -> (Arc<authorization::Runtime>, Arc<Credentials>) {
        let credentials = Arc::new(Credentials::open(path).unwrap());
        let settings =
            Arc::new(Settings::open(path, Selection::new("fixture", "shared-model-id")).unwrap());
        let runtime = authorization::Runtime::new(
            Arc::clone(&credentials),
            settings,
            tokio::sync::broadcast::channel(8).0,
            super::super::deepseek_account_catalog::Runtime::new(),
        );
        (runtime, credentials)
    }

    #[tokio::test]
    async fn reports_the_resolved_key_route_without_endpoint_or_credentials() {
        for provider in ["provider-a", "provider-b"] {
            let model = route(
                provider,
                Auth::supplied("private-api-secret").unwrap(),
                Protocol::Responses,
            );
            assert_eq!(
                model.access().await,
                json!({"provider":provider,"model":"shared-model-id","mode":"api-key"})
            );
        }
        for auth in [
            Auth::Anonymous,
            Auth::Unavailable("private diagnostic"),
            Auth::from_keys([]),
        ] {
            assert_eq!(
                route("provider-a", auth, Protocol::Completions)
                    .access()
                    .await,
                json!({"provider":"provider-a","model":"shared-model-id","mode":"unknown"})
            );
        }
    }

    #[tokio::test]
    async fn capacities_are_resolved_model_facts_independent_of_authentication() {
        for auth in [
            Auth::Unavailable("missing credential"),
            Auth::supplied("private-key").unwrap(),
        ] {
            let mut model = route("provider-a", auth, Protocol::Completions);
            model.context_window = Some(8192);
            model.max_tokens = Some(256);
            model.output_capacity = Some(1024);
            let access = model.access().await;
            assert_eq!(access["contextWindow"], 8192);
            assert_eq!(access["maxOutputTokens"], 1024);
            model.output_capacity = None;
            assert_eq!(model.access().await["maxOutputTokens"], 256);
            model.max_tokens = None;
            model.context_window = None;
            assert!(model.access().await.get("contextWindow").is_none());
            assert!(model.access().await.get("maxOutputTokens").is_none());
        }
    }

    #[tokio::test]
    async fn deepseek_status_uses_the_endpoint_bound_authorization_usage_revision() {
        let directory = tempfile::tempdir().unwrap();
        let (runtime, credentials) = runtime(directory.path());
        let model = route(
            super::super::deepseek::ACCOUNT_PROVIDER,
            Auth::DeepSeekAccount(Arc::clone(&runtime)),
            Protocol::DeepSeekMessages,
        );
        assert_eq!(model.access().await["mode"], "unknown");
        let record = json!({"kind":"grant","payload":{"version":1,"token":"private-account-token",
            "issuer":"https://platform.deepseek.com"}});
        credentials
            .modify_record(authorization::deepseek_account::KEY, |_| {
                Ok(Some(record.clone()))
            })
            .unwrap();
        assert_eq!(
            model.access().await,
            json!({"provider":super::super::deepseek::ACCOUNT_PROVIDER,
            "model":"shared-model-id","mode":"account","authorizationKey":authorization::deepseek_account::KEY,
            "accountId":runtime.deepseek_credential(model.endpoint_url()).await.unwrap().unwrap().revision})
        );

        let mut changed = model.clone();
        changed.endpoint = Url::parse("https://different.example/anthropic/v1/messages").unwrap();
        assert_eq!(changed.access().await["mode"], "unknown");
        changed = model.clone();
        changed.provider = "different-provider".into();
        assert_eq!(changed.access().await["mode"], "unknown");
        changed = model.clone();
        changed.protocol = Protocol::Completions;
        assert_eq!(changed.access().await["mode"], "unknown");
        for (field, value) in [
            ("issuer", "https://different.example"),
            ("token", "dsh_mock_fixture"),
        ] {
            let mut changed = record.clone();
            changed["payload"][field] = json!(value);
            credentials
                .modify_record(authorization::deepseek_account::KEY, |_| Ok(Some(changed)))
                .unwrap();
            assert_eq!(model.access().await["mode"], "unknown", "{field}");
        }
        credentials
            .modify_record(authorization::deepseek_account::KEY, |_| Ok(None))
            .unwrap();
        assert_eq!(model.access().await["mode"], "unknown");
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn chatgpt_status_never_chooses_an_account_from_a_rotating_pool() {
        let directory = tempfile::tempdir().unwrap();
        let (runtime, credentials) = runtime(directory.path());
        let model = route(
            super::super::chatgpt::PROVIDER,
            Auth::ChatGpt(runtime.pool()),
            Protocol::Codex,
        );
        assert_eq!(model.access().await["mode"], "unknown");
        let row = json!({"id":"account-fixture","label":"private@example.test","credential":{
            "type":"oauth","access":"private-access","refresh":"private-refresh",
            "accountId":"private-service-account","expires":super::super::oauth_chatgpt::now()+3600.0}});
        credentials
            .modify_record(super::super::accounts::CHATGPT, |_| {
                Ok(Some(super::super::accounts::record(vec![row.clone()])))
            })
            .unwrap();
        assert_eq!(
            model.access().await,
            json!({"provider":super::super::chatgpt::PROVIDER,
            "model":"shared-model-id","mode":"account","authorizationKey":super::super::accounts::CHATGPT,
            "accountId":"account-fixture"})
        );
        let mut second = row.clone();
        second["id"] = json!("other-account");
        credentials
            .modify_record(super::super::accounts::CHATGPT, |_| {
                Ok(Some(super::super::accounts::record(vec![row, second])))
            })
            .unwrap();
        assert_eq!(model.access().await["mode"], "unknown");
        let mut changed = model.clone();
        changed.provider = "provider-with-same-model-id".into();
        assert_eq!(changed.access().await["mode"], "unknown");
        runtime.shutdown().await;
    }
}

#[cfg(test)]
mod deepseek_account_tests {
    use super::*;

    #[test]
    fn account_failures_keep_http_facts_and_do_not_reclassify_other_authentication_errors() {
        let denied = super::super::model_failure::http_parts(
            reqwest::StatusCode::UNAUTHORIZED,
            &header::HeaderMap::new(),
            &Value::Null,
        );
        let denied = super::super::model_failure::facts(&deepseek_account_error(denied));
        assert_eq!(denied["code"], "ACCOUNT_TOKEN_INVALID");
        assert_eq!(denied["status"], 401);
        let forbidden = super::super::model_failure::http_parts(
            reqwest::StatusCode::FORBIDDEN,
            &header::HeaderMap::new(),
            &Value::Null,
        );
        assert_eq!(
            super::super::model_failure::facts(&deepseek_account_error(forbidden))["code"],
            "AUTH"
        );
        let quota = super::super::model_failure::new("QUOTA", "quota reached");
        let quota = super::super::model_failure::facts(&deepseek_account_error(quota));
        assert_eq!(quota["code"], "ACCOUNT_QUOTA_EXCEEDED");
        assert_eq!(quota["message"], "quota reached");
        assert_eq!(
            super::super::model_failure::facts(&deepseek_signed_out())["code"],
            "ACCOUNT_SIGN_IN_REQUIRED"
        );
    }
}
