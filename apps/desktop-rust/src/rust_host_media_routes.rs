//! Captured media routes, canonical preference ordering and rejection-only failover.
//! Google media metadata never grants a conversation transport.

use base64::Engine;
use reqwest::{
    header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE},
    Client, Response, Url,
};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use tokio::sync::watch;

use super::{
    catalog,
    credentials::CredentialSnapshot,
    model::{Auth, Protocol},
};

#[path = "rust_host_media_chatgpt.rs"]
mod chatgpt_images;
#[path = "rust_host_media_video.rs"]
mod video;

pub(super) const GOOGLE: &str = "google-generative-ai";
pub(super) const MISSING_CREDENTIAL: &str = "Media provider credential is unavailable.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Endpoint {
    Images,
    Videos,
}
impl Endpoint {
    pub fn path(self) -> &'static str {
        match self {
            Self::Images => "images/generations",
            Self::Videos => "videos",
        }
    }
}

pub(super) struct GenerationRequest {
    pub endpoint: Endpoint,
    pub body: Value,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub max_response_bytes: usize,
    pub poll_interval_ms: u64,
}

pub(super) struct Generated {
    pub provider: String,
    pub model: String,
    pub response: Response,
}

#[derive(Clone)]
struct Selection {
    provider: String,
    model: String,
}
enum Backend {
    Pi { api: String, base: Url, auth: Auth },
    Gemini(Arc<super::media_gemini_web::Runtime>),
    ChatGpt(Arc<chatgpt_images::Runtime>),
}
struct Candidate {
    provider: String,
    model: String,
    endpoints: Vec<String>,
    backend: Backend,
}

/// All pi-ai references and route fields are captured before the first request awaits.
/// The supplied client must disable redirects and have no credential default headers.
pub(super) struct Runtime {
    client: Client,
    candidates: Vec<Candidate>,
    image: Option<Selection>,
    video: Option<Selection>,
    configuration_error: Option<&'static str>,
}

pub(super) fn validate_preferences(settings: &Value) -> Result<(), &'static str> {
    for key in ["imageModel", "videoModel"] {
        let Some(selection) = settings.get(key) else {
            continue;
        };
        let fields = selection
            .as_object()
            .ok_or("media model selection must be an object")?;
        if fields.len() != 2
            || fields
                .keys()
                .any(|field| !matches!(field.as_str(), "provider" | "model"))
        {
            return Err("media model selection requires provider and model");
        }
        let provider = selection["provider"]
            .as_str()
            .filter(|text| !text.is_empty())
            .ok_or("media provider must be nonempty")?;
        let model = selection["model"]
            .as_str()
            .filter(|text| !text.is_empty())
            .ok_or("media model must be nonempty")?;
        // Other adapters own their catalogs; their selection remains global and explicit.
        if let Some(spec) = settings["providers"].get(provider) {
            let config = catalog::parse_provider(provider, spec)?;
            if !config.models.iter().any(|entry| entry.id == model) {
                return Err("selected media model is absent from its provider catalog");
            }
        }
    }
    Ok(())
}

pub(super) fn chatgpt_models(spec: &Value) -> Result<Vec<Value>, &'static str> {
    chatgpt_images::models(spec)
}
pub(super) fn chatgpt_builtin_image(id: &str) -> bool {
    chatgpt_images::builtin_image(id)
}

fn selection(settings: &Value, key: &str) -> Option<Selection> {
    Some(Selection {
        provider: settings[key]["provider"].as_str()?.into(),
        model: settings[key]["model"].as_str()?.into(),
    })
}

pub(super) fn enroll_preferences(
    settings: &Value,
    provider: &str,
    model: &str,
    endpoints: &mut Vec<String>,
) {
    for (key, endpoint) in [
        ("imageModel", "images/generations"),
        ("videoModel", "videos"),
    ] {
        if settings[key]["provider"] == provider && settings[key]["model"] == model {
            endpoints.retain(|path| path != "generateContent");
            if !endpoints.iter().any(|path| path == endpoint) {
                endpoints.push(endpoint.into());
            }
        }
    }
}

