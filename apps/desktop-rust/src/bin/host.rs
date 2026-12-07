//! Native Host preview for validating startup and serving the packaged Web UI.

#[path = "../rust_host_chat.rs"]
mod chat;
#[path = "../rust_host_downlink.rs"]
mod downlink;
#[path = "../rust_host_model.rs"]
mod model;
#[path = "../rust_host_session_events.rs"]
mod session_events;
#[path = "../rust_host_session_log.rs"]
mod session_log;
#[path = "../rust_host_sessions.rs"]
mod sessions;
#[path = "../rust_host_todo.rs"]
mod todo;
#[path = "../rust_host_workspace.rs"]
mod workspace;

use cap_std::{ambient_authority, fs::Dir};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    env,
    io::{self, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinSet};

struct Host {
    authority: HeaderValue,
    origin: HeaderValue,
    instance: HeaderValue,
    dist: Dir,
    index: Bytes,
    description: Value,
    profile: Option<PathBuf>,
    chat: Option<Arc<chat::Chat>>,
}

#[derive(Clone, Copy)]
enum RpcMethod {
    DescribeHost,
    ListWorkspaces,
    ListSessions,
    SessionHistory,
    CreateSession,
    PromptSession,
    CancelSession,
    SessionModels,
    LlmModels,
    LlmProviders,
}

impl RpcMethod {
    fn name(self) -> &'static str {
        match self {
            Self::DescribeHost => "host.describe",
            Self::ListWorkspaces => "workspace.list",
            Self::ListSessions => "session.list",
            Self::SessionHistory => "session.history",
            Self::CreateSession => "session.create",
            Self::PromptSession => "session.prompt",
            Self::CancelSession => "session.cancel",
            Self::SessionModels => "session.models",
            Self::LlmModels => "llm.models",
            Self::LlmProviders => "llm.providers",
        }
    }
}

