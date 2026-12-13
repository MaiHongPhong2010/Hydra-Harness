//! Native media consumers; provider routing and immutable attachment storage remain owned services.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{io, path::Path};

use super::{
    attachments::{self, Objects, Prepared, PromptPart},
    credentials::{valid_reference, CredentialSnapshot},
    media_routes::{Endpoint, GenerationRequest, Runtime},
};
use tokio::sync::watch;

pub(super) const NAMESPACE: &str = "tool-media";
pub(super) const TOOLS: [&str; 4] = [
    "gemini_web_retrieve",
    "image_generate",
    "image_generate_google",
    "video_generate",
];
const IMAGE_PROMPT: &str = "Refine the user request into an image prompt using your current conversation context before calling this tool. Use precise terminology for composition, framing, lighting, materials, and style where the request supports it. Preserve the subject, intent, exact quoted text and its language, counts, and all constraints or exclusions. Do not invent requirements or add conflicting details. If the user requests an exact prompt or no rewriting, pass that prompt verbatim. Send the final generation prompt only, without commentary.";
const VIDEO_PROMPT: &str = "Refine the user request into a video prompt using your current conversation context before calling this tool. Use precise terminology for shot framing, camera movement, subject motion, timing, lighting, and style where the request supports it. Preserve the subject, intent, exact quoted text and its language, counts, duration, aspect ratio, and all constraints or exclusions. Keep the prompt consistent with seconds and size when supplied. Do not invent requirements or add conflicting details. If the user requests an exact prompt or no rewriting, pass that prompt verbatim. Send the final generation prompt only, without commentary.";
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MAX_TIMER: u64 = 2_147_483_647;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ImageConfig {
    pub use_provider_models: bool,
    pub provider: Option<String>,
    pub model: String,
    #[serde(rename = "baseURL")]
    pub base_url: String,
    pub api_key_env: String,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub max_prompt_chars: usize,
    pub max_images: usize,
    #[serde(default)]
    pub fallback_models: Vec<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct VideoConfig {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub timeout_ms: u64,
    pub poll_interval_ms: u64,
    pub max_response_bytes: usize,
    pub max_video_bytes: usize,
    pub max_prompt_chars: usize,
}

#[derive(Clone)]
pub(super) struct Config {
    pub openai: ImageConfig,
    pub google: ImageConfig,
    pub video: VideoConfig,
}

pub(super) fn defaults() -> Value {
    json!({
        "openai":{"useProviderModels":true,"model":"gpt-image-1.5","baseURL":"https://api.openai.com/v1",
            "apiKeyEnv":"OPENAI_API_KEY","timeoutMs":180000,"maxResponseBytes":33554432,"maxPromptChars":32000,"maxImages":4,"fallbackModels":[]},
        "google":{"useProviderModels":true,"model":"gemini-3.1-flash-image","baseURL":"https://generativelanguage.googleapis.com/v1",
            "apiKeyEnv":"GEMINI_API_KEY","timeoutMs":180000,"maxResponseBytes":33554432,"maxPromptChars":32000,"maxImages":4},
        "video":{"timeoutMs":900000,"pollIntervalMs":10000,"maxResponseBytes":1048576,"maxVideoBytes":104857600,"maxPromptChars":32000}
    })
}

/// Schemastery field dictionary, wrapped by the owning Settings namespace.
pub(super) fn schema() -> Value {
    let text = json!({"type":"string"});
    let number = json!({"type":"number"});
    let image = json!({"useProviderModels":{"type":"boolean"},"provider":text,"model":text,"baseURL":text,
        "apiKeyEnv":{"type":"string","meta":{"role":"credential-ref"}},"timeoutMs":number,
        "maxResponseBytes":number,"maxPromptChars":number,"maxImages":number});
    let mut openai = image.clone();
    openai["fallbackModels"] = json!({"type":"array","inner":text});
    json!({"openai":{"type":"object","dict":openai},"google":{"type":"object","dict":image},
        "video":{"type":"object","dict":{"provider":text,"model":text,"timeoutMs":number,
        "pollIntervalMs":number,"maxResponseBytes":number,"maxVideoBytes":number,"maxPromptChars":number}}})
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let raw = value.as_object().ok_or_else(config_error)?;
        if raw
            .keys()
            .any(|key| !["openai", "google", "video"].contains(&key.as_str()))
        {
            return Err(config_error());
        }
        let mut merged = defaults();
        for (name, section) in raw {
            let fields = section.as_object().ok_or_else(config_error)?;
            let target = merged[name].as_object_mut().unwrap();
            if fields.keys().any(|key| {
                !target.contains_key(key) && !["provider", "model"].contains(&key.as_str())
            }) {
                return Err(config_error());
            }
            target.extend(fields.clone());
        }
        let openai: ImageConfig =
            serde_json::from_value(merged["openai"].clone()).map_err(|_| config_error())?;
        let google: ImageConfig =
            serde_json::from_value(merged["google"].clone()).map_err(|_| config_error())?;
        let video: VideoConfig =
            serde_json::from_value(merged["video"].clone()).map_err(|_| config_error())?;
        for (config, google) in [(&openai, false), (&google, true)] {
            if !positive(config.timeout_ms)
                || [
                    config.max_response_bytes,
                    config.max_prompt_chars,
                    config.max_images,
                ]
                .into_iter()
                .any(|value| !positive(value as u64))
                || (!google && config.max_images > 10)
                || trim(&config.model).is_empty()
                || (google && !bare_model(&config.model))
                || config
                    .provider
                    .as_ref()
                    .is_some_and(|provider| trim(provider).is_empty())
                || config
                    .fallback_models
                    .iter()
                    .any(|model| trim(model).is_empty())
                || !valid_reference(&config.api_key_env)
            {
                return Err(config_error());
            }
            endpoint(&config.base_url)?;
        }
        if [
            video.timeout_ms,
            video.poll_interval_ms,
            video.max_response_bytes as u64,
            video.max_video_bytes as u64,
            video.max_prompt_chars as u64,
        ]
        .into_iter()
        .any(|value| !positive(value))
            || video.timeout_ms > MAX_TIMER
            || video.poll_interval_ms > MAX_TIMER
            || video
                .provider
                .iter()
                .chain(&video.model)
                .any(|value| trim(value).is_empty())
        {
            return Err(config_error());
        }
        Ok(Self {
            openai,
            google,
            video,
        })
    }
}