/// Generation families are inferred from model IDs, never from image input support.
pub(super) fn model_endpoints(id: &str, api: &str, configured: Option<&[String]>) -> Vec<String> {
    if let Some(paths) = configured.filter(|paths| !paths.is_empty()) {
        return paths.to_vec();
    }
    let family = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    let paths: &[&str] = if family.starts_with("gpt-image-")
        || family.starts_with("chatgpt-image-")
        || family == "dall-e-2"
    {
        &["images/generations", "images/edits"]
    } else if family == "dall-e-3" || image_family(&family) {
        &["images/generations"]
    } else if family == "sora"
        || family.starts_with("sora-")
        || named_family(&family, "grok-imagine-video")
    {
        &["videos"]
    } else if family.starts_with("text-embedding-") || family.starts_with("embedding-") {
        &["embeddings"]
    } else if family.starts_with("tts-") {
        &["audio/speech"]
    } else if family.starts_with("whisper-") {
        &["audio/transcriptions", "audio/translations"]
    } else if family.starts_with("omni-moderation") || family.starts_with("text-moderation") {
        &["moderations"]
    } else {
        return vec![Protocol::parse(api)
            .map_or("generateContent", Protocol::path)
            .into()];
    };
    paths.iter().map(|value| (*value).into()).collect()
}

fn named_family(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('.') || tail.starts_with('-'))
}
fn image_family(family: &str) -> bool {
    static GEMINI: OnceLock<regex::Regex> = OnceLock::new();
    GEMINI
        .get_or_init(|| regex::Regex::new(r"^gemini-[a-z0-9.-]*image(?:-|$)").unwrap())
        .is_match(family)
        || named_family(family, "grok-imagine-image")
        || named_family(family, "grok-2-image")
}

