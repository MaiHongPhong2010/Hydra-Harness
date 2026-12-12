//! Account-owned Gemini Web media HTTP operations and recoverable private task checkpoints.

use base64::{engine::general_purpose::STANDARD, Engine};
use cap_std::fs::Dir;
use reqwest::{header, Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Condvar, Mutex, OnceLock},
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::sync::watch;

use super::{credentials::Credentials, documents};
use hydra_desktop_rust::files::WorkspaceFiles;

const KEY: &str = "llm-account-auth/gemini-web";
const RPC_BYTES: usize = 16 * 1024 * 1024;
const GENERATE: &str = "_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate";
const BATCH: &str = "_/BardChatUi/data/batchexecute";

pub(super) struct Model {
    pub id: String,
    pub endpoints: Vec<String>,
}

pub(super) fn provider_models(spec: &Value) -> Result<Vec<Model>, &'static str> {
    validate_provider(spec)?;
    let mut ids = spec["models"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            row["id"]
                .as_str()
                .expect("validated Gemini Web alias")
                .to_owned()
        })
        .collect::<Vec<_>>();
    if ids.is_empty() {
        ids = vec!["gemini-web-image".into(), "gemini-web-video".into()];
    }
    Ok(ids
        .into_iter()
        .map(|id| Model {
            endpoints: vec![if id.ends_with("image") {
                "images/generations"
            } else {
                "videos"
            }
            .into()],
            id,
        })
        .collect())
}

pub(super) fn settings_defaults() -> Value {
    json!({"browser":"msedge","loginTimeoutMs":900_000,"requestTimeoutMs":900_000,"pollIntervalMs":10_000})
}

pub(super) fn settings_schema() -> Value {
    let text = json!({"type":"string"});
    let timer = json!({"type":"number","min":1,"max":2_147_483_647u64,"step":1});
    json!({"type":"object","dict":{"browser":{"type":"union","list":[{"type":"const","value":"msedge"},{"type":"const","value":"chrome"}]},
        "hydraHome":text,"loginTimeoutMs":timer,"requestTimeoutMs":timer,"pollIntervalMs":timer,"endpoint":text,"uploadEndpoint":text}})
}

pub(super) fn validate_settings(raw: &Value) -> io::Result<()> {
    let fields = raw
        .as_object()
        .ok_or_else(|| documents::invalid("Invalid Gemini Web configuration."))?;
    if fields.keys().any(|key| {
        !matches!(
            key.as_str(),
            "browser"
                | "hydraHome"
                | "loginTimeoutMs"
                | "requestTimeoutMs"
                | "pollIntervalMs"
                | "endpoint"
                | "uploadEndpoint"
        )
    }) {
        return Err(documents::invalid(
            "Unknown Gemini Web configuration field.",
        ));
    }
    for key in ["loginTimeoutMs", "requestTimeoutMs", "pollIntervalMs"] {
        if raw
            .get(key)
            .is_some_and(|value| value.as_u64().is_none_or(|n| n == 0 || n > 2_147_483_647))
        {
            return Err(documents::invalid("Invalid Gemini Web timer interval."));
        }
    }
    if raw
        .get("browser")
        .is_some_and(|value| !matches!(value.as_str(), Some("msedge" | "chrome")))
        || raw.get("hydraHome").is_some_and(|value| {
            !value
                .as_str()
                .is_some_and(|path| Path::new(path).is_absolute())
        })
    {
        return Err(documents::invalid("Invalid Gemini Web browser or profile."));
    }
    endpoint(raw.get("endpoint"), "https://gemini.google.com/")?;
    endpoint(
        raw.get("uploadEndpoint"),
        "https://push.clients6.google.com/",
    )?;
    Ok(())
}

pub(super) fn validate_provider(raw: &Value) -> Result<(), &'static str> {
    let fields = raw
        .as_object()
        .ok_or("Invalid Gemini Web provider profile.")?;
    if fields.keys().any(|key| key != "models") {
        return Err("Gemini Web supports only its media model catalog override.");
    }
    let mut ids = HashSet::new();
    if let Some(models) = raw.get("models") {
        for model in models.as_array().ok_or("Invalid Gemini Web models.")? {
            let row = model.as_object().ok_or("Invalid Gemini Web model.")?;
            if row.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "id" | "name" | "inputModalities" | "endpoints"
                )
            }) {
                return Err("Unsupported Gemini Web model metadata.");
            }
            let id = model["id"]
                .as_str()
                .filter(|id| matches!(*id, "gemini-web-image" | "gemini-web-video"))
                .ok_or("Gemini Web supports only its image and video aliases.")?;
            if !ids.insert(id) || model.get("name").is_some_and(|value| !value.is_string()) {
                return Err("Invalid Gemini Web model metadata.");
            }
            let endpoint = if id.ends_with("image") {
                "images/generations"
            } else {
                "videos"
            };
            if model.get("endpoints").is_some_and(|value| {
                value
                    .as_array()
                    .is_none_or(|items| items.iter().any(|item| item.as_str() != Some(endpoint)))
            }) || model.get("inputModalities").is_some_and(|value| {
                value.as_array().is_none_or(|items| {
                    items
                        .iter()
                        .any(|item| !matches!(item.as_str(), Some("text" | "image")))
                })
            }) {
                return Err("Invalid Gemini Web media endpoint or input metadata.");
            }
        }
    }
    Ok(())
}

