//! Device directory requests and presence streams for admitted browser connections.

use super::{device_hub, remote_invite::read_body, remote_pairing_http::PairingRoutes, web_auth};
use super::{json_body, response, Bytes, HostBody, Method, Request, Response, StatusCode, Value};
use futures_util::stream;
use http_body_util::{BodyExt, StreamBody};
use hyper::{
    body::{Frame, Incoming},
    header::{self, HeaderValue},
    http::uri::Authority,
};
use serde_json::json;
use std::{io, time::Duration};
use tokio::time::{self, Instant, MissedTickBehavior};

const REQUEST_BYTES: usize = 4 * 1024;
const HEARTBEAT: Duration = Duration::from_secs(2);

/// The Host selects the issuer after checking Origin and listener authority.
pub(super) enum Admission<'a> {
    Local,
    Web {
        auth: &'a web_auth::Auth,
        peer: &'a web_auth::Peer,
        authority: &'a Authority,
        pairings: Option<&'a PairingRoutes>,
    },
}

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Bind,
    List,
    Presence,
    BrowserDetails,
    Recognition,
    Logout,
    SignOut,
}

impl Operation {
    pub(super) fn resolve(path: &str) -> Option<Self> {
        Some(match path.strip_prefix("/api/deviceHub/")? {
            "bind" => Self::Bind,
            "list" => Self::List,
            "presence" => Self::Presence,
            "reportBrowserDetails" => Self::BrowserDetails,
            "reportRecognition" => Self::Recognition,
            "requestLogout" => Self::Logout,
            "signOut" => Self::SignOut,
            _ => return None,
        })
    }

    /// Parse a directory operation using the issuer selected by Host admission.
    pub(super) async fn serve(
        self,
        hub: &device_hub::Hub,
        admission: Admission<'_>,
        request: Request<Incoming>,
    ) -> Response<HostBody> {
        if request.uri().query().is_some() {
            return response(StatusCode::BAD_REQUEST);
        }
        if request.method() != Method::POST {
            return response(StatusCode::METHOD_NOT_ALLOWED);
        }
        let headers = request.headers();
        if !headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
        {
            return response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let token = if matches!(&admission, Admission::Local) && !matches!(self, Self::Bind) {
            let Some(token) = bearer(headers) else {
                return error_reply(
                    StatusCode::UNAUTHORIZED,
                    "device-hub/unbound",
                    "A valid Device Hub session is required.",
                );
            };
            token.to_owned()
        } else {
            String::new()
        };
        let read = read_body(request.into_body(), REQUEST_BYTES);
        let body = match &admission {
            Admission::Local => read.await,
            Admission::Web { peer, .. } => tokio::select! {
                biased;
                _ = peer.ended() => return response(StatusCode::UNAUTHORIZED),
                body = read => body,
            },
        };
        let bytes = match body {
            Ok(bytes) => bytes,
            Err(status) => return response(status),
        };
        let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
            return response(StatusCode::BAD_REQUEST);
        };
        let Some(fields) = body.as_object() else {
            return response(StatusCode::BAD_REQUEST);
        };
        if matches!(
            self,
            Self::Bind | Self::List | Self::Presence | Self::SignOut
        ) && !fields.is_empty()
        {
            return response(StatusCode::BAD_REQUEST);
        }
        match admission {
            Admission::Local => self.serve_local(hub, &token, &body),
            Admission::Web {
                auth,
                peer,
                authority,
                pairings,
            } => self.serve_web(hub, auth, peer, authority, pairings, &body),
        }
    }

    fn serve_local(self, hub: &device_hub::Hub, token: &str, body: &Value) -> Response<HostBody> {
        let result = match self {
            Self::Bind => hub.bind(),
            Self::List => hub.list(token),
            Self::Presence => return hub_presence(hub.presence(token)),
            Self::BrowserDetails => hub.report_browser_details(token, body),
            Self::Recognition => hub.report_recognition(token, body),
            Self::Logout => hub.request_logout(token, body),
            Self::SignOut => hub.sign_out(token),
        };
        hub_value(result)
    }

    fn serve_web(
        self,
        hub: &device_hub::Hub,
        auth: &web_auth::Auth,
        peer: &web_auth::Peer,
        authority: &Authority,
        pairings: Option<&PairingRoutes>,
        body: &Value,
    ) -> Response<HostBody> {
        if !peer.active() {
            return response(StatusCode::UNAUTHORIZED);
        }
        let result = match self {
            Self::Bind => hub.bind_web(auth, peer),
            Self::List => match pairings {
                Some(pairings) => {
                    pairings.with_pending(|devices| hub.list_web(auth, peer, devices))
                }
                None => hub.list_web(auth, peer, &[]),
            },
            Self::Presence => return hub_presence(hub.presence_web(auth, peer)),
            Self::BrowserDetails => hub.report_browser_details_web(auth, peer, body),
            Self::Recognition => hub.report_recognition_web(auth, peer, body),
            Self::Logout => hub.request_logout_web(auth, peer, body),
            Self::SignOut => {
                if auth.revoke(peer).is_err() {
                    return error_reply(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "device-hub/revoke-failed",
                        "The Host could not revoke this browser login.",
                    );
                }
                let mut reply = no_store(json_body(Value::Null));
                reply
                    .headers_mut()
                    .insert(header::SET_COOKIE, auth.clear_cookie(authority));
                return reply;
            }
        };
        hub_value(result)
    }
}

fn hub_value(result: Result<Value, device_hub::Error>) -> Response<HostBody> {
    match result {
        Ok(value) => no_store(json_body(value)),
        Err(error) => hub_error(error),
    }
}

fn hub_presence(result: Result<device_hub::Presence, device_hub::Error>) -> Response<HostBody> {
    match result {
        Ok(lease) => presence_reply(lease),
        Err(error) => hub_error(error),
    }
}

fn bearer(headers: &hyper::HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (values.next().is_none()
        && scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && token.len() <= 128
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'))
    .then_some(token)
}

fn hub_error(error: device_hub::Error) -> Response<HostBody> {
    let status = StatusCode::from_u16(error.status).expect("valid Device Hub status");
    error_reply(status, error.code, error.message)
}

fn error_reply(status: StatusCode, code: &str, message: &str) -> Response<HostBody> {
    let mut reply = json_body(json!({"error":{"code":code,"message":message}}));
    *reply.status_mut() = status;
    no_store(reply)
}

fn no_store(mut reply: Response<HostBody>) -> Response<HostBody> {
    reply
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply
}

fn presence_reply(lease: device_hub::Presence) -> Response<HostBody> {
    let first = Bytes::from(format!("{}\n", lease.frame));
    let mut ticker = time::interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let frames = stream::unfold(
        (lease, Some(first), ticker),
        |(mut lease, first, mut ticker)| async move {
            if *lease.revoked.borrow() {
                return None;
            }
            let frame = match first {
                Some(first) => first,
                None => tokio::select! {
                    biased;
                    _ = lease.revoked.changed() => return None,
                    _ = ticker.tick() => Bytes::from_static(b"\n"),
                },
            };
            Some((
                Ok::<_, io::Error>(Frame::data(frame)),
                (lease, None, ticker),
            ))
        },
    );
    let mut reply = Response::new(StreamBody::new(frames).boxed_unsync());
    reply.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    no_store(reply)
}