impl Runtime {
    pub fn resolve(
        settings: &Value,
        credentials: &CredentialSnapshot<'_>,
        client: &Client,
    ) -> Result<Self, &'static str> {
        validate_preferences(settings)?;
        let mut candidates = Vec::new();
        if let Some(providers) = settings["providers"].as_object() {
            for (id, spec) in providers {
                let config = catalog::parse_provider(id, spec)?;
                let mut references = Vec::new();
                for reference in config
                    .api_key_env
                    .iter()
                    .chain(&config.api_key_fallback_envs)
                {
                    if !references.contains(&reference.as_str()) {
                        references.push(reference.as_str());
                    }
                }
                let auth = super::provider_auth::resolve(id, references, credentials);
                for model in config.models {
                    let mut endpoints =
                        model_endpoints(&model.id, &model.api, model.endpoints.as_deref());
                    enroll_preferences(settings, id, &model.id, &mut endpoints);
                    candidates.push(Candidate {
                        provider: id.clone(),
                        model: model.id,
                        endpoints,
                        backend: Backend::Pi {
                            api: model.api,
                            base: Url::parse(&model.base_url)
                                .map_err(|_| "invalid media base URL")?,
                            auth: auth.clone(),
                        },
                    });
                }
            }
        }
        Ok(Self {
            client: client.clone(),
            candidates,
            image: selection(settings, "imageModel"),
            video: selection(settings, "videoModel"),
            configuration_error: None,
        })
    }

    pub fn with_gemini_web(
        mut self,
        provider: Option<Arc<super::media_gemini_web::Runtime>>,
    ) -> Self {
        if let Some(provider) = provider {
            if self
                .candidates
                .iter()
                .any(|candidate| candidate.provider == "gemini-web")
            {
                self.configuration_error = Some("Media provider ID is already registered.");
                return self;
            }
            for model in provider.models() {
                self.candidates.push(Candidate {
                    provider: "gemini-web".into(),
                    model: model.id,
                    endpoints: model.endpoints,
                    backend: Backend::Gemini(Arc::clone(&provider)),
                });
            }
        }
        self
    }

    pub fn with_chatgpt(
        mut self,
        settings: &Value,
        pool: Arc<super::account_pool::Pool>,
    ) -> Result<Self, &'static str> {
        let Some(spec) = settings.pointer("/providers/chatgpt") else {
            return Ok(self);
        };
        if self
            .candidates
            .iter()
            .any(|candidate| candidate.provider == "chatgpt")
        {
            return Err("Media provider ID is already registered.");
        }
        let provider = Arc::new(chatgpt_images::Runtime::resolve(spec, pool)?);
        for model in provider.models() {
            self.candidates.push(Candidate {
                provider: "chatgpt".into(),
                model: model["id"]
                    .as_str()
                    .expect("validated ChatGPT image model")
                    .into(),
                endpoints: vec!["images/generations".into()],
                backend: Backend::ChatGpt(Arc::clone(&provider)),
            });
        }
        Ok(self)
    }

    pub async fn generate(
        &self,
        request: GenerationRequest,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Option<Generated>, String> {
        check_cancel(cancel)?;
        if let Some(error) = self.configuration_error {
            return Err(error.into());
        }
        if !request.body.is_object()
            || request.max_response_bytes == 0
            || request.poll_interval_ms == 0
            || request.poll_interval_ms > 2_147_483_647
        {
            return Err("Invalid media generation request.".into());
        }
        let preference = match request.endpoint {
            Endpoint::Images => &self.image,
            Endpoint::Videos => &self.video,
        };
        let selected = preference.as_ref().filter(|selected| {
            request
                .provider
                .as_ref()
                .is_none_or(|provider| provider == &selected.provider)
        });
        let preferred = |candidate: &&Candidate| {
            selected.is_some_and(|selected| {
                candidate.provider == selected.provider && candidate.model == selected.model
            })
        };
        let catalog: Vec<_> = self
            .candidates
            .iter()
            .filter(|candidate| {
                request
                    .provider
                    .as_ref()
                    .is_none_or(|provider| candidate.provider == *provider)
            })
            .collect();
        if selected.is_some() && !catalog.iter().any(preferred) {
            return Err("Selected media model is absent from its active catalog.".into());
        }
        let mut candidates: Vec<_> = catalog
            .into_iter()
            .filter(|candidate| {
                preferred(candidate)
                    || candidate
                        .endpoints
                        .iter()
                        .any(|endpoint| endpoint == request.endpoint.path())
            })
            .collect();
        candidates.sort_by_key(|candidate| {
            std::cmp::Reverse(if preferred(candidate) {
                2
            } else {
                u8::from(request.model.as_ref() == Some(&candidate.model))
            })
        });
        let mut failure = None;
        for candidate in candidates {
            check_cancel(cancel)?;
            if !candidate
                .endpoints
                .iter()
                .any(|endpoint| endpoint == request.endpoint.path())
            {
                return Err("Selected model does not support this media endpoint.".into());
            }
            let response = match &candidate.backend {
                Backend::ChatGpt(provider) => match provider
                    .request(request.endpoint, &request.body, &candidate.model, cancel)
                    .await
                {
                    Ok(response) => response,
                    Err(error) if error == MISSING_CREDENTIAL => {
                        failure = Some(error);
                        continue;
                    }
                    Err(error) => return Err(error),
                },
                Backend::Gemini(provider) => match provider
                    .request(
                        request.endpoint.path(),
                        &request.body,
                        &candidate.model,
                        request.max_response_bytes,
                        request.poll_interval_ms,
                        cancel,
                    )
                    .await
                {
                    Ok(response) => response,
                    Err(error) if error == MISSING_CREDENTIAL => {
                        failure = Some(error);
                        continue;
                    }
                    Err(error) => return Err(error),
                },
                Backend::Pi { api, base, auth } => {
                    let spec = submission(candidate, api, base, &request)?;
                    let attempts = match credential_headers(auth, api == GOOGLE) {
                        Ok(headers) => headers,
                        Err(AuthError::Missing) => {
                            failure = Some(MISSING_CREDENTIAL.into());
                            continue;
                        }
                        Err(AuthError::Unsupported) => {
                            return Err("Media provider authentication is unsupported.".into())
                        }
                    };
                    let mut accepted = None;
                    for (index, headers) in attempts.iter().enumerate() {
                        check_cancel(cancel)?;
                        let builder = self
                            .client
                            .post(spec.url.clone())
                            .headers(headers.clone())
                            .header(CONTENT_TYPE, spec.content_type.clone())
                            .body(spec.body.clone());
                        let response = tokio::select! { biased; _=cancelled(cancel)=>return Err("Media generation cancelled.".into()), response=builder.send()=>response.map_err(|_| "Media generation transport failed.")? };
                        if response.status().is_redirection() {
                            return Err("Media generation redirects are refused.".into());
                        }
                        if rejection(response.status().as_u16()) && index + 1 < attempts.len() {
                            drop(response);
                            continue;
                        }
                        if request.endpoint == Endpoint::Videos && response.status().is_success() {
                            accepted = Some(
                                video::complete(
                                    response,
                                    video::Route {
                                        protocol: spec.video_protocol,
                                        base_url: base.clone(),
                                        headers: headers.clone(),
                                        client: self.client.clone(),
                                    },
                                    video::Limits {
                                        max_response_bytes: request.max_response_bytes,
                                        poll_interval_ms: request.poll_interval_ms,
                                    },
                                    cancel,
                                )
                                .await?,
                            );
                        } else if spec.xai_image && response.status().is_success() {
                            accepted = Some(
                                normalize_xai(response, request.max_response_bytes, cancel).await?,
                            );
                        } else {
                            accepted = Some(response);
                        }
                        break;
                    }
                    accepted.ok_or("Media provider credential is unavailable.")?
                }
            };
            if response.status().is_success() {
                return Ok(Some(Generated {
                    provider: candidate.provider.clone(),
                    model: candidate.model.clone(),
                    response,
                }));
            }
            let status = response.status().as_u16();
            drop(response);
            let error = format!("Media generation failed (HTTP {status}).");
            if !rejection(status) {
                return Err(error);
            }
            failure = Some(error);
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }
}

enum AuthError {
    Missing,
    Unsupported,
}
fn credential_headers(auth: &Auth, google: bool) -> Result<Vec<HeaderMap>, AuthError> {
    let keys = match auth {
        Auth::Bearer(keys) | Auth::FixedBearer(keys) | Auth::Anthropic(keys) => keys,
        Auth::Anonymous => return Ok(vec![HeaderMap::new()]),
        Auth::Unavailable(message) if *message == "provider credential is unavailable" => {
            return Err(AuthError::Missing)
        }
        _ => return Err(AuthError::Unsupported),
    };
    if keys.is_empty() {
        return Err(AuthError::Missing);
    }
    keys.iter()
        .map(|key| {
            let mut headers = HeaderMap::new();
            let (name, value) = if google {
                ("x-goog-api-key", key.clone())
            } else {
                (AUTHORIZATION.as_str(), format!("Bearer {key}"))
            };
            let mut value = HeaderValue::from_str(&value).map_err(|_| AuthError::Missing)?;
            value.set_sensitive(true);
            headers.insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| AuthError::Unsupported)?,
                value,
            );
            Ok(headers)
        })
        .collect()
}