fn config_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "tool-media has invalid routing or admission settings",
    )
}
fn positive(value: u64) -> bool {
    value > 0 && value <= SAFE_INTEGER
}
fn trim(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'))
}
fn bare_model(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub(super) fn endpoint(base: &str) -> io::Result<reqwest::Url> {
    let url = reqwest::Url::parse(base).map_err(|_| config_error())?;
    let loopback = matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    );
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https" || url.scheme() == "http" && loopback)
    {
        return Err(config_error());
    }
    Ok(url)
}

pub(super) fn schemas(config: &Config, preparation: super::request_image::Config) -> Vec<Value> {
    let image_max = config.openai.max_images.min(
        attachments::limits(preparation)["maxImagesPerMessage"]
            .as_u64()
            .unwrap() as usize,
    );
    [
        ("gemini_web_retrieve", "Retrieve an existing Gemini Web image or video using the jobId from an earlier error. Displays saved media in chat and never sends a new generation prompt. Reconnect Gemini Web first if the account session expired.",
            json!({"jobId":{"type":"string","description":"Local jobId returned by the Gemini Web provider."},"kind":{"type":"string","enum":["image","video"],"description":"Media kind of the original task."}}),vec!["jobId","kind"]),
        ("image_generate", "Generate images with the configured image model and display them in chat. Uses the connected provider's quota or API billing. Do not retry a timeout automatically.",
            json!({"prompt":{"type":"string","description":IMAGE_PROMPT},"count":{"type":"integer","minimum":1,"maximum":image_max,"description":"Number of images; defaults to 1."},
                "size":{"type":"string","enum":["auto","1024x1024","1536x1024","1024x1536"]},"quality":{"type":"string","enum":["auto","low","medium","high"]},
                "format":{"type":"string","enum":["png","jpeg","webp"]},"background":{"type":"string","enum":["auto","opaque","transparent"]}}),vec!["prompt"]),
        ("image_generate_google", "Generate images with Google Gemini and display them in chat. Uses the connected provider's quota or API billing. Do not retry a timeout automatically.",
            json!({"prompt":{"type":"string","description":IMAGE_PROMPT}}),vec!["prompt"]),
        ("video_generate", "Generate a video with the configured video model and display it in chat. Uses the connected provider's quota or API billing. Do not retry a timeout automatically.",
            json!({"prompt":{"type":"string","description":VIDEO_PROMPT},"seconds":{"type":"integer","minimum":1,"maximum":15,"description":"Duration in seconds; omit unless the user requests it. Gemini Web uses its fixed default duration."},
                "size":{"type":"string","enum":["1280x720","720x1280"],"description":"Landscape or portrait video; omitted uses the provider default."},
                "reference_image_ids":{"type":"array","items":{"type":"string"},"description":"Image attachmentIds from earlier user uploads or image-generation results in this conversation. Required when animating an existing image. Use \"latest\" for the last image when an older result did not include its id. Currently supported by Gemini Web."}}),vec!["prompt"]),
    ].into_iter().map(|(name,description,properties,required)|json!({"name":name,"description":description,
        "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}})).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    OpenAiImage,
    GoogleImage,
    Video,
    RetrieveImage,
    RetrieveVideo,
}

pub(super) struct Operation {
    pub kind: Kind,
    pub body: Value,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub poll_interval_ms: u64,
    pub max_video_bytes: usize,
    pub max_images: usize,
    pub reference_image_ids: Option<Vec<String>>,
    pub job_id: Option<String>,
    standalone: Option<ImageConfig>,
    preparation: super::request_image::Config,
}

impl Operation {
    pub fn prepare(
        name: &str,
        arguments: &str,
        config: &Config,
        nested: bool,
        preparation: super::request_image::Config,
    ) -> Result<Self, String> {
        if !TOOLS.contains(&name) {
            return Err("Unknown tool".into());
        }
        if nested {
            return Err(format!(
                "{name} requires Native tool mode for chat presentation."
            ));
        }
        let args: Value =
            serde_json::from_str(arguments).map_err(|_| "Invalid media arguments.")?;
        let fields = args.as_object().ok_or("Invalid media arguments.")?;
        let allowed: &[&str] = match name {
            "image_generate" => &["prompt", "count", "size", "quality", "format", "background"],
            "image_generate_google" => &["prompt"],
            "video_generate" => &["prompt", "seconds", "size", "reference_image_ids"],
            _ => &["jobId", "kind"],
        };
        if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err("Invalid media arguments.".into());
        }
        let mut operation = Self {
            kind: Kind::Video,
            body: json!({}),
            provider: config.video.provider.clone(),
            model: config.video.model.clone(),
            timeout_ms: config.video.timeout_ms,
            max_response_bytes: config.video.max_response_bytes,
            poll_interval_ms: config.video.poll_interval_ms,
            max_video_bytes: config.video.max_video_bytes,
            max_images: config.google.max_images.min(
                attachments::limits(preparation)["maxImagesPerMessage"]
                    .as_u64()
                    .unwrap() as usize,
            ),
            reference_image_ids: None,
            job_id: None,
            standalone: None,
            preparation,
        };
        if name == "gemini_web_retrieve" {
            let id = args["jobId"]
                .as_str()
                .filter(|id| valid_job_id(id))
                .ok_or("Invalid Gemini Web jobId.")?;
            let image = match args["kind"].as_str() {
                Some("image") => true,
                Some("video") => false,
                _ => return Err("Invalid media arguments.".into()),
            };
            operation.kind = if image {
                Kind::RetrieveImage
            } else {
                Kind::RetrieveVideo
            };
            operation.body = json!({"jobId":id});
            operation.job_id = Some(id.to_owned());
            operation.provider = Some("gemini-web".into());
            operation.model = Some(format!(
                "gemini-web-{}",
                if image { "image" } else { "video" }
            ));
            if image {
                operation.max_response_bytes = config.google.max_response_bytes;
            }
            return Ok(operation);
        }
        let image = name != "video_generate";
        let image_config = if name == "image_generate" {
            &config.openai
        } else {
            &config.google
        };
        let max_prompt = if image {
            image_config.max_prompt_chars
        } else {
            config.video.max_prompt_chars
        };
        let prompt = args["prompt"]
            .as_str()
            .filter(|text| !trim(text).is_empty() && text.encode_utf16().count() <= max_prompt)
            .ok_or_else(|| {
                format!(
                    "{} prompt must contain 1–{max_prompt} characters.",
                    if image { "Image" } else { "Video" }
                )
            })?;
        if image {
            operation.kind = if name == "image_generate" {
                Kind::OpenAiImage
            } else {
                Kind::GoogleImage
            };
            operation.timeout_ms = image_config.timeout_ms;
            operation.max_response_bytes = image_config.max_response_bytes;
            operation.max_images = image_config.max_images.min(
                attachments::limits(preparation)["maxImagesPerMessage"]
                    .as_u64()
                    .unwrap() as usize,
            );
            operation.provider = image_config.provider.clone();
            operation.model = Some(image_config.model.clone());
            operation.standalone = Some(image_config.clone());
            if name == "image_generate" {
                let count = match args.get("count") {
                    None => 1,
                    Some(value) => value
                        .as_u64()
                        .filter(|n| *n >= 1 && *n <= operation.max_images as u64)
                        .ok_or("Invalid image count.")?,
                };
                let size = choice(
                    &args,
                    "size",
                    &["auto", "1024x1024", "1536x1024", "1024x1536"],
                    "auto",
                )?;
                let quality = choice(&args, "quality", &["auto", "low", "medium", "high"], "auto")?;
                let format = choice(&args, "format", &["png", "jpeg", "webp"], "png")?;
                let background = choice(
                    &args,
                    "background",
                    &["auto", "opaque", "transparent"],
                    "auto",
                )?;
                if format == "jpeg" && background == "transparent" {
                    return Err("Transparent backgrounds require PNG or WebP.".into());
                }
                operation.body = json!({"model":image_config.model,"prompt":prompt,"n":count,"size":size,"quality":quality,"output_format":format,"background":background});
            } else {
                operation.body = json!({"prompt":prompt,"n":1,"output_format":"png"});
            }
        } else {
            operation.body = json!({"prompt":prompt});
            if let Some(seconds) = args.get("seconds") {
                if !seconds
                    .as_u64()
                    .is_some_and(|value| (1..=15).contains(&value))
                {
                    return Err("Invalid video duration.".into());
                }
                operation.body["seconds"] = seconds.clone();
            }
            if args.get("size").is_some() {
                operation.body["size"] =
                    json!(choice(&args, "size", &["1280x720", "720x1280"], "")?);
            }
            if let Some(ids) = args.get("reference_image_ids") {
                let ids: Vec<String> = serde_json::from_value(ids.clone())
                    .map_err(|_| "Supply one to five distinct reference image ids.")?;
                if !(1..=5).contains(&ids.len())
                    || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
                {
                    return Err("Supply one to five distinct reference image ids.".into());
                }
                operation.reference_image_ids = Some(ids);
            }
        }
        Ok(operation)
    }
}

fn choice<'a>(
    args: &'a Value,
    key: &str,
    allowed: &[&str],
    default: &'a str,
) -> Result<&'a str, String> {
    match args.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_str()
            .filter(|text| allowed.contains(text))
            .ok_or_else(|| "Invalid media arguments.".into()),
    }
}

