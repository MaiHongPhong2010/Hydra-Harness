//! HTTPS pages and owner operations for browser sign-in links and invitations.

use super::{
    box_body, json_body, remote_tickets::Tickets, response, web_auth, web_auth_http, HostBody,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
    http::uri::Authority,
    Method, Request, Response, StatusCode, Uri,
};
use serde_json::json;
use std::{io::Cursor, time::Duration};

pub(super) const DEFAULT_LIFETIME_MS: u64 = 120_000;
pub(super) const MANAGER_PATH: &str = "/remote-access";
const LOGIN_QUERY: &str = "login=qr";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

const MANAGER: &str = include_str!("remote_invite_manage.html");
const LOGIN: &str = include_str!("remote_invite_login.html");
const MANAGER_CSP: &str = concat!(
    "default-src 'none'; connect-src 'self'; img-src data:; base-uri 'none'; ",
    "form-action 'none'; frame-ancestors 'none'; ",
    "script-src 'sha256-rjtatOeqhZHzIdryAXvRvf1zGOPRRAhs4vvtlNiyBNE='; ",
    "style-src 'sha256-Mf/W/sTxwkR5uLNnFaKuT0bI7dg+FPe30/hq0OWMlCg='",
);
const LOGIN_CSP: &str = concat!(
    "default-src 'none'; connect-src 'self'; base-uri 'none'; form-action 'none'; ",
    "frame-ancestors 'none'; ",
    "script-src 'sha256-NJd4tqUwrkSXm5SBfLzB8YU1w1skiOYEUO7iKQ/b4jg='; ",
    "style-src 'sha256-accyoKcMJy6r80hhLXDZ7kcYBUDdcbto/XWv25SN6Z8='",
);

/// The management routes reserved by the native HTTPS Host.
pub(super) enum OwnerRoute {
    Page,
    LoginOrigin,
    LoginUrl,
    Create,
    State,
    Cancel,
}

impl OwnerRoute {
    pub fn resolve(path: &str) -> Option<Self> {
        match path {
            MANAGER_PATH => Some(Self::Page),
            "/api/remoteConnection/loginOrigin" => Some(Self::LoginOrigin),
            "/api/remoteConnection/loginUrl" => Some(Self::LoginUrl),
            "/api/remoteConnection/createLogin" => Some(Self::Create),
            "/api/remoteConnection/loginState" => Some(Self::State),
            "/api/remoteConnection/cancelLogin" => Some(Self::Cancel),
            _ => None,
        }
    }
}

/// One shared invitation slot bound to the Host's advertised origin.
pub(super) struct Invitations {
    authority: Authority,
    origin: String,
    tickets: Tickets,
}

impl Invitations {
    pub fn new(authority: Authority, origin: String, lifetime_ms: u64) -> Self {
        Self {
            authority,
            origin,
            tickets: Tickets::new(Duration::from_millis(lifetime_ms)),
        }
    }

    /// Serve the credential-free confirmation page or exchange an explicit POST.
    pub async fn login(
        &self,
        auth: &web_auth::Auth,
        request: Request<Incoming>,
        authority: &Authority,
    ) -> Response<HostBody> {
        let reply = if request.uri().query() != Some(LOGIN_QUERY) {
            response(StatusCode::BAD_REQUEST)
        } else if !super::same_authority(authority, &self.authority, true) {
            response(StatusCode::FORBIDDEN)
        } else {
            match *request.method() {
                Method::GET | Method::HEAD => {
                    page(LOGIN, LOGIN_CSP, request.method(), StatusCode::OK)
                }
                Method::POST => self.redeem(auth, request, authority).await,
                _ => response(StatusCode::METHOD_NOT_ALLOWED),
            }
        };
        web_auth_http::guarded(reply)
    }

    async fn redeem(
        &self,
        auth: &web_auth::Auth,
        request: Request<Incoming>,
        authority: &Authority,
    ) -> Response<HostBody> {
        if !web_auth_http::same_origin(&request, authority, true) || !local_fetch(&request) {
            return response(StatusCode::FORBIDDEN);
        }
        let (parts, body) = request.into_parts();
        let token = match web_auth_http::read_token(&parts.headers, body).await {
            Ok(token) => token,
            Err(status) => return response(status),
        };
        if !self.tickets.consume(&token) {
            return response(StatusCode::GONE);
        }
        let cookie = match auth.issue_invited_browser(authority) {
            Ok(cookie) => cookie,
            Err(status) => return response(status),
        };
        let mut reply = response(StatusCode::NO_CONTENT);
        reply.headers_mut().insert(header::SET_COOKIE, cookie);
        reply
    }