struct Submission {
    url: Url,
    body: Vec<u8>,
    content_type: String,
    xai_image: bool,
    video_protocol: video::Protocol,
}
fn submission(
    candidate: &Candidate,
    api: &str,
    base: &Url,
    request: &GenerationRequest,
) -> Result<Submission, String> {
    if request.body.get("referenceImages").is_some() {
        return Err("Reference-image videos require Gemini Web.".into());
    }
    if base.username() != ""
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
        || (base.scheme() != "https"
            && !(base.scheme() == "http"
                && matches!(
                    base.host_str(),
                    Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
                )))
    {
        return Err("Invalid media generation endpoint.".into());
    }
    let family = candidate
        .model
        .rsplit('/')
        .next()
        .unwrap_or(&candidate.model)
        .to_ascii_lowercase();
    let google = api == GOOGLE;
    let google_video = google && request.endpoint == Endpoint::Videos;
    let xai_image = request.endpoint == Endpoint::Images
        && (named_family(&family, "grok-imagine-image") || named_family(&family, "grok-2-image"));
    let xai_video =
        request.endpoint == Endpoint::Videos && named_family(&family, "grok-imagine-video");
    let chat_image = request.endpoint == Endpoint::Images
        && !google
        && (family.starts_with("gemini-") && image_family(&family)
            || candidate
                .endpoints
                .iter()
                .any(|path| path == "chat/completions"));
    let aspect = if google || chat_image || xai_image || xai_video {
        aspect_ratio(request.body.get("size"))?
    } else {
        None
    };
    if xai_image
        && (request
            .body
            .get("background")
            .is_some_and(|value| value != "auto")
            || request
                .body
                .get("quality")
                .is_some_and(|value| !matches!(value.as_str(), Some("auto" | "low" | "medium"))))
    {
        return Err("Unsupported xAI image controls.".into());
    }
    let seconds = if google_video || xai_video {
        request.body.get("seconds").map(number).transpose()?
    } else {
        None
    };
    if xai_video && seconds.is_some_and(|value| !(1.0..=15.0).contains(&value)) {
        return Err("xAI video duration must be between 1 and 15 seconds.".into());
    }
    if google_video && seconds.is_some_and(|value| ![4.0, 6.0, 8.0].contains(&value)) {
        return Err("Veo video duration must be 4, 6, or 8 seconds.".into());
    }
    if google
        && !google_video
        && request
            .body
            .get("n")
            .is_some_and(|value| value.as_f64() != Some(1.0))
    {
        return Err("Google image generation accepts one image.".into());
    }
    let mut fields = if xai_image || xai_video {
        json!({"model":candidate.model,"prompt":request.body["prompt"]})
    } else if google_video {
        json!({"instances":[{"prompt":request.body["prompt"]}],"parameters":{"sampleCount":1}})
    } else if google {
        json!({"contents":[{"role":"user","parts":[{"text":request.body["prompt"]}]}],"generationConfig":{"responseModalities":["IMAGE"]}})
    } else if chat_image {
        json!({"model":candidate.model,"stream":false,"messages":[{"role":"user","content":request.body["prompt"]}],"modalities":["image","text"]})
    } else {
        let mut fields = request.body.clone();
        fields["model"] = json!(candidate.model);
        fields
    };
    if let Some(aspect) = aspect {
        if xai_image || xai_video {
            fields["aspect_ratio"] = json!(aspect);
        } else if google_video {
            fields["parameters"]["aspectRatio"] = json!(aspect);
        } else if google {
            fields["generationConfig"]["imageConfig"] = json!({"aspectRatio":aspect});
        } else if chat_image {
            fields["image_config"] = json!({"aspect_ratio":aspect});
        }
    }
    if xai_image {
        fields["response_format"] = json!("b64_json");
        if let Some(n) = request.body.get("n") {
            fields["n"] = n.clone();
        }
        if let Some(q) = request.body.get("quality").filter(|q| *q != "auto") {
            fields["quality"] = q.clone();
        }
    }
    if chat_image {
        if let Some(n) = request.body.get("n") {
            fields["n"] = n.clone();
        }
    }
    if let Some(seconds) = seconds {
        if xai_video {
            fields["duration"] = json_number(seconds);
        } else if google_video {
            fields["parameters"]["durationSeconds"] = json_number(seconds);
        }
    }
    let tail = if google {
        format!(
            "models/{}:{}",
            encoded_component(&candidate.model),
            if google_video {
                "predictLongRunning"
            } else {
                "generateContent"
            }
        )
    } else if chat_image {
        "chat/completions".into()
    } else if xai_video {
        "videos/generations".into()
    } else {
        request.endpoint.path().into()
    };
    let url = Url::parse(&format!("{}/{}", base.as_str().trim_end_matches('/'), tail))
        .map_err(|_| "Invalid media generation endpoint.")?;
    let (body, content_type) =
        if request.endpoint == Endpoint::Videos && !google_video && !xai_video {
            multipart(&fields)?
        } else {
            (
                serde_json::to_vec(&fields).map_err(|_| "Invalid media generation body.")?,
                "application/json".into(),
            )
        };
    Ok(Submission {
        url,
        body,
        content_type,
        xai_image,
        video_protocol: if google {
            video::Protocol::Google
        } else if xai_video {
            video::Protocol::Xai
        } else {
            video::Protocol::OpenAi
        },
    })
}