/// Check only the explicit imported jar; account identity and cookie values never enter diagnostics.
pub(super) async fn verify_cookies(
    config: &Value,
    mut jar: Value,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Value, String> {
    let raw = &config["geminiWeb"];
    let base = endpoint(raw.get("endpoint"), "https://gemini.google.com/")
        .map_err(|_| error("session", "INVALID_CONFIGURATION"))?;
    let timeout = raw["loginTimeoutMs"].as_u64().unwrap_or(900_000);
    if timeout == 0 || timeout > 2_147_483_647 {
        return Err(error("session", "INVALID_CONFIGURATION"));
    }
    let operation = async {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| error("http", "TRANSPORT_ERROR"))?;
        let url = base.join("app").unwrap();
        let cookie = cookie_header(&mut jar, &url)?;
        let mut request = client.get(url.clone()).header("accept", "text/html");
        if !cookie.is_empty() {
            request = request.header(header::COOKIE, cookie);
        }
        let response = tokio::select! { biased; _ = cancelled(cancel) => return Err(error("request", "ABORTED")),
        response = request.send() => response.map_err(|_|error("http","TRANSPORT_ERROR"))? };
        if response.status() != 200 {
            return Err(error("bootstrap", "RECONNECT_REQUIRED"));
        }
        for value in response.headers().get_all(header::SET_COOKIE) {
            set_cookie(
                &mut jar,
                &url,
                value
                    .to_str()
                    .map_err(|_| error("session", "INVALID_SET_COOKIE"))?,
            )?;
        }
        let bytes = read_bytes(response, RPC_BYTES, cancel).await?;
        let text =
            std::str::from_utf8(&bytes).map_err(|_| error("bootstrap", "INVALID_METADATA"))?;
        for key in ["SNlM0e", "cfb2h", "FdrFJe"] {
            html_field(text, key)?;
        }
        let email = html_field(text, "oPEP7c")?;
        if email.len() > 320
            || email.chars().any(char::is_whitespace)
            || !email
                .split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
        {
            return Err(error("bootstrap", "RECONNECT_REQUIRED"));
        }
        let account = Sha256::digest(email.to_lowercase().as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        Ok(
            json!({"version":1,"revision":uuid::Uuid::new_v4().to_string(),"accountId":account,"label":email,"jar":jar}),
        )
    };
    tokio::time::timeout(Duration::from_millis(timeout), operation)
        .await
        .map_err(|_| error("request", "TIMEOUT"))?
}

pub(super) struct Runtime {
    profile: PathBuf,
    credentials: Arc<Credentials>,
    client: Client,
    base: Url,
    upload: Url,
    timeout_ms: u64,
    poll_ms: u64,
    models: Vec<String>,
}

impl Runtime {
    pub fn resolve(
        profile: &Path,
        config: &Value,
        credentials: Arc<Credentials>,
        _client: &Client,
    ) -> io::Result<Option<Self>> {
        let Some(provider) = config.pointer("/providers/gemini-web") else {
            return Ok(None);
        };
        validate_provider(provider).map_err(documents::invalid)?;
        let raw = config
            .get("geminiWeb")
            .cloned()
            .unwrap_or_else(|| json!({}));
        validate_settings(&raw)?;
        if raw
            .get("hydraHome")
            .is_some_and(|value| value.as_str().map(Path::new) != Some(profile))
        {
            return Err(documents::invalid(
                "Gemini Web uses the selected native profile.",
            ));
        }
        let base = endpoint(raw.get("endpoint"), "https://gemini.google.com/")?;
        let upload = endpoint(
            raw.get("uploadEndpoint"),
            "https://push.clients6.google.com/",
        )?
        .join("upload/")
        .unwrap();
        let mut models: Vec<String> = provider["models"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                row["id"]
                    .as_str()
                    .expect("validated Gemini Web alias")
                    .to_owned()
            })
            .collect();
        if models.is_empty() {
            models = vec!["gemini-web-image".into(), "gemini-web-video".into()];
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| documents::invalid("Cannot initialize Gemini Web HTTP."))?;
        Ok(Some(Self {
            profile: profile.to_path_buf(),
            credentials,
            client,
            base,
            upload,
            timeout_ms: raw["requestTimeoutMs"].as_u64().unwrap_or(900_000),
            poll_ms: raw["pollIntervalMs"].as_u64().unwrap_or(10_000),
            models,
        }))
    }

    pub fn models(&self) -> Vec<Model> {
        self.models
            .iter()
            .map(|id| Model {
                id: id.clone(),
                endpoints: vec![if id.ends_with("image") {
                    "images/generations"
                } else {
                    "videos"
                }
                .into()],
            })
            .collect()
    }

    pub async fn request(
        &self,
        endpoint: &str,
        body: &Value,
        model: &str,
        max_response_bytes: usize,
        poll_interval_ms: u64,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Response, String> {
        let kind = if endpoint == "videos" {
            "video"
        } else if endpoint == "images/generations" {
            "image"
        } else {
            return Err(error("request", "INVALID_GENERATION"));
        };
        if model != format!("gemini-web-{kind}")
            || !self.models.iter().any(|id| id == model)
            || max_response_bytes == 0
        {
            return Err(error("request", "INVALID_GENERATION"));
        }
        validate_body(body, kind)?;
        let saved = self
            .credentials
            .snapshot()
            .record("llm-account-auth", "gemini-web")
            .cloned()
            .ok_or(super::media_routes::MISSING_CREDENTIAL)?;
        let grant = parse_grant(&saved)?;
        let busy = Busy::acquire(&self.profile, &self.credentials, &grant)?;
        let mut operation_cancel = busy.0.cancel.subscribe();
        let body_cancel = operation_cancel.clone();
        let body_user_cancel = cancel.clone();
        let mut http = Http {
            runtime: self,
            grant: grant.clone(),
            jar: grant["jar"].clone(),
            metadata: None,
            request_id: 10_000,
        };
        let id = body["jobId"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut checkpoint = None;
        let poll = if poll_interval_ms == 0 {
            self.poll_ms
        } else {
            poll_interval_ms
        };
        let operation = self.operate(
            &mut http,
            &id,
            kind,
            body,
            max_response_bytes,
            poll,
            &mut checkpoint,
            &mut operation_cancel,
        );
        let work = async {
            tokio::select! { biased;
                _ = cancelled(cancel) => Err(error("request", "ABORTED")),
                result = operation => result,
            }
        };
        let result = match tokio::time::timeout(Duration::from_millis(self.timeout_ms), work).await
        {
            Ok(result) => result,
            Err(_) => Err(error("request", "TIMEOUT")),
        };
        self.credentials
            .modify_record(KEY, |current| {
                if current.and_then(|value| value.pointer("/payload/revision"))
                    != grant.get("revision")
                {
                    return Ok(current.cloned());
                }
                let mut updated = saved.clone();
                updated["payload"]["jar"] = http.jar.clone();
                Ok(Some(updated))
            })
            .map_err(|_| error("session", "CREDENTIAL_SAVE_FAILED"))?;
        match result {
            Ok(response) => {
                let headers = response.headers().clone();
                let bytes = response
                    .bytes()
                    .await
                    .map_err(|_| error("response", "INVALID_BODY"))?;
                let body = reqwest::Body::wrap(OwnedBody {
                    bytes: Some(bytes),
                    busy: Some(busy),
                    cancel: body_cancel,
                    user_cancel: body_user_cancel,
                });
                let mut response = hyper::Response::new(body);
                *response.headers_mut() = headers;
                Ok(response.into())
            }
            Err(reason) if checkpoint.is_some() => {
                let mut job = checkpoint.unwrap();
                let terminal =
                    reason.contains("NO_GENERATED_MEDIA") || reason.contains("QUOTA_EXHAUSTED");
                job.status = if terminal { "failed" } else { "uncertain" }.into();
                let _ = self.save(&job);
                Err(format!(
                    "{reason} jobId={id}. {}",
                    if terminal {
                        "This task has no media to retrieve; do not retry generation automatically."
                    } else {
                        "Use gemini_web_retrieve with this jobId; do not send the prompt again. Reconnect if the session expired."
                    }
                ))
            }
            Err(reason) => Err(reason),
        }
    }

    async fn operate(
        &self,
        http: &mut Http<'_>,
        id: &str,
        kind: &str,
        body: &Value,
        cap: usize,
        poll: u64,
        checkpoint: &mut Option<Job>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Response, String> {
        if poll == 0 || poll > 2_147_483_647 {
            return Err(error("retrieve", "INVALID_POLL_INTERVAL"));
        }
        http.bootstrap(cancel).await?;
        let account = http.grant["accountId"].as_str().unwrap();
        let mut job = if body.get("jobId").is_some() {
            self.load(id, kind, account)?
        } else {
            Job {
                version: 1,
                id: id.into(),
                kind: kind.into(),
                account_id: account.into(),
                status: "submitting".into(),
                cid: String::new(),
                rid: String::new(),
                rcid: String::new(),
            }
        };
        self.save(&job)?;
        *checkpoint = Some(job.clone());
        if body.get("jobId").is_none() {
            let mut request = vec![Value::Null; 81];
            request[0] = json!([body["prompt"], 0, null, null, null, null, 0]);
            request[1] = json!(["en"]);
            request[2] = json!(["", "", "", null, null, null, null, null, null, ""]);
            for (index, value) in [
                (6, json!([1])),
                (7, json!(1)),
                (10, json!(1)),
                (11, json!(0)),
                (17, json!([[0]])),
                (18, json!(0)),
                (27, json!(1)),
                (30, json!([4])),
                (41, json!([1])),
                (49, json!(if kind == "image" { 14 } else { 11 })),
                (53, json!(0)),
                (59, json!(uuid::Uuid::new_v4().to_string().to_uppercase())),
                (61, json!([])),
                (68, json!(1)),
                (80, json!(1)),
            ] {
                request[index] = value;
            }
            if kind == "video" {
                request[55] = json!([[if body["size"] == "720x1280" { 17 } else { 16 }]]);
            }
            if let Some(images) = body["referenceImages"].as_array() {
                let mut uploaded = Vec::new();
                for (index, image) in images.iter().enumerate() {
                    uploaded.push(http.upload(image, index, cancel).await?);
                }
                request[0] = json!([
                    body["prompt"],
                    0,
                    null,
                    uploaded,
                    null,
                    null,
                    0,
                    null,
                    null,
                    [null, null, null, null, null, null, [[null, null, null, 2]]]
                ]);
                request[30] = json!([4, 16]);
            }
            let response = http
                .post(
                    GENERATE,
                    json!([null, serde_json::to_string(&request).unwrap()]),
                    None,
                    cancel,
                )
                .await?;
            receive_frames(response, cancel, |frame| {
                if frame.pointer("/5/2/0/1/0").is_some_and(Value::is_number) {
                    return Err(error("submit", "PROVIDER_REJECTED"));
                }
                if frame[0] != "wrb.fr" {
                    return Ok(());
                }
                let Some(payload) = frame[2].as_str() else {
                    return Ok(());
                };
                let result: Value =
                    serde_json::from_str(payload).map_err(|_| error("response", "INVALID_JSON"))?;
                let cid = result.pointer("/1/0").and_then(Value::as_str).unwrap_or("");
                let rid = result.pointer("/1/1").and_then(Value::as_str).unwrap_or("");
                if (!job.cid.is_empty() && !cid.is_empty() && cid != job.cid)
                    || (!job.rid.is_empty() && !rid.is_empty() && rid != job.rid)
                {
                    return Ok(());
                }
                if job.cid.is_empty() {
                    job.cid = identifier(cid)?;
                }
                if job.rid.is_empty() {
                    job.rid = identifier(rid)?;
                }
                if let Some(candidates) = result[4].as_array() {
                    for row in candidates {
                        if job.rcid.is_empty() {
                            job.rcid = identifier(row[0].as_str().unwrap_or(""))?;
                        }
                        if row[0] == job.rcid {
                            self.save(&job)?;
                            *checkpoint = Some(job.clone());
                            let _ = candidate(row, kind)?;
                        }
                    }
                }
                self.save(&job)?;
                *checkpoint = Some(job.clone());
                Ok(())
            })
            .await?;
        }
        if job.cid.is_empty() || job.rid.is_empty() {
            return Err(error("retrieve", "NO_RECOVERABLE_JOB"));
        }
        job.status = "accepted".into();
        self.save(&job)?;
        *checkpoint = Some(job.clone());
        let selected = loop {
            let results = http
                .batch(
                    "hNvQHb",
                    json!([job.cid, 5, null, 1, [1], [4], null, 1]),
                    cancel,
                )
                .await?;
            let mut selected = None;
            for result in results {
                for turn in result[0].as_array().into_iter().flatten() {
                    if turn.pointer("/0/1").and_then(Value::as_str) != Some(job.rid.as_str()) {
                        continue;
                    }
                    for row in turn
                        .pointer("/3/0")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let rcid = row[0].as_str().unwrap_or("");
                        if rcid.is_empty() {
                            continue;
                        }
                        if job.rcid.is_empty() {
                            job.rcid = identifier(rcid)?;
                            self.save(&job)?;
                            *checkpoint = Some(job.clone());
                        }
                        if rcid == job.rcid {
                            if let Some(media) = candidate(row, kind)? {
                                selected = Some(media);
                                break;
                            }
                        }
                    }
                }
            }
            if let Some(selected) = selected {
                break selected;
            }
            tokio::select! { biased; _ = cancelled(cancel) => return Err(error("request","ABORTED")),
            _ = tokio::time::sleep(Duration::from_millis(poll)) => {} }
        };
        let url = if kind == "image" {
            let image_id = selected
                .1
                .ok_or_else(|| error("image-link", "MISSING_IMAGE_ID"))?;
            let results = http
                .batch(
                    "c8o8Fe",
                    json!([
                        [
                            [null, null, null, [null, null, null, null, null, ""]],
                            [image_id, 0],
                            null,
                            [19, ""],
                            null,
                            null,
                            null,
                            null,
                            null,
                            ""
                        ],
                        [job.rid, job.rcid, job.cid, null, ""],
                        1,
                        0,
                        1
                    ]),
                    cancel,
                )
                .await?;
            results
                .first()
                .and_then(|row| row[0].as_str())
                .ok_or_else(|| error("image-link", "NO_ORIGINAL_URL"))?
                .to_owned()
        } else {
            selected.0
        };
        let (bytes, mime) = http.download(&url, kind, cancel).await?;
        job.status = "downloaded".into();
        self.save(&job)?;
        let bytes = if kind == "image" {
            serde_json::to_vec(&json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"inlineData":{"mimeType":mime,"data":STANDARD.encode(bytes)}}]}}]})).unwrap()
        } else {
            bytes
        };
        if bytes.len() > cap && kind == "image" {
            return Err(error("response", "BYTE_LIMIT"));
        }
        let response = hyper::Response::builder()
            .status(200)
            .header(
                "content-type",
                if kind == "image" {
                    "application/json"
                } else {
                    &mime
                },
            )
            .header("x-hydra-job-id", id)
            .body(bytes)
            .map_err(|_| error("response", "INVALID_MEDIA_TYPE"))?;
        Ok(response.into())
    }

    fn job_directory(&self) -> Result<Dir, String> {
        let files = WorkspaceFiles::open(self.profile.clone())
            .map_err(|_| error("job", "STORAGE_ERROR"))?;
        files
            .open_private_directory(&self.profile.join("gemini-web"), true)
            .map_err(|_| error("job", "STORAGE_ERROR"))?;
        files
            .open_private_directory(&self.profile.join("gemini-web/jobs"), true)
            .map_err(|_| error("job", "STORAGE_ERROR"))
    }
    fn save(&self, job: &Job) -> Result<(), String> {
        documents::publish(
            &self.job_directory()?,
            &format!("{}.json", job.id),
            &serde_json::to_vec(job).unwrap(),
        )
        .map_err(|_| error("job", "STORAGE_ERROR"))
    }
    fn load(&self, id: &str, kind: &str, account: &str) -> Result<Job, String> {
        let files = WorkspaceFiles::open(self.profile.clone())
            .map_err(|_| error("job", "STORAGE_ERROR"))?;
        let raw = files
            .snapshot(
                &self.profile.join(format!("gemini-web/jobs/{id}.json")),
                4096,
            )
            .map_err(|_| error("job", "INVALID_JOB"))?
            .ok_or_else(|| error("job", "JOB_NOT_FOUND"))?;
        let job: Job =
            serde_json::from_slice(&raw.bytes).map_err(|_| error("job", "INVALID_JOB"))?;
        if job.version != 1
            || job.id != id
            || job.kind != kind
            || job.account_id != account
            || !matches!(
                job.status.as_str(),
                "submitting" | "accepted" | "downloaded" | "uncertain" | "failed"
            )
            || [&job.cid, &job.rid, &job.rcid]
                .iter()
                .any(|id| identifier(id).is_err())
        {
            return Err(error("job", "INVALID_JOB"));
        }
        Ok(job)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Job {
    version: u64,
    id: String,
    kind: String,
    account_id: String,
    status: String,
    cid: String,
    rid: String,
    rcid: String,
}

fn endpoint(value: Option<&Value>, default: &str) -> io::Result<Url> {
    let raw = value
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| documents::invalid("Invalid Gemini Web endpoint."))
        })
        .transpose()?
        .unwrap_or(default);
    let url = Url::parse(raw).map_err(|_| documents::invalid("Invalid Gemini Web endpoint."))?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || !(url.scheme() == "https" || url.scheme() == "http" && loopback(&url))
    {
        return Err(documents::invalid(
            "Gemini Web endpoint requires an HTTPS origin or loopback HTTP origin.",
        ));
    }
    Ok(url)
}
fn loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}
fn error(stage: &str, code: &str) -> String {
    format!("Gemini {stage}: {code}")
}
fn identifier(value: &str) -> Result<String, String> {
    if value.len() > 256 || value.chars().any(char::is_control) {
        Err(error("job", "INVALID_JOB"))
    } else {
        Ok(value.into())
    }
}
fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}
pub(super) fn parse_grant(record: &Value) -> Result<Value, String> {
    let grant = &record["payload"];
    if record["kind"] != "grant"
        || grant["version"] != 1
        || !grant["revision"].as_str().is_some_and(uuid)
        || !grant["accountId"].as_str().is_some_and(|id| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        || !grant["label"]
            .as_str()
            .is_some_and(|text| !text.is_empty() && text.len() <= 320)
        || !grant["jar"].is_object()
        || !grant["jar"]["cookies"].is_array()
        || grant["jar"].to_string().len() > 2 * 1024 * 1024
    {
        return Err(error("session", "RECONNECT_REQUIRED"));
    }
    Ok(grant.clone())
}
fn validate_body(body: &Value, kind: &str) -> Result<(), String> {
    let fields = body
        .as_object()
        .ok_or_else(|| error("request", "INVALID_GENERATION"))?;
    if let Some(id) = body.get("jobId") {
        return if fields.len() == 1 && id.as_str().is_some_and(uuid) {
            Ok(())
        } else {
            Err(error("request", "INVALID_GENERATION"))
        };
    }
    if !body["prompt"]
        .as_str()
        .is_some_and(|text| !text.trim().is_empty() && text.encode_utf16().count() <= 32000)
        || fields.keys().any(|key| {
            !(if kind == "image" {
                &[
                    "model",
                    "prompt",
                    "n",
                    "output_format",
                    "size",
                    "quality",
                    "background",
                ][..]
            } else {
                &["prompt", "size", "referenceImages"][..]
            })
            .contains(&key.as_str())
        })
    {
        return Err(error("request", "INVALID_GENERATION"));
    }
    if kind == "image" {
        if body.get("n").is_some_and(|n| n != 1)
            || body
                .get("output_format")
                .is_some_and(|value| value != "png")
            || ["size", "quality", "background"]
                .iter()
                .any(|key| body.get(*key).is_some_and(|value| value != "auto"))
        {
            return Err(error("request", "INVALID_GENERATION"));
        }
    } else if body
        .get("size")
        .is_some_and(|value| value != "1280x720" && value != "720x1280")
    {
        return Err(error("request", "INVALID_GENERATION"));
    }
    if let Some(images) = body.get("referenceImages") {
        let values = images
            .as_array()
            .filter(|rows| !rows.is_empty() && rows.len() <= 5)
            .ok_or_else(|| error("upload", "INVALID_REFERENCE_IMAGES"))?;
        let mut total = 0usize;
        for value in values {
            let data = STANDARD
                .decode(
                    value["data"]
                        .as_str()
                        .ok_or_else(|| error("upload", "INVALID_REFERENCE_IMAGES"))?,
                )
                .map_err(|_| error("upload", "INVALID_REFERENCE_IMAGES"))?;
            total = total.saturating_add(data.len());
            if total > 32 * 1024 * 1024
                || !signature(&data, value["mimeType"].as_str().unwrap_or(""))
            {
                return Err(error("upload", "INVALID_REFERENCE_IMAGES"));
            }
        }
    }
    Ok(())
}

struct Active {
    profile: PathBuf,
    store: Arc<Credentials>,
    account: String,
    revision: String,
    cancel: watch::Sender<bool>,
    completed: (Mutex<bool>, Condvar),
}
struct Busy(Arc<Active>);
static ACTIVE: OnceLock<Mutex<Vec<Arc<Active>>>> = OnceLock::new();
impl Busy {
    fn acquire(path: &Path, credentials: &Arc<Credentials>, grant: &Value) -> Result<Self, String> {
        let mut active = ACTIVE.get_or_init(Default::default).lock().unwrap();
        if active.iter().any(|operation| operation.profile == path) {
            return Err(error("request", "PROVIDER_BUSY"));
        }
        let operation = Arc::new(Active {
            profile: path.into(),
            store: Arc::clone(credentials),
            account: grant["accountId"].as_str().unwrap().into(),
            revision: grant["revision"].as_str().unwrap().into(),
            cancel: watch::channel(false).0,
            completed: (Mutex::new(false), Condvar::new()),
        });
        active.push(Arc::clone(&operation));
        Ok(Self(operation))
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        ACTIVE
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .retain(|active| !Arc::ptr_eq(active, &self.0));
        *self.0.completed.0.lock().unwrap() = true;
        self.0.completed.1.notify_all();
    }
}

/// Call after releasing the credential document lock; completion includes returned response EOF/drop.
pub(super) fn retire(
    credentials: &Arc<Credentials>,
    account: Option<&str>,
    revision: Option<&str>,
) {
    let operations = ACTIVE
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .iter()
        .filter(|operation| {
            Arc::ptr_eq(&operation.store, credentials)
                && account.is_none_or(|account| account == operation.account)
                && revision.is_none_or(|revision| revision == operation.revision)
        })
        .cloned()
        .collect::<Vec<_>>();
    for operation in &operations {
        operation.cancel.send_replace(true);
    }
    for operation in operations {
        let mut done = operation.completed.0.lock().unwrap();
        while !*done {
            done = operation.completed.1.wait(done).unwrap();
        }
    }
}

struct OwnedBody {
    bytes: Option<hyper::body::Bytes>,
    busy: Option<Busy>,
    cancel: watch::Receiver<bool>,
    user_cancel: watch::Receiver<bool>,
}
impl hyper::body::Body for OwnedBody {
    type Data = hyper::body::Bytes;
    type Error = io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if this.busy.is_none() {
            return Poll::Ready(None);
        }
        if *this.cancel.borrow() || *this.user_cancel.borrow() {
            this.bytes = None;
            this.busy = None;
            return Poll::Ready(Some(Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Gemini request: ABORTED",
            ))));
        }
        if let Some(bytes) = this.bytes.take() {
            Poll::Ready(Some(Ok(hyper::body::Frame::data(bytes))))
        } else {
            this.busy = None;
            Poll::Ready(None)
        }
    }
}