    /// Manage invitations and retrieve sign-in addresses for a signed-in browser owner.
    pub async fn manage(
        &self,
        route: OwnerRoute,
        auth: &web_auth::Auth,
        request: Request<Incoming>,
        authority: &Authority,
        owner: Option<&web_auth::Peer>,
        session_sharing: bool,
    ) -> Response<HostBody> {
        let Some(owner) = owner.filter(|peer| {
            peer.kind() == web_auth::Kind::Browser && peer.principal().is_owner() && peer.active()
        }) else {
            return response(StatusCode::FORBIDDEN);
        };
        if !local_fetch(&request)
            || (request.headers().contains_key(header::ORIGIN)
                && !web_auth_http::same_origin(&request, authority, true))
        {
            return response(StatusCode::FORBIDDEN);
        }
        let query = request.uri().query();
        match (route, request.method()) {
            (OwnerRoute::Page, &Method::GET | &Method::HEAD) if query.is_none() => {
                let mut reply = page(MANAGER, MANAGER_CSP, request.method(), StatusCode::OK);
                if session_sharing && request.method() == Method::GET {
                    let html = MANAGER.replacen(
                        r#"data-session-sharing="disabled""#,
                        r#"data-session-sharing="enabled""#,
                        1,
                    );
                    *reply.body_mut() = box_body(Full::new(Bytes::from(html)));
                }
                reply
            }
            (OwnerRoute::LoginOrigin, &Method::GET) if query.is_none() => {
                json_body(json!({"origin": self.origin}))
            }
            (OwnerRoute::LoginUrl, &Method::GET) if query.is_none() => {
                match auth.owner_launch_url(owner, &self.origin) {
                    Ok(url) => json_body(json!({"url": url})),
                    Err(status) => response(status),
                }
            }
            (OwnerRoute::Create, &Method::POST) if query.is_none() => {
                if let Err(status) = read_body(request.into_body(), 0).await {
                    return response(status);
                }
                self.create()
            }
            (OwnerRoute::State, &Method::GET) => match invitation_id(query) {
                Some(id) => json_body(json!({"state": self.tickets.state(id)})),
                None => response(StatusCode::BAD_REQUEST),
            },
            (OwnerRoute::Cancel, &Method::POST) => {
                let Some(id) = invitation_id(query).map(str::to_owned) else {
                    return response(StatusCode::BAD_REQUEST);
                };
                if let Err(status) = read_body(request.into_body(), 0).await {
                    return response(status);
                }
                self.tickets.cancel(&id);
                response(StatusCode::NO_CONTENT)
            }
            (OwnerRoute::Page, &Method::GET | &Method::HEAD)
            | (OwnerRoute::LoginOrigin | OwnerRoute::LoginUrl, &Method::GET)
            | (OwnerRoute::Create, &Method::POST) => response(StatusCode::BAD_REQUEST),
            _ => response(StatusCode::METHOD_NOT_ALLOWED),
        }
    }

    fn create(&self) -> Response<HostBody> {
        let Ok(ticket) = self.tickets.create(&self.origin) else {
            return response(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let Some(qr) = qr_png(&ticket.url) else {
            self.tickets.cancel(&ticket.id);
            return response(StatusCode::INTERNAL_SERVER_ERROR);
        };
        json_body(json!({
            "id": ticket.id, "url": ticket.url, "lifetimeMs": ticket.lifetime_ms, "qrPng": qr,
        }))
    }
}

/// Identify a login query before the separate launch-token authentication route.
pub(super) fn login_requested(uri: &Uri) -> bool {
    uri.path() == "/"
        && uri
            .query()
            .filter(|query| query.len() <= 8192)
            .is_some_and(|query| {
                reqwest::Url::parse(&format!("https://localhost/?{query}"))
                    .is_ok_and(|url| url.query_pairs().any(|(key, _)| key == "login"))
            })
}

fn invitation_id(query: Option<&str>) -> Option<&str> {
    let id = query?.strip_prefix("id=")?;
    (id.len() == 36 && uuid::Uuid::try_parse(id).is_ok_and(|parsed| parsed.to_string() == id))
        .then_some(id)
}

pub(super) fn local_fetch(request: &Request<Incoming>) -> bool {
    request
        .headers()
        .get_all("sec-fetch-site")
        .iter()
        .all(|value| value == "same-origin" || value == "none")
}

pub(super) async fn read_body(body: Incoming, limit: usize) -> Result<Bytes, StatusCode> {
    match tokio::time::timeout(REQUEST_TIMEOUT, Limited::new(body, limit).collect()).await {
        Ok(Ok(body)) => Ok(body.to_bytes()),
        Ok(Err(error)) if error.is::<LengthLimitError>() => Err(StatusCode::PAYLOAD_TOO_LARGE),
        Ok(Err(_)) => Err(StatusCode::BAD_REQUEST),
        Err(_) => Err(StatusCode::REQUEST_TIMEOUT),
    }
}

fn qr_png(url: &str) -> Option<String> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    let image = code
        .render::<image::Luma<u8>>()
        .min_dimensions(176, 176)
        .build();
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageLuma8(image)
        .write_to(&mut png, image::ImageFormat::Png)
        .ok()?;
    Some(STANDARD.encode(png.into_inner()))
}

pub(super) fn page(
    html: &'static str,
    csp: &'static str,
    method: &Method,
    status: StatusCode,
) -> Response<HostBody> {
    let mut reply = response(status);
    let headers = reply.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    if method != Method::HEAD {
        *reply.body_mut() = box_body(Full::new(Bytes::from_static(html.as_bytes())));
    }
    reply
}