impl Host {
    async fn request(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        if request.headers().get(header::HOST) != Some(&self.authority)
            || request
                .uri()
                .authority()
                .is_some_and(|authority| authority.as_str().as_bytes() != self.authority.as_bytes())
        {
            return response(StatusCode::FORBIDDEN);
        }
        let path = request.uri().path();
        if path == "/_hydra/desktop-instance" {
            if request.method() != Method::GET {
                return response(StatusCode::METHOD_NOT_ALLOWED);
            }
            let mut result = response(StatusCode::NO_CONTENT);
            result
                .headers_mut()
                .insert("x-hydra-desktop-instance", self.instance.clone());
            result
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return result;
        }
        if path == "/api" || path.starts_with("/api/") {
            if request
                .headers()
                .get(header::ORIGIN)
                .is_some_and(|origin| origin != self.origin)
                || request
                    .headers()
                    .get("sec-fetch-site")
                    .is_some_and(|site| site == "cross-site")
            {
                return response(StatusCode::FORBIDDEN);
            }
            return match path {
                "/api/host.describe" => self.rpc(request, RpcMethod::DescribeHost).await,
                "/api/workspace.list" => self.rpc(request, RpcMethod::ListWorkspaces).await,
                "/api/session.list" => self.rpc(request, RpcMethod::ListSessions).await,
                "/api/session.history" => self.rpc(request, RpcMethod::SessionHistory).await,
                "/api/session.create" if self.chat.is_some() => {
                    self.rpc(request, RpcMethod::CreateSession).await
                }
                "/api/session.prompt" if self.chat.is_some() => {
                    self.rpc(request, RpcMethod::PromptSession).await
                }
                "/api/session.cancel" if self.chat.is_some() => {
                    self.rpc(request, RpcMethod::CancelSession).await
                }
                "/api/session.models" if self.chat.is_some() => {
                    self.rpc(request, RpcMethod::SessionModels).await
                }
                "/api/llm.models" if self.chat.is_some() => {
                    self.rpc(request, RpcMethod::LlmModels).await
                }
                "/api/llm.providers" if self.chat.is_some() => {
                    self.rpc(request, RpcMethod::LlmProviders).await
                }
                "/api/events.mux" | "/api/events.host" if self.chat.is_some() => {
                    if request.headers().get(header::ORIGIN) != Some(&self.origin)
                        || request.uri().query().is_some()
                    {
                        return response(StatusCode::FORBIDDEN);
                    }
                    let host = path.ends_with(".host");
                    downlink::upgrade_socket(request, host, Arc::clone(self.chat.as_ref().unwrap()))
                        .unwrap_or_else(response)
                }
                _ => response(StatusCode::NOT_IMPLEMENTED),
            };
        }
        if request.method() != Method::GET && request.method() != Method::HEAD {
            return response(StatusCode::METHOD_NOT_ALLOWED);
        }
        let mut result = response(StatusCode::OK);
        let (data, content_type) = match path {
            "/" | "/index.html" => (self.index.clone(), "text/html; charset=utf-8"),
            _ => {
                let Some(asset) = static_asset(path) else {
                    return response(StatusCode::NOT_FOUND);
                };
                let dir = match self.dist.try_clone() {
                    Ok(dir) => dir,
                    Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR),
                };
                let asset = asset.to_owned();
                let content_type = content_type(&asset);
                match tokio::task::spawn_blocking(move || dir.read(asset)).await {
                    Ok(Ok(data)) => (Bytes::from(data), content_type),
                    Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                        return response(StatusCode::NOT_FOUND)
                    }
                    Ok(Err(error)) if error.kind() == io::ErrorKind::PermissionDenied => {
                        return response(StatusCode::FORBIDDEN)
                    }
                    _ => return response(StatusCode::INTERNAL_SERVER_ERROR),
                }
            }
        };
        result
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        result
            .headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from(data.len()));
        if request.method() == Method::GET {
            *result.body_mut() = Full::new(data);
        }
        result
    }

    async fn rpc(&self, request: Request<Incoming>, method: RpcMethod) -> Response<Full<Bytes>> {
        if request.method() != Method::POST {
            return response(StatusCode::NOT_FOUND);
        }
        let media_type = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next());
        if !media_type.is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json")) {
            return response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let limit = if matches!(method, RpcMethod::PromptSession) {
            1024 * 1024
        } else {
            16 * 1024
        };
        let bytes = match Limited::new(request.into_body(), limit).collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) if error.is::<LengthLimitError>() => {
                return response(StatusCode::PAYLOAD_TOO_LARGE)
            }
            Err(_) => return response(StatusCode::BAD_REQUEST),
        };
        let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
            return response(StatusCode::BAD_REQUEST);
        };
        let rpc_id = body["rpcId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256);
        let result = if let Some(rpc_id) = rpc_id.filter(|_| {
            body["type"] == "client-request"
                && body["method"] == method.name()
                && body["payload"].is_object()
        }) {
            match method {
                RpcMethod::DescribeHost => json!({"ok": true, "value": self.description}),
                RpcMethod::ListWorkspaces => self.read_listing(method, workspace::list).await,
                RpcMethod::ListSessions => {
                    if let Some(chat) = &self.chat {
                        let _disk = chat.disk.lock().await;
                        let mut result = self.read_listing(method, sessions::list_owned).await;
                        if result["ok"] == true {
                            chat.annotate_listing(&mut result["value"])
                        }
                        result
                    } else {
                        self.read_listing(method, sessions::list).await
                    }
                }
                RpcMethod::SessionHistory => {
                    let _disk = match &self.chat {
                        Some(chat) => Some(chat.disk.lock().await),
                        None => None,
                    };
                    self.session_history(&body["payload"]).await
                }
                RpcMethod::CreateSession => {
                    self.chat.as_ref().unwrap().create(&body["payload"]).await
                }
                RpcMethod::PromptSession => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .prompt(&body["payload"], rpc_id)
                        .await
                }
                RpcMethod::CancelSession => self.chat.as_ref().unwrap().cancel(&body["payload"]),
                RpcMethod::SessionModels => {
                    if body["payload"]["sessionId"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty())
                    {
                        json!({"ok":true,"value":self.chat.as_ref().unwrap().session_models()})
                    } else {
                        bad_request(method)
                    }
                }
                RpcMethod::LlmModels => {
                    json!({"ok":true,"value":self.chat.as_ref().unwrap().model_catalog()})
                }
                RpcMethod::LlmProviders => {
                    json!({"ok":true,"value":{"providers":[{"provider":model::PROVIDER,"displayName":"Chat Completions","settingsNs":"","settingsPath":[],"active":true}]}})
                }
            }
        } else {
            bad_request(method)
        };
        let message = json!({"type": "server-response", "rpcId": rpc_id.unwrap_or("invalid-request"), "result": result});
        let mut response = response(StatusCode::OK);
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        *response.body_mut() = Full::new(Bytes::from(message.to_string()));
        response
    }

    async fn read_listing(&self, method: RpcMethod, read: fn(&Path) -> io::Result<Value>) -> Value {
        let Some(profile) = self.profile.clone() else {
            return rpc_failure(&format!(
                "{} requires an explicit HYDRA_HOME",
                method.name()
            ));
        };
        match tokio::task::spawn_blocking(move || read(&profile)).await {
            Ok(Ok(listing)) => json!({"ok": true, "value": listing}),
            Ok(Err(error)) => rpc_failure(&format!("{} unavailable: {error}", method.name())),
            Err(_) => rpc_failure("listing read did not complete"),
        }
    }

    async fn session_history(&self, payload: &Value) -> Value {
        let Some(request) = sessions::HistoryRequest::parse(payload) else {
            return bad_request(RpcMethod::SessionHistory);
        };
        let Some(profile) = self.profile.clone() else {
            return rpc_failure("session.history requires an explicit HYDRA_HOME");
        };
        let id = request.session_id.clone();
        match tokio::task::spawn_blocking(move || sessions::history(&profile, &request)).await {
            Ok(Ok(Some(history))) => json!({"ok":true,"value":history}),
            Ok(Ok(None)) if self.chat.as_ref().is_some_and(|chat| chat.has_blank(&id)) => {
                json!({"ok":true,"value":session_events::page(&[],None,1).expect("empty history is valid")})
            }
            Ok(Ok(None)) => {
                json!({"ok":false,"error":{"code":"session-not-found","message":"session not found","details":{"sessionId":id}}})
            }
            Ok(Err(error)) => rpc_failure(&format!("session history unavailable: {error}")),
            Err(_) => rpc_failure("session history read did not complete"),
        }
    }
}