struct Http<'a> {
    runtime: &'a Runtime,
    grant: Value,
    jar: Value,
    metadata: Option<Value>,
    request_id: u64,
}
impl Http<'_> {
    async fn request(
        &mut self,
        method: reqwest::Method,
        url: Url,
        headers: Vec<(&str, String)>,
        body: Option<Vec<u8>>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Response, String> {
        if self
            .runtime
            .credentials
            .snapshot()
            .record("llm-account-auth", "gemini-web")
            .and_then(|value| value.pointer("/payload/revision"))
            != self.grant.get("revision")
        {
            return Err(error("session", "ACCOUNT_CHANGED"));
        }
        let cookie = cookie_header(&mut self.jar, &url)?;
        let mut request = self.runtime.client.request(method, url.clone());
        if !cookie.is_empty() {
            request = request.header(header::COOKIE, cookie);
        }
        for (key, value) in headers {
            request = request.header(key, value);
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        let response = tokio::select! {biased;_ = cancelled(cancel)=>return Err(error("request","ABORTED")),response=request.send()=>response.map_err(|_|error("http","TRANSPORT_ERROR"))?};
        for value in response.headers().get_all(header::SET_COOKIE) {
            set_cookie(
                &mut self.jar,
                &url,
                value
                    .to_str()
                    .map_err(|_| error("session", "INVALID_SET_COOKIE"))?,
            )?;
        }
        Ok(response)
    }
    async fn bootstrap(&mut self, cancel: &mut watch::Receiver<bool>) -> Result<(), String> {
        let response = self
            .request(
                reqwest::Method::GET,
                self.runtime.base.join("app").unwrap(),
                vec![("accept", "text/html".into())],
                None,
                cancel,
            )
            .await?;
        if response.status() != 200 {
            return Err(error("bootstrap", "RECONNECT_REQUIRED"));
        }
        let bytes = read_bytes(response, RPC_BYTES, cancel).await?;
        let text =
            std::str::from_utf8(&bytes).map_err(|_| error("bootstrap", "INVALID_METADATA"))?;
        let mut metadata = json!({});
        for key in ["SNlM0e", "cfb2h", "FdrFJe", "oPEP7c"] {
            metadata[key] = json!(html_field(text, key)?);
        }
        if let Ok(push) = html_field(text, "qKIAYe") {
            metadata["qKIAYe"] = json!(push);
        }
        let email = metadata["oPEP7c"].as_str().unwrap();
        if email.len() > 320
            || email.chars().any(char::is_whitespace)
            || !email
                .split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
        {
            return Err(error("bootstrap", "RECONNECT_REQUIRED"));
        }
        let digest = Sha256::digest(email.to_lowercase().as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if self.grant["accountId"] != digest {
            return Err(error("session", "RECONNECT_REQUIRED"));
        }
        self.metadata = Some(metadata);
        Ok(())
    }
    async fn post(
        &mut self,
        path: &str,
        payload: Value,
        rpc: Option<&str>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Response, String> {
        let metadata = self
            .metadata
            .as_ref()
            .ok_or_else(|| error("session", "BOOTSTRAP_REQUIRED"))?;
        self.request_id += 100_000;
        let mut url = self.runtime.base.join(path).unwrap();
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("hl", "en")
                .append_pair("rt", "c")
                .append_pair("_reqid", &self.request_id.to_string())
                .append_pair("bl", metadata["cfb2h"].as_str().unwrap())
                .append_pair("f.sid", metadata["FdrFJe"].as_str().unwrap());
            if let Some(rpc) = rpc {
                query
                    .append_pair("rpcids", rpc)
                    .append_pair("source-path", "/app");
            }
        }
        let body = Url::parse_with_params(
            "https://form.invalid/",
            &[
                ("at", metadata["SNlM0e"].as_str().unwrap()),
                ("f.req", &payload.to_string()),
            ],
        )
        .unwrap()
        .query()
        .unwrap()
        .as_bytes()
        .to_vec();
        let response = self
            .request(
                reqwest::Method::POST,
                url,
                vec![
                    (
                        "content-type",
                        "application/x-www-form-urlencoded;charset=UTF-8".into(),
                    ),
                    ("origin", self.runtime.base.origin().ascii_serialization()),
                    ("referer", self.runtime.base.to_string()),
                    ("x-same-domain", "1".into()),
                ],
                Some(body),
                cancel,
            )
            .await?;
        if response.status() != 200 {
            return Err(error(
                "rpc",
                if matches!(response.status().as_u16(), 401 | 403) {
                    "RECONNECT_REQUIRED"
                } else {
                    "HTTP_ERROR"
                },
            ));
        }
        Ok(response)
    }
    async fn batch(
        &mut self,
        rpc: &str,
        payload: Value,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Vec<Value>, String> {
        let response = self
            .post(
                BATCH,
                json!([[[rpc, payload.to_string(), null, "generic"]]]),
                Some(rpc),
                cancel,
            )
            .await?;
        let mut result = Vec::new();
        receive_frames(response, cancel, |frame| {
            if frame[0] == "wrb.fr" && frame[1] == rpc {
                result.push(
                    serde_json::from_str(
                        frame[2]
                            .as_str()
                            .ok_or_else(|| error("rpc", "MISSING_RPC_RESULT"))?,
                    )
                    .map_err(|_| error("rpc", "INVALID_JSON"))?,
                );
            }
            Ok(())
        })
        .await?;
        Ok(result)
    }
    async fn upload(
        &mut self,
        image: &Value,
        index: usize,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let push = self
            .metadata
            .as_ref()
            .and_then(|value| value["qKIAYe"].as_str())
            .filter(|text| {
                text.starts_with("feeds/")
                    && text.len() <= 262
                    && text[6..]
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
            .ok_or_else(|| error("upload", "MISSING_PUSH_ID"))?
            .to_owned();
        let mime = image["mimeType"].as_str().unwrap();
        let name = format!(
            "reference-{}.{}",
            index + 1,
            mime[6..].replace("jpeg", "jpg")
        );
        let bytes = STANDARD
            .decode(image["data"].as_str().unwrap())
            .map_err(|_| error("upload", "INVALID_REFERENCE_IMAGES"))?;
        let headers = vec![
            ("origin", self.runtime.base.origin().ascii_serialization()),
            ("referer", self.runtime.base.to_string()),
            ("x-tenant-id", "bard-storage".into()),
            (
                "content-type",
                "application/x-www-form-urlencoded;charset=UTF-8".into(),
            ),
            ("push-id", push),
        ];
        let mut started_headers = headers.clone();
        started_headers.extend([
            ("x-goog-upload-command", "start".into()),
            ("x-goog-upload-protocol", "resumable".into()),
            (
                "x-goog-upload-header-content-length",
                bytes.len().to_string(),
            ),
        ]);
        let response = self
            .request(
                reqwest::Method::POST,
                self.runtime.upload.clone(),
                started_headers,
                Some(format!("File name: {name}").into_bytes()),
                cancel,
            )
            .await?;
        if response.status() != 200 {
            return Err(error("upload", "HTTP_ERROR"));
        }
        let url = response
            .headers()
            .get("x-goog-upload-url")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| Url::parse(value).ok())
            .ok_or_else(|| error("upload", "INVALID_UPLOAD_URL"))?;
        if url.origin() != self.runtime.upload.origin()
            || url.path() != "/upload/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(error("upload", "INVALID_UPLOAD_URL"));
        }
        drop(response);
        let mut completed_headers = headers;
        completed_headers.extend([
            ("x-goog-upload-command", "upload, finalize".into()),
            ("x-goog-upload-offset", "0".into()),
        ]);
        let response = self
            .request(
                reqwest::Method::POST,
                url,
                completed_headers,
                Some(bytes),
                cancel,
            )
            .await?;
        if response.status() != 200 {
            return Err(error("upload", "HTTP_ERROR"));
        }
        let bytes = read_bytes(response, 4096, cancel).await?;
        let path = std::str::from_utf8(&bytes)
            .map_err(|_| error("upload", "INVALID_FILE_REFERENCE"))?
            .trim();
        if !path.starts_with("/contrib_service/")
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-'))
        {
            return Err(error("upload", "INVALID_FILE_REFERENCE"));
        }
        Ok(json!([
            [path, 1, null, mime, uuid::Uuid::new_v4().to_string()],
            name
        ]))
    }
    async fn download(
        &mut self,
        value: &str,
        kind: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(Vec<u8>, String), String> {
        let mut url = media_url(value, &self.runtime.base)?;
        for _ in 0..=5 {
            let response = self
                .request(
                    reqwest::Method::GET,
                    url.clone(),
                    vec![
                        ("origin", self.runtime.base.origin().ascii_serialization()),
                        ("referer", self.runtime.base.to_string()),
                    ],
                    None,
                    cancel,
                )
                .await?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| error("download", "MISSING_REDIRECT"))?;
                url = media_url(
                    url.join(location)
                        .map_err(|_| error("download", "INVALID_MEDIA_URL"))?
                        .as_str(),
                    &self.runtime.base,
                )?;
                continue;
            }
            if !matches!(response.status().as_u16(), 200 | 206) {
                return Err(error("download", "HTTP_ERROR"));
            }
            let mime = response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if !(if kind == "video" {
                mime == "video/mp4"
            } else {
                matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/webp")
            }) {
                return Err(error("download", "INVALID_MEDIA_TYPE"));
            }
            let cap = if kind == "video" {
                100 * 1024 * 1024
            } else {
                32 * 1024 * 1024
            };
            let length = response
                .headers()
                .get(header::CONTENT_LENGTH)
                .map(|v| {
                    v.to_str()
                        .ok()
                        .and_then(|v| v.parse::<usize>().ok())
                        .ok_or_else(|| error("download", "INCOMPLETE_BODY"))
                })
                .transpose()?;
            let mut range_total = None;
            if response.status() == 206 {
                let range = response
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("bytes 0-"))
                    .and_then(|v| v.split_once('/'))
                    .and_then(|(end, total)| {
                        Some((end.parse::<usize>().ok()?, total.parse::<usize>().ok()?))
                    });
                if range.is_none_or(|(end, total)| {
                    end.checked_add(1) != Some(total)
                        || total > cap
                        || length.is_some_and(|length| length != total)
                }) {
                    return Err(error("download", "INCOMPLETE_RANGE"));
                }
                range_total = range.map(|(_, total)| total);
            }
            let bytes = read_bytes(response, cap, cancel).await?;
            if bytes.is_empty()
                || length.is_some_and(|length| length != bytes.len())
                || range_total.is_some_and(|total| total != bytes.len())
            {
                return Err(error("download", "INCOMPLETE_BODY"));
            }
            if !signature(&bytes, &mime) {
                return Err(error("download", "INVALID_MEDIA_SIGNATURE"));
            }
            return Ok((bytes, mime));
        }
        Err(error("download", "REDIRECT_LIMIT"))
    }
}

fn html_field(html: &str, key: &str) -> Result<String, String> {
    let pattern = format!(r#""{}"\s*:\s*("(?:[^"\\]|\\.)*")"#, regex::escape(key));
    let regex = regex::Regex::new(&pattern).unwrap();
    let value = regex
        .captures(html)
        .and_then(|row| row.get(1))
        .ok_or_else(|| error("bootstrap", "RECONNECT_REQUIRED"))?;
    let text: String =
        serde_json::from_str(value.as_str()).map_err(|_| error("bootstrap", "INVALID_METADATA"))?;
    if text.is_empty() {
        Err(error("bootstrap", "INVALID_METADATA"))
    } else {
        Ok(text)
    }
}
fn candidate(value: &Value, kind: &str) -> Result<Option<(String, Option<String>)>, String> {
    if kind == "image" {
        for path in ["/12/7/0", "/12/0/8/0"] {
            for image in value
                .pointer(path)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let (Some(url), Some(id)) = (
                    image.pointer("/0/3/3").and_then(Value::as_str),
                    image.pointer("/1/0").and_then(Value::as_str),
                ) {
                    if !url.is_empty() && !id.is_empty() {
                        return Ok(Some((url.into(), Some(id.into()))));
                    }
                }
            }
        }
    } else {
        for video in value
            .pointer("/12/0/60/0/0/0")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(url) = video
                .pointer("/7/1")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
            {
                return Ok(Some((url.into(), None)));
            }
        }
        if let Some(url) = value
            .pointer("/12/86/1/1/7/1")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            return Ok(Some((url.into(), None)));
        }
        if value
            .pointer("/1/0")
            .and_then(Value::as_str)
            .is_some_and(|text| {
                text.contains("I can create more videos as soon as your limit resets.")
            })
        {
            return Err(error("video", "QUOTA_EXHAUSTED"));
        }
    }
    let pending = kind == "video"
        && value
            .pointer("/12/0/65/1")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty());
    if value.pointer("/8/0") == Some(&json!(2))
        && value
            .pointer("/1/0")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
        && !pending
    {
        return Err(error(kind, "NO_GENERATED_MEDIA"));
    }
    Ok(None)
}
fn media_url(value: &str, base: &Url) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| error("download", "INVALID_MEDIA_URL"))?;
    let host = url.host_str().unwrap_or("");
    let known = matches!(
        host,
        "contribution.usercontent.google.com"
            | "lh3.google.com"
            | "work.fife.usercontent.google.com"
    ) || host
        .strip_prefix("lh")
        .and_then(|v| v.strip_suffix(".googleusercontent.com"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https" && url.port().is_none() && known
            || loopback(base) && url.origin() == base.origin())
    {
        return Err(error("download", "UNSUPPORTED_MEDIA_HOST"));
    }
    Ok(url)
}
fn signature(bytes: &[u8], mime: &str) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(&[255, 216, 255]),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "video/mp4" => bytes.get(4..8) == Some(b"ftyp"),
        _ => false,
    }
}
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
async fn read_bytes(
    mut response: Response,
    cap: usize,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {biased;_=cancelled(cancel)=>return Err(error("request","ABORTED")),chunk=response.chunk()=>chunk.map_err(|_|error("http","TRANSPORT_ERROR"))?};
        let Some(chunk) = chunk else { break };
        if chunk.len() > cap.saturating_sub(bytes.len()) {
            return Err(error("response", "BYTE_LIMIT"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Default)]
struct Frames {
    buffer: Vec<u8>,
    prefix: bool,
}
impl Frames {
    fn feed(&mut self, chunk: &[u8]) -> Result<Vec<Value>, String> {
        self.buffer.extend_from_slice(chunk);
        if !self.prefix {
            if self.buffer.len() < 4 {
                return Ok(Vec::new());
            }
            if !self.buffer.starts_with(b")]}'") {
                return Err(error("response", "MISSING_XSSI_PREFIX"));
            }
            self.buffer.drain(..4);
            self.prefix = true;
        }
        let mut rows = Vec::new();
        loop {
            let trim = self
                .buffer
                .iter()
                .position(|b| !b.is_ascii_whitespace())
                .unwrap_or(self.buffer.len());
            self.buffer.drain(..trim);
            if self.buffer.is_empty() {
                break;
            }
            let Some(newline) = self.buffer.iter().position(|b| *b == b'\n') else {
                if !self.buffer.iter().all(u8::is_ascii_digit) {
                    return Err(error("response", "INVALID_FRAME_LENGTH"));
                }
                break;
            };
            let length = std::str::from_utf8(&self.buffer[..newline])
                .ok()
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|n| *n > 0 && *n <= RPC_BYTES)
                .ok_or_else(|| error("response", "INVALID_FRAME_LENGTH"))?;
            let text = match std::str::from_utf8(&self.buffer[newline..]) {
                Ok(text) => text,
                Err(err) if err.error_len().is_none() => {
                    std::str::from_utf8(&self.buffer[newline..newline + err.valid_up_to()]).unwrap()
                }
                Err(_) => return Err(error("response", "INVALID_UTF8")),
            };
            let mut units = 0;
            let mut end = None;
            for (index, ch) in text.char_indices() {
                units += ch.len_utf16();
                if units == length {
                    end = Some(newline + index + ch.len_utf8());
                    break;
                }
                if units > length {
                    return Err(error("response", "INVALID_FRAME_LENGTH"));
                }
            }
            let Some(end) = end else { break };
            let row: Value = serde_json::from_slice(&self.buffer[newline..end])
                .map_err(|_| error("response", "INVALID_JSON"))?;
            if let Some(values) = row.as_array() {
                rows.extend(values.clone());
            }
            self.buffer.drain(..end);
        }
        Ok(rows)
    }
    fn finish(&self) -> Result<(), String> {
        if !self.prefix || self.buffer.iter().any(|b| !b.is_ascii_whitespace()) {
            Err(error("response", "TRUNCATED_FRAME"))
        } else {
            Ok(())
        }
    }
}
async fn receive_frames(
    mut response: Response,
    cancel: &mut watch::Receiver<bool>,
    mut receive: impl FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    let mut parser = Frames::default();
    let mut size = 0usize;
    loop {
        let chunk = tokio::select! {biased;_=cancelled(cancel)=>return Err(error("request","ABORTED")),chunk=response.chunk()=>chunk.map_err(|_|error("http","TRANSPORT_ERROR"))?};
        let Some(chunk) = chunk else { break };
        size += chunk.len();
        if size > RPC_BYTES {
            return Err(error("response", "BYTE_LIMIT"));
        }
        for row in parser.feed(&chunk)? {
            receive(row)?;
        }
    }
    parser.finish()
}

pub(super) fn cookie_header(jar: &mut Value, url: &Url) -> Result<String, String> {
    let host = url
        .host_str()
        .ok_or_else(|| error("session", "INVALID_COOKIES"))?;
    let now = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| error("session", "INVALID_COOKIES"))?;
    let mut selected = Vec::new();
    for row in jar["cookies"]
        .as_array_mut()
        .ok_or_else(|| error("session", "INVALID_COOKIES"))?
    {
        let key = row["key"]
            .as_str()
            .ok_or_else(|| error("session", "INVALID_COOKIES"))?;
        let value = row["value"]
            .as_str()
            .ok_or_else(|| error("session", "INVALID_COOKIES"))?;
        if !cookie_name(key) || !cookie_value(value) {
            return Err(error("session", "INVALID_COOKIES"));
        }
        let domain = row["domain"]
            .as_str()
            .ok_or_else(|| error("session", "INVALID_COOKIES"))?
            .trim_start_matches('.');
        let path = row["path"].as_str().unwrap_or("/");
        if !path.starts_with('/') || path.chars().any(char::is_control) {
            return Err(error("session", "INVALID_COOKIES"));
        }
        if !(host == domain || row["hostOnly"] == false && host.ends_with(&format!(".{domain}")))
            || row["secure"] == true && url.scheme() != "https"
        {
            continue;
        }
        if !url.path().starts_with(path)
            || url.path().len() > path.len()
                && !path.ends_with('/')
                && url.path().as_bytes()[path.len()] != b'/'
        {
            continue;
        }
        if let Some(age) = row.get("maxAge") {
            let Some(age) = age.as_i64().filter(|age| *age > 0) else {
                continue;
            };
            let accessed = row["lastAccessed"].as_str().unwrap_or(&now);
            if cookie_time(accessed)?
                .checked_add(age)
                .is_none_or(|expires| expires <= time::OffsetDateTime::now_utc().unix_timestamp())
            {
                continue;
            }
        } else if let Some(expires) = row["expires"].as_str() {
            if expires != "Infinity" {
                if cookie_time(expires)? <= time::OffsetDateTime::now_utc().unix_timestamp() {
                    continue;
                }
            }
        }
        selected.push((path.len(), format!("{key}={value}")));
        row["lastAccessed"] = json!(now);
    }
    selected.sort_by_key(|(length, _)| std::cmp::Reverse(*length));
    Ok(selected
        .into_iter()
        .map(|(_, cookie)| cookie)
        .collect::<Vec<_>>()
        .join("; "))
}

