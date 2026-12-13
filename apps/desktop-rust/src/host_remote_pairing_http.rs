//! Native HTTPS pairing requests and owner decisions.

use super::{
    json_body,
    remote_invite::{local_fetch, page, read_body},
    remote_pairings::{Collection, Config, DeviceHints, Error, Pairings, PendingDevice, State},
    response, web_auth, web_auth_http, HostBody,
};
use hyper::{
    body::Incoming,
    header::{self, HeaderValue},
    http::uri::Authority,
    HeaderMap, Method, Request, Response, StatusCode,
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;
use std::{io, net::IpAddr, time::Duration};

const MAX_BODY_BYTES: usize = 1024;
const APPLICANT: &str = include_str!("remote_pairing_login.html");
const APPLICANT_CSP: &str = concat!(
    "default-src 'none'; connect-src 'self'; base-uri 'none'; form-action 'none'; ",
    "frame-ancestors 'none'; ",
    "script-src 'sha256-pqJSXB+/BuZdYqD9jM09Daeilrx5aPCr0ylw+Xses5U='; ",
    "style-src 'sha256-LwQx8VYmK3LWRoo2wIKfrA4LdNtxWB9spSeQPCHP3RQ='",
);

/// Routes authenticated by the applicant's private request, before browser login.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ApplicantRoute {
    Request,
    Status,
    Cancel,
}

impl ApplicantRoute {
    pub fn resolve(path: &str) -> Option<Self> {
        match path {
            "/pairing/request" => Some(Self::Request),
            "/pairing/status" => Some(Self::Status),
            "/pairing/cancel" => Some(Self::Cancel),
            _ => None,
        }
    }
}

/// Pairing operations reserved for an authenticated browser owner.
pub(super) enum OwnerRoute {
    List,
    Decide,
}

impl OwnerRoute {
    pub fn resolve(path: &str) -> Option<Self> {
        match path {
            "/api/remoteConnection/pairingRequests" => Some(Self::List),
            "/api/remoteConnection/decidePairing" => Some(Self::Decide),
            _ => None,
        }
    }