fn bad_request(method: RpcMethod) -> Value {
    json!({"ok":false,"error":{"code":"bad-request","message":format!("invalid {} request",method.name()),"details":{"issues":[]}}})
}

fn rpc_failure(message: &str) -> Value {
    json!({"ok": false, "error": {"code": "internal", "message": message, "details": {}}})
}

fn response(status: StatusCode) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::new()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn static_asset(path: &str) -> Option<&str> {
    match path {
        "/hydra.png" | "/manifest.webmanifest" => path.strip_prefix('/'),
        _ => {
            let mut parts = path.strip_prefix('/')?.split('/');
            match parts.next()? {
                "assets" => {
                    let name = match parts.next()? {
                        "fonts" | "langs" => parts.next()?,
                        name => name,
                    };
                    let (stem, ext) = name.rsplit_once('.')?;
                    if !asset_segment(stem) || !asset_segment(ext) {
                        return None;
                    }
                }
                "plugins" => {
                    let scope = parts.next()?.strip_prefix('@')?;
                    let name = parts.next()?;
                    if !asset_segment(scope)
                        || !asset_segment(name)
                        || !matches!(parts.next()?, "client.js" | "client.js.map")
                    {
                        return None;
                    }
                }
                _ => return None,
            }
            parts.next().is_none().then(|| &path[1..])
        }
    }
}

fn asset_segment(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

async fn serve(
    dist: Dir,
    index: Bytes,
    instance: HeaderValue,
    description: Value,
    profile: Option<PathBuf>,
    chat: Option<Arc<chat::Chat>>,
) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    let host = Arc::new(Host {
        authority: HeaderValue::from_str(&address.to_string())
            .expect("an IPv4 address is a valid Host header"),
        origin: HeaderValue::from_str(&format!("http://{address}"))
            .expect("an IPv4 HTTP origin is a valid Origin header"),
        instance,
        dist,
        index,
        description,
        profile,
        chat,
    });
    let (stop, mut stopped) = oneshot::channel();
    std::thread::spawn(move || {
        // The launcher closes its owned pipe when it exits.
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        let _ = stop.send(());
    });
    println!("hydra web: http://{address}");
    io::stdout().flush()?;
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {},
            incoming = listener.accept() => {
                let (stream, _) = incoming?;
                let host = Arc::clone(&host);
                connections.spawn(async move {
                    let service = service_fn(move |request| {
                        let host = Arc::clone(&host);
                        async move { Ok::<_, Infallible>(host.request(request).await) }
                    });
                    let _ = http1::Builder::new().timer(TokioTimer::new()).serve_connection(TokioIo::new(stream), service).with_upgrades().await;
                });
            }
        }
    }
    connections.shutdown().await;
    if let Some(chat) = &host.chat {
        chat.shutdown().await
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let path = args
        .next()
        .filter(|_| args.next().is_none())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: hydra-host-rust <frontend-dist-directory>",
            )
        })?;
    let instance = env::var("HYDRA_RUST_DESKTOP_INSTANCE")?;
    if instance.len() != 32
        || !instance
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a 32-character lowercase hexadecimal Host instance ID",
        )
        .into());
    }
    let dist = Dir::open_ambient_dir(path, ambient_authority())?;
    let index = Bytes::from(dist.read("index.html")?);
    let profile = env::var_os("HYDRA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let home = env::home_dir()
        .ok_or_else(|| io::Error::other("Host account home directory unavailable"))?;
    let description = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "cwd": env::current_dir()?.to_string_lossy(),
        "home": home.to_string_lossy(),
        "attachedSessions": 0,
        "canOpenPath": false,
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let chat = match model::Model::configured()? {
                Some(model) => {
                    let path = profile.as_ref().ok_or_else(|| {
                        io::Error::other("Rust chat writes require an absolute HYDRA_HOME")
                    })?;
                    Some(chat::Chat::open(path.clone(), model)?)
                }
                None => None,
            };
            serve(
                dist,
                index,
                HeaderValue::from_str(&instance).expect("validated instance header"),
                description,
                profile,
                chat,
            )
            .await
        })?;
    Ok(())
}