fn encoded_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(encoded, "%{byte:02X}").expect("writing to String succeeds");
        }
    }
    encoded
}
fn number(value: &Value) -> Result<f64, String> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
        .filter(|value| value.is_finite())
        .ok_or_else(|| "Invalid media duration.".into())
}
fn json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() <= super::session_log::MAX_SAFE_INTEGER as f64 {
        json!(value as i64)
    } else {
        json!(value)
    }
}
fn aspect_ratio(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    if value == "auto" {
        return Ok(None);
    };
    let (width, height) = value
        .as_str()
        .and_then(|value| value.split_once('x'))
        .ok_or("Invalid image dimensions.")?;
    if width.is_empty()
        || height.is_empty()
        || !width
            .bytes()
            .chain(height.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err("Invalid image dimensions.".into());
    }
    let width = width
        .parse::<u64>()
        .ok()
        .filter(|v| *v > 0 && *v <= super::session_log::MAX_SAFE_INTEGER)
        .ok_or("Invalid image dimensions.")?;
    let height = height
        .parse::<u64>()
        .ok()
        .filter(|v| *v > 0 && *v <= super::session_log::MAX_SAFE_INTEGER)
        .ok_or("Invalid image dimensions.")?;
    let (mut a, mut b) = (width, height);
    while b != 0 {
        (a, b) = (b, a % b)
    }
    Ok(Some(format!("{}:{}", width / a, height / a)))
}
fn multipart(fields: &Value) -> Result<(Vec<u8>, String), String> {
    let boundary = format!("hydra-{}", uuid::Uuid::new_v4().simple());
    let mut body = String::new();
    for (key, value) in fields.as_object().ok_or("Invalid video fields.")? {
        let text = match value {
            Value::String(value) => value.clone(),
            Value::Number(value) => value.to_string(),
            _ => return Err("Video fields must be text or numbers.".into()),
        };
        let key = key
            .replace('\r', "%0D")
            .replace('\n', "%0A")
            .replace('"', "%22");
        body.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{text}\r\n"
        ));
    }
    body.push_str(&format!("--{boundary}--\r\n"));
    Ok((
        body.into_bytes(),
        format!("multipart/form-data; boundary={boundary}"),
    ))
}
fn rejection(status: u16) -> bool {
    matches!(status, 401 | 404 | 429)
}
fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() {
        Err("Media generation cancelled.".into())
    } else {
        Ok(())
    }
}
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