pub(super) fn valid_job_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

pub(super) struct Output {
    pub text: String,
    pub value: Value,
    pub meta: Value,
    pub objects: Objects,
    pub video: Option<attachments::PreparedVideo>,
}

impl Output {
    /// Describe late cancellation without exposing unpublished references or provider delivery data.
    pub fn abort_message(&self) -> String {
        match self.value["jobId"].as_str().filter(|id|valid_job_id(id)){
            Some(id)=>format!("Media operation aborted. jobId={id}. Use gemini_web_retrieve without sending the prompt again."),
            None=>"Media operation aborted.".into(),
        }
    }

    /// Publish a completely validated image batch; the caller must settle this disk operation before releasing its writer.
    pub fn publish(&mut self, profile: &Path) -> Result<(), String> {
        std::mem::take(&mut self.objects)
            .publish(profile)
            .map_err(|error| {
                storage_error(error.to_string(), self.value["jobId"].as_str(), false)
            })?;
        if let Some(video) = self.video.take() {
            video.publish().map_err(|error| {
                storage_error(error.to_string(), self.value["jobId"].as_str(), true)
            })?;
        }
        Ok(())
    }
}

fn storage_error(error: String, job: Option<&str>, video: bool) -> String {
    if let Some(id) = job.filter(|id| valid_job_id(id)) {
        if video {
            format!("Video storage failed. jobId={id}. Use gemini_web_retrieve to recover this job without sending the prompt again.")
        } else {
            format!("Image storage failed. jobId={id}. Use gemini_web_retrieve without sending the prompt again.")
        }
    } else {
        error
    }
}

