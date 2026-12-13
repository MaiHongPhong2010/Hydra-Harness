//! Owner-only archive upload and connected-account import carriers.

use super::chat::{deepseek_import_runtime::ImportSource, Chat};
use super::deepseek_import::{Config, Error};
use super::{response, Bytes, HostBody, Request, Response, StatusCode};
use futures_util::stream;
use http_body_util::{BodyExt, Limited, StreamBody};
use hyper::{
    body::{Frame, Incoming},
    header, Method,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fs::File, io, sync::Arc};
use tokio::{io::AsyncWriteExt, sync::mpsc};

const ACCOUNT_BODY_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Route {
    Archive,
    Account,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountRequest {
    workspace_id: String,
    client: super::authorization::deepseek_account::Metadata,
}

impl Route {
    pub fn resolve(path: &str) -> Option<Self> {
        match path {
            "/api/deepseek-chat-import/archive" => Some(Self::Archive),
            "/api/deepseek-chat-import/account" => Some(Self::Account),
            _ => None,
        }
    }

    pub async fn serve(self, chat: &Arc<Chat>, request: Request<Incoming>) -> Response<HostBody> {
        let Some(config) = chat.deepseek_import_config() else {
            return response(StatusCode::NOT_IMPLEMENTED);
        };
        if request.method() != Method::POST {
            return response(StatusCode::METHOD_NOT_ALLOWED);
        }
        let content_type = match self {
            Self::Archive => "application/octet-stream",
            Self::Account => "application/json",
        };
        if !request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case(content_type))
        {
            return response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let (workspace, payload) = match self {
            Self::Archive => {
                let Some(workspace) = workspace_query(request.uri().query()) else {
                    return response(StatusCode::BAD_REQUEST);
                };
                (workspace, Payload::Upload(request))
            }
            Self::Account => {
                if request.uri().query().is_some() {
                    return response(StatusCode::BAD_REQUEST);
                }
                let Ok(body) = Limited::new(request.into_body(), ACCOUNT_BODY_BYTES)
                    .collect()
                    .await
                else {
                    return response(StatusCode::BAD_REQUEST);
                };
                let Ok(payload) = serde_json::from_slice::<AccountRequest>(&body.to_bytes()) else {
                    return response(StatusCode::BAD_REQUEST);
                };
                if payload.workspace_id.is_empty() || payload.workspace_id.len() > 256 {
                    return response(StatusCode::BAD_REQUEST);
                }
                if !chat.deepseek_import_account() {
                    return failure(Error::new(
                        "signed-out",
                        "DeepSeek account import is unavailable.",
                    ));
                }
                (payload.workspace_id, Payload::Account(payload.client))
            }
        };
        let permit = match chat.reserve_deepseek_import() {
            Ok(permit) => permit,
            Err(error) => return failure(error),
        };
        let target = match chat.deepseek_import_workspace(workspace).await {
            Ok(target) => target,
            Err(error) => return failure(error),
        };
        let staged = match chat.stage_deepseek_archive().await {
            Ok(staged) => staged,
            Err(error) => return failure(error),
        };
        let source = match payload {
            Payload::Upload(request) => match stage_upload(staged, request, config).await {
                Ok(archive) => ImportSource::Archive(archive),
                Err(error) => return failure(error),
            },
            Payload::Account(client) => ImportSource::Account(staged, client),
        };
        streamed(
            chat.launch_deepseek_import(source, target, config, permit)
                .await,
        )
    }
}

enum Payload {
    Upload(Request<Incoming>),
    Account(super::authorization::deepseek_account::Metadata),
}

fn workspace_query(query: Option<&str>) -> Option<String> {
    let mut url = reqwest::Url::parse("http://localhost/").expect("valid local URL");
    url.set_query(query);
    let mut fields = url.query_pairs();
    let (name, value) = fields.next()?;
    (name == "workspaceId" && !value.is_empty() && value.len() <= 256 && fields.next().is_none())
        .then(|| value.into_owned())
}

async fn stage_upload(
    staged: File,
    request: Request<Incoming>,
    config: Config,
) -> Result<File, Error> {
    let maximum = config.max_upload_bytes;
    if request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse::<u64>().ok())
        .is_some_and(|length| length > maximum)
    {
        return Err(Error::too_large(maximum));
    }
    let mut received = 0_u64;
    let mut file = tokio::fs::File::from_std(staged);
    let mut body = request.into_body();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.map_err(|_| Error::staging())?.into_data() {
            received = received
                .checked_add(data.len() as u64)
                .filter(|length| *length <= maximum)
                .ok_or_else(|| Error::too_large(maximum))?;
            file.write_all(&data).await.map_err(|_| Error::staging())?;
        }
    }
    file.flush().await.map_err(|_| Error::staging())?;
    Ok(file.into_std().await)
}

fn failure(error: Error) -> Response<HostBody> {
    let frames = stream::iter([line(json!({"type":"outcome","outcome":error.outcome()}))]);
    ndjson(StreamBody::new(frames).boxed_unsync())
}

fn streamed(receiver: mpsc::Receiver<Value>) -> Response<HostBody> {
    let frames = stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|value| (line(value), receiver))
    });
    ndjson(StreamBody::new(frames).boxed_unsync())
}

fn line(value: Value) -> Result<Frame<Bytes>, io::Error> {
    Ok(Frame::data(Bytes::from(format!("{value}\n"))))
}

fn ndjson(body: HostBody) -> Response<HostBody> {
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(body)
        .expect("valid DeepSeek import response")
}