async fn normalize_xai(
    mut response: Response,
    limit: usize,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Response, String> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err("Image response exceeds its byte limit.".into());
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {biased;_=cancelled(cancel)=>return Err("Media generation cancelled.".into()),chunk=response.chunk()=>chunk.map_err(|_|"Image response read failed.")?};
        let Some(chunk) = chunk else { break };
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err("Image response exceeds its byte limit.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid xAI image response.")?;
    let data = value["data"]
        .as_array()
        .filter(|data| !data.is_empty())
        .ok_or("xAI returned no inline images.")?;
    let mut parts = Vec::new();
    for entry in data {
        let encoded = entry["b64_json"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or("Invalid xAI inline image.")?;
        let prefix = base64::engine::general_purpose::STANDARD
            .decode(&encoded.as_bytes()[..encoded.len().min(24)])
            .map_err(|_| "Invalid xAI inline image.")?;
        let mime = if prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if prefix.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else if prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            return Err("Unsupported xAI image format.".into());
        };
        parts.push(json!({"inlineData":{"mimeType":mime,"data":encoded}}));
    }
    let body = serde_json::to_vec(
        &json!({"candidates":[{"finishReason":"STOP","content":{"parts":parts}}]}),
    )
    .map_err(|_| "Image normalization failed.")?;
    if body.len() > limit {
        return Err("Image response exceeds its byte limit.".into());
    }
    check_cancel(cancel)?;
    let response = hyper::Response::builder()
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .map_err(|_| "Image normalization failed.")?;
    Ok(Response::from(response))
}