/// Admit only completed inline provider images. Remote URLs, thought parts and incomplete candidates never become attachments.
pub(super) fn image_output(
    operation: &Operation,
    payload: &Value,
    provider: Option<&str>,
    model: &str,
    job_id: Option<&str>,
) -> Result<Output, String> {
    let recovery = operation.kind == Kind::RetrieveImage;
    let openai = operation.kind == Kind::OpenAiImage;
    let mut parts: Vec<(String, String)> = Vec::new();
    if let Some(data) = payload["data"].as_array().filter(|_| !recovery) {
        let mime = if openai {
            format!(
                "image/{}",
                operation.body["output_format"].as_str().unwrap_or("png")
            )
        } else {
            "image/png".into()
        };
        for image in data {
            parts.push((
                image["b64_json"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .ok_or("Image provider returned invalid inline images.")?
                    .to_owned(),
                mime.clone(),
            ));
        }
    } else if let Some(choices) = payload["choices"].as_array().filter(|_| !recovery) {
        if choices.len() != 1 || choices[0]["finish_reason"] != "stop" {
            return Err("Image provider did not return a complete image response.".into());
        }
        let images = choices[0]["message"]["images"]
            .as_array()
            .filter(|images| !images.is_empty())
            .ok_or("Image provider returned no inline images.")?;
        for image in images {
            let url = image["image_url"]["url"]
                .as_str()
                .ok_or("Image provider returned invalid inline images.")?;
            let (mime, data) = url
                .strip_prefix("data:")
                .and_then(|value| value.split_once(";base64,"))
                .filter(|(mime, data)| {
                    ["image/png", "image/jpeg", "image/webp"].contains(mime) && !data.is_empty()
                })
                .ok_or("Image provider returned invalid inline images.")?;
            parts.push((data.to_owned(), mime.to_owned()));
        }
    } else {
        let payload = payload
            .get("response")
            .filter(|_| !recovery)
            .unwrap_or(payload);
        let candidates=payload["candidates"].as_array().filter(|rows|rows.len()==1).ok_or("Google did not return a complete image response. Check the prompt and model access before retrying.")?;
        let candidate = &candidates[0];
        if candidate["finishReason"] != "STOP" {
            return Err("Google did not return a complete image response. Check the prompt and model access before retrying.".into());
        }
        let images = candidate["content"]["parts"]
            .as_array()
            .ok_or("Image provider returned no inline images.")?;
        if recovery && images.len() != 1 {
            return Err("Gemini Web returned invalid saved image data.".into());
        }
        for part in images {
            if !part.is_object()
                || !recovery && part.get("thought").is_some_and(|value| !value.is_boolean())
            {
                return Err("Image provider returned invalid inline images.".into());
            }
            if let Some(inline) = part.get("inlineData") {
                let data = inline["data"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .ok_or("Image provider returned invalid inline images.")?;
                let mime = inline["mimeType"]
                    .as_str()
                    .filter(|mime| ["image/png", "image/jpeg", "image/webp"].contains(mime))
                    .ok_or("Image provider returned invalid inline images.")?;
                if recovery || part["thought"] != true {
                    parts.push((data.to_owned(), mime.to_owned()));
                }
            } else if recovery {
                return Err("Gemini Web returned invalid saved image data.".into());
            }
        }
    }
    if openai {
        if parts.len() as u64 != operation.body["n"].as_u64().unwrap() {
            return Err("Image provider returned an unexpected image count.".into());
        }
    } else if parts.is_empty() || parts.len() > operation.max_images {
        return Err(format!(
            "Google must return 1–{} final images.",
            operation.max_images
        ));
    }
    let prepared = Prepared::with_config(
        parts
            .into_iter()
            .enumerate()
            .map(|(index, (data, mime))| {
                let media_type = serde_json::from_value(json!(mime)).expect("admitted image MIME");
                PromptPart::Image {
                    media_type,
                    data,
                    name: Some(format!(
                        "generated-{}.{}",
                        index + 1,
                        mime.strip_prefix("image/").unwrap()
                    )),
                }
            })
            .collect(),
        operation.preparation,
    )
    .map_err(|error| storage_error(error.to_string(), job_id, false))?;
    let images: Vec<Value> = prepared
        .content
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["attachment"].clone())
        .collect();
    let mut value = json!({"model":model,"images":images});
    if let Some(provider) = provider {
        value["provider"] = json!(provider);
    }
    if let Some(job) = job_id.filter(|id| valid_job_id(id)) {
        value["jobId"] = json!(job);
    }
    let summary:Vec<_>=images.iter().map(|image|json!({"attachmentId":image["attachmentId"],"mediaType":image["mediaType"],"width":image["width"],"height":image["height"]})).collect();
    // The canonical summary uses this field order independently of JSON map ordering.
    let summary = summary
        .iter()
        .map(|image| {
            format!(
                "{{\"attachmentId\":{},\"mediaType\":{},\"width\":{},\"height\":{}}}",
                image["attachmentId"], image["mediaType"], image["width"], image["height"]
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let text = if recovery {
        let id = operation.job_id.as_deref().expect("validated recovery job");
        value["kind"] = json!("image");
        value["videos"] = json!([]);
        format!("Retrieved Gemini Web image. jobId={id}.\nImage attachments: [{summary}]")
    } else {
        format!(
            "Generated {} image(s) with {} ({model}).\nImage attachments: [{summary}]",
            images.len(),
            provider.unwrap_or(if openai { "OpenAI" } else { "Google" })
        )
    };
    let mut meta = value.clone();
    meta["kind"] = json!("tool-images");
    meta.as_object_mut().unwrap().remove("videos");
    Ok(Output {
        text,
        value,
        meta,
        objects: prepared.objects,
        video: None,
    })
}

impl Operation {
    /// Bound provider work cooperatively and settle staging before returning cancellation or timeout.
    pub async fn run(
        self,
        runtime: &Runtime,
        credentials: &CredentialSnapshot<'_>,
        profile: &Path,
        visible_events: &[Value],
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, String> {
        if canceled(cancel) {
            return Err("Media operation aborted.".into());
        }
        let deadline = tokio::time::Instant::now()
            .checked_add(std::time::Duration::from_millis(self.timeout_ms))
            .ok_or("Media timeout is outside the supported timer range.")?;
        let (stop, local) = watch::channel(false);
        let mut upstream = cancel.clone();
        let work = self.run_inner(runtime, credentials, profile, visible_events, local);
        tokio::pin!(work);
        tokio::select! {
            biased;
            _=async{let _=upstream.wait_for(|value|*value).await;}=>{stop.send_replace(true);stopped(work.await,"Media operation aborted.")},
            _=tokio::time::sleep_until(deadline)=>{stop.send_replace(true);stopped(work.await,"Media operation timed out. Do not retry generation automatically.")},
            value=&mut work=>value,
        }
    }

    async fn run_inner(
        mut self,
        runtime: &Runtime,
        credentials: &CredentialSnapshot<'_>,
        profile: &Path,
        visible_events: &[Value],
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Output, String> {
        if let Some(ids) = self.reference_image_ids.take() {
            let references = reference_images(visible_events, &ids)?;
            let profile = profile.to_owned();
            let values = tokio::task::spawn_blocking(move || {
                references
                    .into_iter()
                    .map(|reference| {
                        let data = attachments::Reference::from_value(&reference)
                            .and_then(|reference| reference.base64(&profile))
                            .map_err(|_| {
                                "Reference image could not be read from this conversation."
                                    .to_owned()
                            })?;
                        Ok(json!({"data":data,"mimeType":reference["mediaType"]}))
                    })
                    .collect::<Result<Vec<Value>, String>>()
            })
            .await
            .map_err(|_| "Reference image reader did not complete.")??;
            if canceled(&cancel) {
                return Err("Media operation aborted.".into());
            }
            self.body["referenceImages"] = json!(values);
        }
        let image = matches!(
            self.kind,
            Kind::OpenAiImage | Kind::GoogleImage | Kind::RetrieveImage
        );
        let use_provider = self
            .standalone
            .as_ref()
            .is_none_or(|config| config.use_provider_models);
        let generated = if use_provider {
            runtime
                .generate(
                    GenerationRequest {
                        endpoint: if image {
                            Endpoint::Images
                        } else {
                            Endpoint::Videos
                        },
                        body: self.body.clone(),
                        provider: self.provider.clone(),
                        model: self.model.clone(),
                        max_response_bytes: self.max_response_bytes,
                        poll_interval_ms: self.poll_interval_ms,
                    },
                    &mut cancel,
                )
                .await?
        } else {
            None
        };
        let (response, provider, model) = if let Some(generated) = generated {
            (
                generated.response,
                Some(generated.provider),
                generated.model,
            )
        } else if let Some(config) = &self.standalone {
            if let Some(provider) = &self.provider {
                return Err(format!(
                    "Provider {provider} has no configured image generation models."
                ));
            }
            let key = credentials.key(&config.api_key_env).ok_or_else(|| {
                format!(
                    "Configure {} or an image model{} before generating images.",
                    config.api_key_env,
                    if self.kind == Kind::OpenAiImage {
                        " with credentials on the Models page"
                    } else {
                        " on the Models page"
                    }
                )
            })?;
            let (response, model) = self.standalone_request(config, key, &mut cancel).await?;
            (response, None, model)
        } else {
            return Err(if matches!(self.kind,Kind::RetrieveImage|Kind::RetrieveVideo){"Apply Gemini Web in Account sign-in before retrieving media."}else{"Configure a video model and its credentials on the Models page before generating videos."}.into());
        };
        if canceled(&cancel) {
            return Err("Media operation aborted.".into());
        }
        let job = self.job_id.clone().or_else(|| {
            response
                .headers()
                .get("x-hydra-job-id")
                .and_then(|value| value.to_str().ok())
                .filter(|id| valid_job_id(id))
                .map(str::to_owned)
        });
        if image {
            let payload = read_json(
                response,
                self.max_response_bytes,
                &mut cancel,
                if self.kind == Kind::OpenAiImage {
                    "OpenAI"
                } else if self.kind == Kind::RetrieveImage {
                    "Gemini Web"
                } else {
                    "Google"
                },
            )
            .await?;
            let output = tokio::task::spawn_blocking(move || {
                image_output(&self, &payload, provider.as_deref(), &model, job.as_deref())
            })
            .await
            .map_err(|_| "Image admission did not complete.")??;
            if canceled(&cancel) {
                return Err("Media operation aborted.".into());
            }
            Ok(output)
        } else {
            let video = attachments::PreparedVideo::receive(
                profile,
                response,
                self.max_video_bytes,
                &cancel,
            )
            .await
            .map_err(|error| storage_error(error.to_string(), job.as_deref(), true))?;
            if canceled(&cancel) {
                return Err("Media operation aborted.".into());
            }
            let provider = provider.ok_or("Video provider did not return its route.")?;
            let mut value = json!({"provider":provider,"model":model,"videos":[video.reference()]});
            if let Some(id) = job {
                value["jobId"] = json!(id);
            }
            let recovery = self.kind == Kind::RetrieveVideo;
            let text = if recovery {
                value["kind"] = json!("video");
                value["images"] = json!([]);
                format!(
                    "Retrieved Gemini Web video. jobId={}.",
                    self.job_id.as_deref().expect("validated job")
                )
            } else {
                format!("Generated video with {provider} ({model}).")
            };
            let mut meta = value.clone();
            meta["kind"] = json!("tool-videos");
            meta.as_object_mut().unwrap().remove("images");
            Ok(Output {
                text,
                value,
                meta,
                objects: Objects::default(),
                video: Some(video),
            })
        }
    }

    async fn standalone_request(
        &self,
        config: &ImageConfig,
        key: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(reqwest::Response, String), String> {
        let google = self.kind == Kind::GoogleImage;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "Image transport could not be initialized.")?;
        let endpoint = format!(
            "{}{}",
            config.base_url.trim_end_matches('/'),
            if google {
                format!("/models/{}:generateContent", config.model)
            } else {
                "/images/generations".into()
            }
        );
        let mut models = vec![config.model.clone()];
        if !google {
            for model in &config.fallback_models {
                if !models.contains(model) {
                    models.push(model.clone());
                }
            }
        }
        for (index, model) in models.iter().enumerate() {
            if canceled(cancel) {
                return Err("Media operation aborted.".into());
            }
            let body = if google {
                json!({"contents":[{"role":"user","parts":[{"text":self.body["prompt"]}]}],"generationConfig":{"responseModalities":["IMAGE"]}})
            } else {
                let mut body = self.body.clone();
                body["model"] = json!(model);
                body
            };
            let request = client
                .post(&endpoint)
                .header("content-type", "application/json")
                .header(
                    if google {
                        "x-goog-api-key"
                    } else {
                        "authorization"
                    },
                    if google {
                        key.to_owned()
                    } else {
                        format!("Bearer {key}")
                    },
                )
                .json(&body);
            let response = tokio::select! {biased;_=async{let _=cancel.wait_for(|value|*value).await;}=>return Err("Media operation aborted.".into()),response=request.send()=>response.map_err(|_|"Image request failed before a response. Do not retry generation automatically.")?};
            if response.status().is_success() {
                return Ok((response, model.clone()));
            }
            let status = response.status().as_u16();
            if !google && [401, 404, 429].contains(&status) && index + 1 < models.len() {
                drop(response);
                continue;
            }
            return Err(format!("{} image request failed (HTTP {status}). Check credentials, model access, and account limits before retrying.",if google{"Google"}else{"OpenAI"}));
        }
        unreachable!("standalone config has a model")
    }
}

fn canceled(cancel: &watch::Receiver<bool>) -> bool {
    *cancel.borrow() || cancel.has_changed().is_err()
}

fn stopped(result: Result<Output, String>, message: &str) -> Result<Output, String> {
    if let Err(error) = result {
        if error
            .split("jobId=")
            .skip(1)
            .any(|suffix| suffix.get(..36).is_some_and(valid_job_id))
        {
            return Err(error);
        }
    }
    Err(message.into())
}

async fn read_json(
    mut response: reqwest::Response,
    max_bytes: usize,
    cancel: &mut watch::Receiver<bool>,
    provider: &str,
) -> Result<Value, String> {
    if !response.status().is_success() {
        return Err(format!("{provider} image request failed (HTTP {}). Check credentials, model access, and account limits before retrying.",response.status().as_u16()));
    }
    let mut data = Vec::new();
    loop {
        if canceled(cancel) {
            return Err("Media operation aborted.".into());
        }
        let chunk = tokio::select! {biased;_=async{let _=cancel.wait_for(|value|*value).await;}=>return Err("Media operation aborted.".into()),chunk=response.chunk()=>chunk.map_err(|_|"Image response could not be read. Do not retry generation automatically.")?};
        let Some(chunk) = chunk else {
            break;
        };
        if chunk.len() > max_bytes.saturating_sub(data.len()) {
            return Err(format!(
                "{provider} image response exceeds maxResponseBytes."
            ));
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| "Image provider returned invalid image data.".into())
}

fn reference_images(events: &[Value], ids: &[String]) -> Result<Vec<Value>, String> {
    let mut references = Vec::new();
    for event in events {
        let data = &event["data"];
        if event["type"] == "user/message" {
            if let Some(parts) = data["content"].as_array() {
                references.extend(
                    parts
                        .iter()
                        .filter(|part| part["type"] == "image")
                        .map(|part| part["attachment"].clone()),
                );
            }
        } else if event["type"] == "tool/result" {
            if data["meta"]["kind"] == "tool-images" {
                if let Some(images) = data["meta"]["images"].as_array() {
                    references.extend(images.iter().cloned());
                }
            }
            if let Some(parts) = data["message"]["content"][0]["content"].as_array() {
                references.extend(
                    parts
                        .iter()
                        .filter(|part| part["type"] == "image")
                        .map(|part| part["attachment"].clone()),
                );
            }
        }
    }
    ids.iter().map(|id|{
        let reference=if id=="latest"{references.last()}else{references.iter().find(|reference|reference["attachmentId"]==*id)};
        reference.cloned().ok_or_else(||"Reference image is absent from this conversation. Upload it or use an image attachmentId from an earlier result.".into())
    }).collect()
}

pub(super) fn call_view(name: &str, args: &Value) -> Option<Value> {
    let (kind, title, prompt) = match name {
        "image_generate" | "image_generate_google" => {
            ("image", "Generate image", args["prompt"].clone())
        }
        "video_generate" => ("video", "Generate video", args["prompt"].clone()),
        "gemini_web_retrieve" => (
            args["kind"].as_str()?,
            "Retrieve Gemini Web media",
            json!(format!("Job {}", args["jobId"].as_str()?)),
        ),
        _ => return None,
    };
    let mut value = json!({"card":"media","kind":kind,"title":title,"prompt":prompt});
    let ratio = match (name, args["size"].as_str()) {
        ("image_generate", Some("1024x1024")) => Some(1.0),
        ("image_generate", Some("1536x1024")) => Some(1.5),
        ("image_generate", Some("1024x1536")) => Some(2.0 / 3.0),
        ("video_generate", Some("1280x720")) => Some(16.0 / 9.0),
        ("video_generate", Some("720x1280")) => Some(9.0 / 16.0),
        _ => None,
    };
    if let Some(ratio) = ratio {
        value["aspectRatio"] = json!(ratio);
    }
    Some(value)
}

pub(super) fn result_view(name: &str, args: &Value, meta: &Value) -> Option<Value> {
    let image = meta["kind"] == "tool-images";
    if !image && meta["kind"] != "tool-videos" {
        return None;
    }
    let kind = if image { "image" } else { "video" };
    let title = match name {
        "image_generate" | "image_generate_google" => "Generated image",
        "video_generate" => "Generated video",
        "gemini_web_retrieve" => "Retrieved Gemini Web media",
        _ => return None,
    };
    if name == "gemini_web_retrieve" && args["kind"] != kind {
        return None;
    }
    let references = meta[if image { "images" } else { "videos" }].as_array()?;
    let mut value = json!({"card":"media","kind":kind,"title":title,"content":references.iter().map(|reference|json!({"type":kind,"attachment":reference})).collect::<Vec<_>>()});
    for key in ["provider", "model"] {
        if let Some(text) = meta[key].as_str() {
            value[key] = json!(text);
        }
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PNG:&str="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    fn config() -> Config {
        Config::parse(&json!({})).unwrap()
    }
    fn operation(name: &str, args: Value) -> Operation {
        Operation::prepare(
            name,
            &args.to_string(),
            &config(),
            false,
            Default::default(),
        )
        .unwrap()
    }

    #[test]
    fn configured_image_admission_and_normalization_apply_to_generated_outputs() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let preparation = super::super::request_image::Config {
            max_images_per_message: 1,
            normalized_image_max_pixels: 2,
            normalized_image_max_dimension: 2,
            ..Default::default()
        };
        let schemas = schemas(&config(), preparation);
        let schema = schemas
            .iter()
            .find(|schema| schema["name"] == "image_generate")
            .unwrap();
        assert_eq!(schema["parameters"]["properties"]["count"]["maximum"], 1);
        assert!(Operation::prepare(
            "image_generate",
            &json!({"prompt":"p","count":2}).to_string(),
            &config(),
            false,
            preparation
        )
        .is_err());
        let operation = Operation::prepare(
            "image_generate",
            &json!({"prompt":"p"}).to_string(),
            &config(),
            false,
            preparation,
        )
        .unwrap();
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            8,
            image::Rgba([20, 40, 60, 255]),
        ));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let payload = json!({"data":[{"b64_json":STANDARD.encode(bytes.into_inner())}]});
        let mut output = image_output(&operation, &payload, None, "model", None).unwrap();
        let reference = output.value["images"][0].clone();
        assert!(reference["width"].as_u64().unwrap() * reference["height"].as_u64().unwrap() <= 2);
        assert_eq!(reference["name"], "generated-1.png");
        let profile = tempfile::tempdir().unwrap();
        output.publish(profile.path()).unwrap();
        let stored = attachments::Reference::from_value(&reference)
            .unwrap()
            .read_verified(profile.path())
            .unwrap();
        assert!(stored.width <= 2 && stored.height <= 2);
    }

    #[test]
    fn media_defaults_and_schemas_preserve_all_four_native_consumers() {
        let config = config();
        assert_eq!(config.openai.timeout_ms, 180000);
        assert_eq!(config.google.max_response_bytes, 33554432);
        assert_eq!(config.video.max_video_bytes, 104857600);
        assert_eq!(config.video.poll_interval_ms, 10000);
        let schemas = schemas(&config, Default::default());
        assert_eq!(
            schemas
                .iter()
                .map(|schema| schema["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            TOOLS
        );
        assert_eq!(
            schemas[1]["parameters"]["properties"]["count"]["maximum"],
            4
        );
        assert_eq!(schemas[3]["parameters"]["required"], json!(["prompt"]));
        assert_eq!(
            schemas[0]["parameters"]["required"],
            json!(["jobId", "kind"])
        );
    }

    #[test]
    fn invalid_media_settings_fail_before_request_preparation() {
        for value in [
            json!({"unknown":{}}),
            json!({"openai":{"timeoutMs":0}}),
            json!({"google":{"maxImages":0}}),
            json!({"openai":{"maxImages":11}}),
            json!({"openai":{"baseURL":"http://example.test"}}),
            json!({"google":{"model":"models/not-bare"}}),
            json!({"video":{"pollIntervalMs":2147483648u64}}),
            json!({"openai":{"apiKeyEnv":"not a ref"}}),
            json!({"openai":{"fallbackModels":[""]}}),
            json!({"google":{"fallbackModels":[]}}),
            json!({"video":{"provider":" "}}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        assert!(Config::parse(
            &json!({"google":{"baseURL":"http://[::1]:1234/v1"},"video":{"maxPromptChars":1}})
        )
        .is_ok());
    }

    #[test]
    fn exact_prompts_defaults_and_native_only_refusal_precede_any_provider_call() {
        let args = json!({"prompt":"  Exactly “Xin chào”  "});
        let operation = operation("image_generate", args.clone());
        assert_eq!(
            operation.body,
            json!({"model":"gpt-image-1.5","prompt":"  Exactly “Xin chào”  ","n":1,"size":"auto","quality":"auto","output_format":"png","background":"auto"})
        );
        for name in TOOLS {
            assert_eq!(
                Operation::prepare(name, "{}", &config(), true, Default::default())
                    .err()
                    .unwrap(),
                format!("{name} requires Native tool mode for chat presentation.")
            );
        }
        assert_eq!(
            Operation::prepare(
                "image_generate",
                &json!({"prompt":"p","format":"jpeg","background":"transparent"}).to_string(),
                &config(),
                false,
                Default::default()
            )
            .err()
            .unwrap(),
            "Transparent backgrounds require PNG or WebP."
        );
        let config = Config::parse(&json!({"google":{"maxPromptChars":2}})).unwrap();
        assert!(Operation::prepare(
            "image_generate_google",
            &json!({"prompt":"😀"}).to_string(),
            &config,
            false,
            Default::default()
        )
        .is_ok());
        assert!(Operation::prepare(
            "image_generate_google",
            &json!({"prompt":"😀x"}).to_string(),
            &config,
            false,
            Default::default()
        )
        .is_err());
    }

    #[test]
    fn ecmascript_blank_prompt_is_refused_without_rewriting_authored_prompt_bytes() {
        assert!(Operation::prepare(
            "image_generate",
            &json!({"prompt":"\u{feff}"}).to_string(),
            &config(),
            false,
            Default::default()
        )
        .is_err());
        let prompt = "\u{feff}  Exact quoted text  \u{feff}";
        assert_eq!(
            operation("image_generate", json!({"prompt":prompt})).body["prompt"],
            prompt
        );
    }

    #[test]
    fn ecmascript_nonblank_next_line_character_is_preserved_for_both_image_and_video() {
        let prompt = "\u{0085}";
        for name in ["image_generate", "image_generate_google", "video_generate"] {
            assert_eq!(
                operation(name, json!({"prompt":prompt})).body["prompt"],
                prompt
            );
        }
    }

    #[test]
    fn completed_images_preserve_order_names_and_text_only_acknowledgement() {
        let operation = operation("image_generate", json!({"prompt":"p","count":2}));
        let output = image_output(
            &operation,
            &json!({"data":[{"b64_json":PNG},{"b64_json":PNG}]}),
            Some("saved"),
            "chosen",
            None,
        )
        .unwrap();
        assert_eq!(output.value["images"].as_array().unwrap().len(), 2);
        assert_eq!(output.value["images"][0]["name"], "generated-1.png");
        assert_eq!(output.value["images"][1]["name"], "generated-2.png");
        assert_eq!(output.meta["kind"], "tool-images");
        assert!(!output.text.contains(PNG));
        assert!(output.text.starts_with("Generated 2 image(s) with saved (chosen).\nImage attachments: [{\"attachmentId\":\"sha256:"));
        assert!(!output.objects.is_empty());
        assert!(output.video.is_none());
    }

    #[test]
    fn incomplete_remote_thought_and_invalid_batches_are_not_admitted() {
        let operation = operation("image_generate_google", json!({"prompt":"p"}));
        for payload in [
            json!({"candidates":[{"finishReason":"SAFETY","content":{"parts":[{"inlineData":{"mimeType":"image/png","data":PNG}}]}}]}),
            json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"thought":true,"inlineData":{"mimeType":"image/png","data":PNG}}]}}]}),
            json!({"data":[{"url":"https://example.test/private.png"}]}),
            json!({"choices":[{"finish_reason":"stop","message":{"images":[{"image_url":{"url":"https://example.test/private.png"}}]}}]}),
            json!({"data":[{"b64_json":PNG},{"b64_json":"invalid"}]}),
        ] {
            assert!(
                image_output(&operation, &payload, None, "model", None).is_err(),
                "{payload}"
            );
        }
        let output=image_output(&operation,&json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"thought":true,"inlineData":{"mimeType":"image/png","data":"invalid"}},{"text":"untrusted"},{"inlineData":{"mimeType":"image/png","data":PNG}}]}}]}),None,"google",None).unwrap();
        assert_eq!(output.value["images"].as_array().unwrap().len(), 1);
        assert!(!output.text.contains("untrusted"));
    }

    #[test]
    fn references_are_selected_from_active_conversation_images_in_canonical_order() {
        let events = vec![
            json!({"type":"user/message","data":{"content":[{"type":"image","attachment":{"attachmentId":"old"}}]}}),
            json!({"type":"tool/result","data":{"meta":{"kind":"tool-images","images":[{"attachmentId":"generated"}]},"message":{"content":[{"type":"tool-result","content":[{"type":"image","attachment":{"attachmentId":"native"}}]}]}}}),
        ];
        assert_eq!(
            reference_images(&events, &["latest".into(), "old".into()]).unwrap(),
            vec![
                json!({"attachmentId":"native"}),
                json!({"attachmentId":"old"})
            ]
        );
        assert!(reference_images(&events, &["foreign".into()]).is_err());
        assert!(Operation::prepare(
            "video_generate",
            &json!({"prompt":"p","reference_image_ids":["same","same"]}).to_string(),
            &config(),
            false,
            Default::default()
        )
        .is_err());
    }

    #[test]
    fn malformed_parts_are_refused_even_when_a_later_final_image_is_valid() {
        let operation = operation("image_generate_google", json!({"prompt":"p"}));
        for invalid in [
            json!(null),
            json!("text"),
            json!({"thought":"true"}),
            json!({"thought":true,"inlineData":{"mimeType":"image/avif","data":"unused"}}),
            json!({"thought":true,"inlineData":{"mimeType":"image/png","data":4}}),
        ] {
            let payload = json!({"candidates":[{"finishReason":"STOP","content":{"parts":[invalid,{"inlineData":{"mimeType":"image/png","data":PNG}}]}}]});
            assert!(
                image_output(&operation, &payload, None, "google", None).is_err(),
                "{payload}"
            );
        }
    }

    #[test]
    fn saved_recovery_retains_safe_job_correlation_without_resubmitting_a_prompt() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        let operation = operation("gemini_web_retrieve", json!({"jobId":id,"kind":"image"}));
        assert_eq!(operation.body, json!({"jobId":id}));
        let output=image_output(&operation,&json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"inlineData":{"mimeType":"image/png","data":PNG}}]}}]}),Some("gemini-web"),"gemini-web-image",Some(id)).unwrap();
        assert_eq!(output.value["kind"], "image");
        assert_eq!(output.meta["kind"], "tool-images");
        assert_eq!(output.meta["jobId"], id);
        assert_eq!(output.abort_message(),format!("Media operation aborted. jobId={id}. Use gemini_web_retrieve without sending the prompt again."));
        assert!(output.text.starts_with(&format!(
            "Retrieved Gemini Web image. jobId={id}.\nImage attachments: "
        )));
        let recovery = storage_error("raw".into(), Some(id), false);
        assert_eq!(
            stopped(Err(recovery.clone()), "aborted").err().unwrap(),
            recovery
        );
        assert!(Operation::prepare(
            "gemini_web_retrieve",
            &json!({"jobId":"../private","kind":"image"}).to_string(),
            &config(),
            false,
            Default::default()
        )
        .is_err());
    }
}