fn cookie_time(text: &str) -> Result<i64, String> {
    let invalid = || error("session", "INVALID_COOKIES");
    let bytes = text.as_bytes();
    if !text.is_ascii()
        || bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes.last() != Some(&b'Z')
    {
        return Err(invalid());
    }
    if bytes.len() > 20
        && (bytes[19] != b'.'
            || bytes.len() > 30
            || bytes.len() == 21
            || !bytes[20..bytes.len() - 1].iter().all(u8::is_ascii_digit))
    {
        return Err(invalid());
    }
    let year = text[..4].parse().map_err(|_| invalid())?;
    let month = time::Month::try_from(text[5..7].parse::<u8>().map_err(|_| invalid())?)
        .map_err(|_| invalid())?;
    let date =
        time::Date::from_calendar_date(year, month, text[8..10].parse().map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
    let clock = time::Time::from_hms(
        text[11..13].parse().map_err(|_| invalid())?,
        text[14..16].parse().map_err(|_| invalid())?,
        text[17..19].parse().map_err(|_| invalid())?,
    )
    .map_err(|_| invalid())?;
    Ok(time::PrimitiveDateTime::new(date, clock)
        .assume_utc()
        .unix_timestamp())
}
pub(super) fn cookie_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}
pub(super) fn cookie_value(value: &str) -> bool {
    value
        .bytes()
        .all(|b| matches!(b,0x21|0x23..=0x2b|0x2d..=0x3a|0x3c..=0x5b|0x5d..=0x7e))
}
fn set_cookie(jar: &mut Value, url: &Url, header: &str) -> Result<(), String> {
    let mut fields = header.split(';');
    let (key, value) = fields
        .next()
        .and_then(|field| field.trim().split_once('='))
        .ok_or_else(|| error("session", "INVALID_SET_COOKIE"))?;
    if !cookie_name(key) || !cookie_value(value) {
        return Err(error("session", "INVALID_SET_COOKIE"));
    }
    let host = url.host_str().unwrap();
    let default_path = url
        .path()
        .rsplit_once('/')
        .map(|(path, _)| if path.is_empty() { "/" } else { path })
        .unwrap_or("/");
    let mut row = json!({"key":key,"value":value,"domain":host,"hostOnly":true,"path":default_path,"secure":false,"httpOnly":false});
    for field in fields {
        let (name, value) = field.trim().split_once('=').unwrap_or((field.trim(), ""));
        match name.to_ascii_lowercase().as_str() {
            "domain" => {
                let domain = value.trim_start_matches('.').to_ascii_lowercase();
                if domain.is_empty()
                    || !(host == domain || host.ends_with(&format!(".{domain}")))
                    || !(domain == "google.com"
                        || domain.ends_with(".google.com")
                        || domain.ends_with(".googleusercontent.com")
                        || domain == host)
                {
                    return Err(error("session", "INVALID_SET_COOKIE"));
                }
                row["domain"] = json!(domain);
                row["hostOnly"] = json!(false);
            }
            "path" => {
                if !value.starts_with('/') || value.chars().any(char::is_control) {
                    return Err(error("session", "INVALID_SET_COOKIE"));
                }
                row["path"] = json!(value);
            }
            "secure" => row["secure"] = json!(true),
            "httponly" => row["httpOnly"] = json!(true),
            "expires" => {
                let expires = httpdate::parse_http_date(value)
                    .map_err(|_| error("session", "INVALID_SET_COOKIE"))?;
                row["expires"] = json!(time::OffsetDateTime::from(expires)
                    .format(&time::format_description::well_known::Rfc3339)
                    .map_err(|_| error("session", "INVALID_SET_COOKIE"))?);
            }
            "max-age" => {
                let age = value
                    .parse::<i64>()
                    .map_err(|_| error("session", "INVALID_SET_COOKIE"))?;
                let expires = if age <= 0 {
                    time::OffsetDateTime::UNIX_EPOCH
                } else {
                    time::OffsetDateTime::now_utc()
                        .checked_add(time::Duration::seconds(age))
                        .ok_or_else(|| error("session", "INVALID_SET_COOKIE"))?
                };
                row["maxAge"] = json!(age);
                row["lastAccessed"] = json!(time::OffsetDateTime::now_utc()
                    .format(&time::format_description::well_known::Rfc3339)
                    .map_err(|_| error("session", "INVALID_SET_COOKIE"))?);
                row["expires"] = json!(expires
                    .format(&time::format_description::well_known::Rfc3339)
                    .map_err(|_| error("session", "INVALID_SET_COOKIE"))?);
            }
            "samesite" => row["sameSite"] = json!(value.to_ascii_lowercase()),
            "partitioned" => return Err(error("session", "UNSUPPORTED_COOKIES")),
            _ => {}
        }
    }
    if key.starts_with("__Secure-") && (row["secure"] != true || url.scheme() != "https")
        || key.starts_with("__Host-")
            && (row["secure"] != true
                || row["hostOnly"] != true
                || row["path"] != "/"
                || url.scheme() != "https")
    {
        return Err(error("session", "INVALID_SET_COOKIE"));
    }
    let rows = jar["cookies"]
        .as_array_mut()
        .ok_or_else(|| error("session", "INVALID_COOKIES"))?;
    if let Some(existing) = rows.iter_mut().find(|existing| {
        existing["key"] == row["key"]
            && existing["domain"] == row["domain"]
            && existing["path"] == row["path"]
    }) {
        *existing = row
    } else {
        rows.push(row)
    }
    if jar.to_string().len() > 2 * 1024 * 1024 {
        return Err(error("session", "INVALID_SET_COOKIE"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn retirement_joins_response_drop_and_does_not_cancel_a_replacement_revision() {
        let profile = tempfile::tempdir().unwrap();
        let credentials = Arc::new(Credentials::open(profile.path()).unwrap());
        let grant = json!({"accountId":"account","revision":"old"});
        let busy = Busy::acquire(profile.path(), &credentials, &grant).unwrap();
        let (_, user_cancel) = watch::channel(false);
        let mut body = OwnedBody {
            bytes: Some(hyper::body::Bytes::from_static(b"fixture")),
            cancel: busy.0.cancel.subscribe(),
            user_cancel: user_cancel.clone(),
            busy: Some(busy),
        };
        assert_eq!(
            body.frame().await.unwrap().unwrap().into_data().unwrap(),
            "fixture"
        );
        assert!(body.frame().await.is_none());
        let busy = Busy::acquire(profile.path(), &credentials, &grant).unwrap();
        let mut cancelled = busy.0.cancel.subscribe();
        let body = OwnedBody {
            bytes: Some(hyper::body::Bytes::from_static(b"held")),
            cancel: cancelled.clone(),
            user_cancel,
            busy: Some(busy),
        };
        let (sent, received) = std::sync::mpsc::channel();
        let owner = Arc::clone(&credentials);
        let thread = std::thread::spawn(move || {
            retire(&owner, Some("account"), Some("old"));
            sent.send(()).unwrap();
        });
        cancelled.wait_for(|value| *value).await.unwrap();
        assert!(
            received.try_recv().is_err(),
            "retirement acknowledged an owned response before EOF/drop"
        );
        drop(body);
        thread.join().unwrap();
        received.recv().unwrap();
        let replacement = json!({"accountId":"account","revision":"new"});
        let busy = Busy::acquire(profile.path(), &credentials, &replacement).unwrap();
        retire(&credentials, Some("account"), Some("old"));
        assert!(!*busy.0.cancel.borrow());
        drop(busy);
    }
    #[test]
    fn frames_use_utf16_lengths_and_reject_truncation() {
        let text = serde_json::to_string(&json!([["wrb.fr", "fixture", "Tiếng Việt 😀"]])).unwrap();
        let wire = format!(")]}}'\n{}\n{text}\n", text.encode_utf16().count() + 1);
        let mut parser = Frames::default();
        let mut rows = Vec::new();
        for byte in wire.as_bytes() {
            rows.extend(parser.feed(&[*byte]).unwrap());
        }
        parser.finish().unwrap();
        assert_eq!(
            rows,
            json!([["wrb.fr", "fixture", "Tiếng Việt 😀"]])
                .as_array()
                .unwrap()
                .clone()
        );
        let mut parser = Frames::default();
        parser.feed(b")]}'\n20\n[1]").unwrap();
        assert!(parser.finish().is_err());
    }
    #[test]
    fn cookie_matching_preserves_domain_path_secure_and_rotation() {
        let mut jar = json!({"cookies":[{"key":"fixture","value":"private","domain":"google.com","hostOnly":false,"path":"/app","secure":true}]});
        assert_eq!(
            cookie_header(
                &mut jar,
                &Url::parse("https://gemini.google.com/app/x").unwrap()
            )
            .unwrap(),
            "fixture=private"
        );
        assert!(
            cookie_header(&mut jar, &Url::parse("https://external.test/app").unwrap())
                .unwrap()
                .is_empty()
        );
        assert!(cookie_header(
            &mut jar,
            &Url::parse("https://gemini.google.com/application").unwrap()
        )
        .unwrap()
        .is_empty());
        set_cookie(
            &mut jar,
            &Url::parse("https://gemini.google.com/app").unwrap(),
            "rotated=value; Domain=.google.com; Path=/; Secure; HttpOnly",
        )
        .unwrap();
        assert!(cookie_header(
            &mut jar,
            &Url::parse("https://gemini.google.com/app").unwrap()
        )
        .unwrap()
        .contains("rotated=value"));
        assert!(set_cookie(
            &mut jar,
            &Url::parse("https://gemini.google.com/app").unwrap(),
            "x=secret; Domain=external.test"
        )
        .is_err());
    }
}