#[cfg(test)]
mod tests {
    use super::super::credentials::Credentials;
    use super::*;
    use std::{fs, path::Path};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
        time::{timeout, Duration},
    };

    fn document(home: &Path, refs: Value) {
        let file = home.join(".credentials.yaml");
        fs::write(
            &file,
            json!({"version":1,"refs":refs,"records":{}}).to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    async fn server(
        statuses: Vec<u16>,
    ) -> (
        String,
        mpsc::UnboundedReceiver<Value>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/v1", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            for status in statuses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let header_end = loop {
                    let mut chunk = [0; 2048];
                    let n = socket.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&chunk[..n]);
                    if let Some(i) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.split_once(':')
                            .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                            .map(|(_, v)| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap();
                while bytes.len() < header_end + length {
                    let mut chunk = [0; 2048];
                    let n = socket.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&chunk[..n]);
                }
                let value = |name: &str| {
                    headers.lines().find_map(|line| {
                        line.split_once(':')
                            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                            .map(|(_, value)| value.trim().to_owned())
                    })
                };
                tx.send(json!({"path":headers.lines().next().unwrap().split_whitespace().nth(1).unwrap(),"authorization":value("authorization"),"googleKey":value("x-goog-api-key"),"body":serde_json::from_slice::<Value>(&bytes[header_end..header_end+length]).unwrap()})).unwrap();
                socket.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        (origin, rx, task)
    }
    fn request() -> GenerationRequest {
        GenerationRequest {
            endpoint: Endpoint::Images,
            body: json!({"prompt":"fixture","n":1,"size":"1024x768"}),
            provider: None,
            model: None,
            max_response_bytes: 4096,
            poll_interval_ms: 1,
        }
    }

    #[test]
    fn generation_families_do_not_infer_conversation_from_image_input() {
        assert_eq!(
            encoded_component("vendor/model:variant"),
            "vendor%2Fmodel%3Avariant"
        );
        for id in [
            "gpt-image-2",
            "vendor/gemini-3.1-flash-image",
            "grok-imagine-image-1",
            "dall-e-3",
        ] {
            assert_eq!(
                model_endpoints(id, "openai-completions", None)
                    .first()
                    .map(String::as_str),
                Some("images/generations")
            );
        }
        assert_eq!(
            model_endpoints("text-embedding-3-small", "openai-completions", None),
            vec!["embeddings"]
        );
        assert_eq!(
            model_endpoints("ordinary-chat", "openai-completions", None),
            vec!["chat/completions"]
        );
        let explicit = vec!["images/generations".into()];
        assert_eq!(
            model_endpoints("ordinary-chat", "openai-completions", Some(&explicit)),
            explicit
        );
    }

    #[test]
    fn preferences_preserve_external_adapter_identity_and_require_owned_membership() {
        let mut settings = json!({"providers":{"fixture":{"api":GOOGLE,"baseURL":"http://127.0.0.1:1234/v1beta","models":[{"id":"future-image"}]}},"imageModel":{"provider":"fixture","model":"future-image"}});
        assert!(validate_preferences(&settings).is_ok());
        let mut endpoints = vec!["generateContent".into()];
        enroll_preferences(&settings, "fixture", "future-image", &mut endpoints);
        assert_eq!(endpoints, vec!["images/generations"]);
        settings["imageModel"]["model"] = json!("absent");
        assert!(validate_preferences(&settings).is_err());
        settings["imageModel"] = json!({"provider":"external-account","model":"same-id"});
        assert!(validate_preferences(&settings).is_ok());
        settings["imageModel"] = json!({"provider":"fixture"});
        assert!(validate_preferences(&settings).is_err());
    }

    #[tokio::test]
    async fn saved_preference_precedes_hint_and_rotates_captured_google_keys() {
        let home = tempfile::tempdir().unwrap();
        let key = format!(
            "HYDRA_MEDIA_{}",
            uuid::Uuid::new_v4().simple().to_string().to_uppercase()
        );
        let fallback = format!("{key}_FALLBACK");
        let mut references = serde_json::Map::new();
        references.insert(key.clone(), json!("captured-primary"));
        references.insert(fallback.clone(), json!("captured-fallback"));
        document(home.path(), Value::Object(references));
        let credentials = Credentials::open(home.path()).unwrap();
        let (base, mut calls, task) = server(vec![401, 200]).await;
        let mut settings = json!({"providers":{"fixture":{"api":GOOGLE,"baseURL":base,"apiKeyEnv":key,"apiKeyFallbackEnvs":[fallback],"models":[{"id":"hint","endpoints":["images/generations"]},{"id":"selected"}]}},"imageModel":{"provider":"fixture","model":"selected"}});
        let runtime = Runtime::resolve(
            &settings,
            &credentials.snapshot(),
            &super::super::model::Model::client().unwrap(),
        )
        .unwrap();
        settings["imageModel"]["model"] = json!("hint");
        settings["providers"]["fixture"]["baseURL"] = json!("https://unreachable.invalid/");
        credentials.write(&key, Some("new-primary".into())).unwrap();
        credentials
            .write(&fallback, Some("new-fallback".into()))
            .unwrap();
        let (_tx, mut cancel) = watch::channel(false);
        let mut input = request();
        input.model = Some("hint".into());
        let generated = timeout(Duration::from_secs(5), runtime.generate(input, &mut cancel))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(generated.model, "selected");
        let first = calls.recv().await.unwrap();
        let second = calls.recv().await.unwrap();
        assert_eq!(first["googleKey"], "captured-primary");
        assert_eq!(second["googleKey"], "captured-fallback");
        assert_eq!(first["authorization"], Value::Null);
        assert_eq!(first["path"], "/v1/models/selected:generateContent");
        assert_eq!(second["path"], first["path"]);
        assert_eq!(
            first["body"],
            json!({"contents":[{"role":"user","parts":[{"text":"fixture"}]}],"generationConfig":{"responseModalities":["IMAGE"],"imageConfig":{"aspectRatio":"4:3"}}})
        );
        task.await.unwrap();
    }

    #[tokio::test]
    async fn explicit_rejections_advance_models_but_forbidden_does_not() {
        for statuses in [vec![404, 200], vec![403]] {
            let home = tempfile::tempdir().unwrap();
            document(home.path(), json!({}));
            let credentials = Credentials::open(home.path()).unwrap();
            let (base, mut calls, task) = server(statuses.clone()).await;
            let settings = json!({"providers":{"fixture":{"api":"openai-completions","baseURL":base,"models":[{"id":"first","endpoints":["images/generations"]},{"id":"second","endpoints":["images/generations"]}]}}});
            let runtime = Runtime::resolve(
                &settings,
                &credentials.snapshot(),
                &super::super::model::Model::client().unwrap(),
            )
            .unwrap();
            let (_tx, mut cancel) = watch::channel(false);
            let result = timeout(
                Duration::from_secs(5),
                runtime.generate(request(), &mut cancel),
            )
            .await
            .unwrap();
            assert_eq!(calls.recv().await.unwrap()["body"]["model"], "first");
            if statuses.len() == 2 {
                assert_eq!(result.unwrap().unwrap().model, "second");
                assert_eq!(calls.recv().await.unwrap()["body"]["model"], "second");
            } else {
                assert!(matches!(result,Err(ref error) if error.contains("403")));
            }
            task.await.unwrap();
            assert!(calls.recv().await.is_none());
        }
    }

    #[tokio::test]
    async fn invalid_reference_request_and_missing_selection_fail_without_http() {
        let home = tempfile::tempdir().unwrap();
        document(home.path(), json!({}));
        let credentials = Credentials::open(home.path()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let settings = json!({"providers":{"fixture":{"api":"openai-completions","baseURL":format!("http://{}/v1",listener.local_addr().unwrap()),"apiKeyEnv":"UNCONFIGURED_MEDIA_FIXTURE_KEY","models":[{"id":"image","endpoints":["images/generations"]}]}}});
        let client = super::super::model::Model::client().unwrap();
        let runtime = Runtime::resolve(&settings, &credentials.snapshot(), &client).unwrap();
        let (_tx, mut cancel) = watch::channel(false);
        let mut input = request();
        input.body["referenceImages"] = json!(["reference"]);
        assert!(
            matches!(runtime.generate(input,&mut cancel).await,Err(ref error) if error.contains("Gemini Web"))
        );
        let mut selected = settings;
        selected["imageModel"] = json!({"provider":"external-account","model":"absent"});
        let runtime = Runtime::resolve(&selected, &credentials.snapshot(), &client).unwrap();
        assert!(
            matches!(runtime.generate(request(),&mut cancel).await,Err(ref error) if error.contains("active catalog"))
        );
        assert!(timeout(Duration::from_millis(30), listener.accept())
            .await
            .is_err());
    }
}