    fn method(&self) -> Method {
        match self {
            Self::List => Method::GET,
            Self::Decide => Method::POST,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplicantInput {
    id: String,
    secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Allow,
    Deny,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerInput {
    id: String,
    decision: Decision,
}

/// One pending-request pool per HTTPS Host, independent of its QR invitation.
pub(super) struct PairingRoutes {
    pool: Pairings,
    poll_interval: Duration,
}

impl PairingRoutes {
    pub fn new(config: Config) -> io::Result<Self> {
        let poll_interval = config.poll_interval;
        Ok(Self {
            pool: Pairings::new(config)?,
            poll_interval,
        })
    }

    /// Observe pending devices and their issued successor within one directory read.
    pub fn with_pending<T>(&self, read: impl FnOnce(&[PendingDevice]) -> T) -> T {
        self.pool.with_pending(read)
    }

    /// Admit same-origin applicant traffic and withhold cookies until an owner has approved.
    pub async fn anonymous(
        &self,
        operation: ApplicantRoute,
        auth: &web_auth::Auth,
        request: Request<Incoming>,
        authority: &Authority,
        source: IpAddr,
    ) -> Response<HostBody> {
        let reply = self
            .applicant_reply(operation, auth, request, authority, source)
            .await;
        web_auth_http::guarded(reply)
    }

    async fn applicant_reply(
        &self,
        operation: ApplicantRoute,
        auth: &web_auth::Auth,
        request: Request<Incoming>,
        authority: &Authority,
        source: IpAddr,
    ) -> Response<HostBody> {
        if request.method() != Method::POST {
            return method_refused(&Method::POST);
        }
        if !web_auth_http::same_origin(&request, authority, true) || !local_fetch(&request) {
            return response(StatusCode::FORBIDDEN);
        }
        if request.uri().query().is_some() {
            return state(StatusCode::BAD_REQUEST, "invalid");
        }
        let hints = if operation == ApplicantRoute::Request {
            device_hints(request.headers())
        } else {
            DeviceHints::default()
        };
        let input = match json_input::<ApplicantInput>(request).await {
            Ok(input) => input,
            Err(status) => return body_refused(status),
        };
        let audience = web_auth::audience(authority, true);
        let result = match operation {
            ApplicantRoute::Request => self
                .pool
                .create_with_hints(&input.id, &input.secret, source, &audience, hints)
                .map(|view| Collection { view, cookie: None }),
            ApplicantRoute::Status => self.pool.poll(
                &input.id,
                &input.secret,
                &audience,
                |device_id, deadline| auth.issue_paired_browser(authority, device_id, deadline),
            ),
            ApplicantRoute::Cancel => self.pool.cancel(&input.id, &input.secret, &audience),
        };
        match result {
            Ok(collection) => collection_reply(collection),
            Err(Error::Invalid) => state(StatusCode::BAD_REQUEST, "invalid"),
            Err(Error::NotFound) => state(StatusCode::OK, "expired"),
            Err(Error::Collision | Error::Exhausted) => retry("busy", self.poll_interval),
            Err(Error::RateLimited { retry_after }) => retry(
                if operation == ApplicantRoute::Request {
                    "busy"
                } else {
                    "slow-down"
                },
                retry_after,
            ),
            Err(Error::Mint(status)) => state(status, "unavailable"),
            Err(Error::Unavailable) => state(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        }
    }

    /// List and decide pending requests for the browser that owns this invocation.
    pub async fn manage(
        &self,
        route: OwnerRoute,
        request: Request<Incoming>,
        authority: &Authority,
        owner: Option<&web_auth::Peer>,
    ) -> Response<HostBody> {
        let Some(owner) =
            owner.filter(|peer| peer.kind() == web_auth::Kind::Browser && peer.active())
        else {
            return response(StatusCode::FORBIDDEN);
        };
        if !local_fetch(&request)
            || (request.headers().contains_key(header::ORIGIN)
                && !web_auth_http::same_origin(&request, authority, true))
        {
            return response(StatusCode::FORBIDDEN);
        }
        let method = route.method();
        if request.method() != method {
            return method_refused(&method);
        }
        if request.uri().query().is_some() {
            return state(StatusCode::BAD_REQUEST, "invalid");
        }
        match route {
            OwnerRoute::List => {
                let rows = self.pool.list().into_iter().filter(|row| row.state == State::Pending).map(|row| json!({
                    "id": row.id, "code": row.code, "sourceIp": row.source_ip, "remainingMs": row.remaining_ms,
                })).collect::<Vec<_>>();
                json_body(
                    json!({"requests": rows, "pollIntervalMs": self.poll_interval.as_millis() as u64}),
                )
            }
            OwnerRoute::Decide => {
                let input = tokio::select! {
                    biased;
                    _ = owner.ended() => return response(StatusCode::UNAUTHORIZED),
                    input = json_input::<OwnerInput>(request) => match input {
                        Ok(input) => input,
                        Err(status) => return body_refused(status),
                    },
                };
                if !owner.active() {
                    return response(StatusCode::UNAUTHORIZED);
                }
                match self
                    .pool
                    .decide(&input.id, matches!(input.decision, Decision::Allow))
                {
                    Ok(view) if matches!(view.state, State::Approved | State::Denied) => {
                        json_body(json!({"state": view.state}))
                    }
                    Ok(_) | Err(Error::NotFound) => state(StatusCode::OK, "unavailable"),
                    Err(Error::Invalid) => state(StatusCode::BAD_REQUEST, "invalid"),
                    Err(_) => state(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
                }
            }
        }
    }
}

fn device_hints(headers: &HeaderMap) -> DeviceHints {
    let platform = match single_header(headers, "sec-ch-ua-platform") {
        Some("\"Android\"") => Some("Android"),
        Some("\"Chrome OS\"") => Some("Chrome OS"),
        Some("\"iOS\"") => Some("iOS"),
        Some("\"Linux\"") => Some("Linux"),
        Some("\"macOS\"") => Some("macOS"),
        Some("\"Windows\"") => Some("Windows"),
        _ => None,
    };
    let mobile = matches!(platform, Some("Android" | "iOS"))
        || single_header(headers, "sec-ch-ua-mobile") == Some("?1");
    DeviceHints { platform, mobile }
}

fn single_header<'a>(headers: &'a HeaderMap, name: &'static str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// Render a public sign-in page only for an anonymous canonical HTTPS root read.
pub(super) fn show_login(request: &Request<Incoming>, status: StatusCode) -> bool {
    status == StatusCode::UNAUTHORIZED
        && request.uri().path() == "/"
        && request.uri().query().is_none()
        && matches!(*request.method(), Method::GET | Method::HEAD)
}

pub(super) fn login_page(method: &Method) -> Response<HostBody> {
    web_auth_http::guarded(page(
        APPLICANT,
        APPLICANT_CSP,
        method,
        StatusCode::UNAUTHORIZED,
    ))
}

async fn json_input<T: DeserializeOwned>(request: Request<Incoming>) -> Result<T, StatusCode> {
    let headers = request.headers();
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if !is_json || headers.get_all(header::CONTENT_TYPE).iter().count() != 1 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let bytes = read_body(request.into_body(), MAX_BODY_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)
}

fn collection_reply(collection: Collection) -> Response<HostBody> {
    let body = match collection.view.state {
        State::Pending | State::Approved => json!(collection.view.applicant()),
        state => json!({"state": state}),
    };
    let mut reply = json_body(body);
    if let Some(cookie) = collection.cookie {
        reply.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    reply
}

fn state(status: StatusCode, value: &str) -> Response<HostBody> {
    let mut reply = json_body(json!({"state": value}));
    *reply.status_mut() = status;
    reply
}

fn retry(value: &str, delay: Duration) -> Response<HostBody> {
    let mut reply = state(StatusCode::TOO_MANY_REQUESTS, value);
    let seconds = delay.as_millis().div_ceil(1000).max(1);
    let header =
        HeaderValue::from_str(&seconds.to_string()).expect("decimal delay is a header value");
    reply.headers_mut().insert(header::RETRY_AFTER, header);
    reply
}

fn method_refused(allow: &Method) -> Response<HostBody> {
    let mut reply = state(StatusCode::METHOD_NOT_ALLOWED, "invalid");
    let header = HeaderValue::from_str(allow.as_str()).expect("method is a header value");
    reply.headers_mut().insert(header::ALLOW, header);
    reply
}

fn body_refused(status: StatusCode) -> Response<HostBody> {
    if status == StatusCode::REQUEST_TIMEOUT {
        return state(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    }
    let mut reply = state(status, "invalid");
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        reply
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    reply
}
