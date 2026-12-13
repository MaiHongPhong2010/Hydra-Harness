//! Exchange owner links for scoped cookies and guard native Web resources.

use super::{remote_invite, response, web_auth, HostBody};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::stream;
use http_body_util::{BodyExt, StreamBody};
use hyper::{
    body::{Body, Incoming},
    header::{self, HeaderValue},
    http::uri::Authority,
    HeaderMap, Method, Request, Response, StatusCode,
};

pub(super) const API_MUX: &str = "/api/remote.mux";
pub(super) const MANUAL_TOKEN: &str = "/authentication/token";
const LOGOUT: &str = "/api/authentication/logout";
const MAX_QUERY_BYTES: usize = 8192;
const TOKEN_LENGTH: usize = 43;

/// Whether a native route is public, belongs to an authenticated owner, or is handled here.
pub(super) enum Admission {
    Public,
    Owner(web_auth::Peer),
    Reply(Response<HostBody>),
}

/// Exchange launch tokens and authenticate protected resources after Host authority checks.
pub(super) fn admit(
    auth: &web_auth::Auth,
    request: &Request<Incoming>,
    authority: &Authority,
    secure: bool,
) -> Admission {
    let path = request.uri().path();
    let root = matches!(path, "/" | "/index.html");
    if path == "/connect" {
        return Admission::Reply(exchange(auth, request, authority, web_auth::Kind::Api));
    }
    if root && request.uri().query().is_some() {
        match parameters(request.uri().query().unwrap()) {
            Ok(parameters) if parameters.token.is_some() => {
                if path != "/" {
                    return denied(StatusCode::UNAUTHORIZED);
                }
                return Admission::Reply(exchange(
                    auth,
                    request,
                    authority,
                    web_auth::Kind::Browser,
                ));
            }
            Err(()) => return denied(StatusCode::BAD_REQUEST),
            _ => {}
        }
    }
    if !root
        && path != "/api"
        && !path.starts_with("/api/")
        && path != "/plugins/events"
        && !path.starts_with(super::creation_client::PREFIX)
        && !(secure && path == super::remote_invite::MANAGER_PATH)
    {
        return Admission::Public;
    }
    let Some(peer) = auth.authenticate(authority, request.headers()) else {
        return denied(StatusCode::UNAUTHORIZED);
    };
    if root && peer.kind() != web_auth::Kind::Browser {
        return denied(StatusCode::UNAUTHORIZED);
    }
    if peer.kind() == web_auth::Kind::Browser
        && !matches!(*request.method(), Method::GET | Method::HEAD)
        && !same_origin(request, authority, secure)
    {
        return denied(StatusCode::FORBIDDEN);
    }
    if path == LOGOUT {
        if request.method() != Method::POST {
            return denied(StatusCode::METHOD_NOT_ALLOWED);
        }
        if peer.kind() != web_auth::Kind::Browser || !same_origin(request, authority, secure) {
            return denied(StatusCode::FORBIDDEN);
        }
        if request.uri().query().is_some() {
            return denied(StatusCode::BAD_REQUEST);
        }
        if auth.revoke(&peer).is_err() {
            return denied(StatusCode::INTERNAL_SERVER_ERROR);
        }
        let mut reply = guarded(response(StatusCode::NO_CONTENT));
        reply
            .headers_mut()
            .insert(header::SET_COOKIE, auth.clear_cookie(authority));
        return Admission::Reply(reply);
    }
    Admission::Owner(peer)
}

fn denied(status: StatusCode) -> Admission {
    Admission::Reply(guarded(response(status)))
}

pub(super) fn same_origin<B>(request: &Request<B>, authority: &Authority, secure: bool) -> bool {
    request.headers().get_all(header::ORIGIN).iter().count() == 1
        && request
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|origin| super::same_origin(origin, authority, secure))
}

struct Parameters {
    token: Option<String>,
    interactions: Option<String>,
    unknown: bool,
}

fn parameters(query: &str) -> Result<Parameters, ()> {
    if query.len() > MAX_QUERY_BYTES || !valid_escapes(query.as_bytes()) {
        return Err(());
    }
    let parsed = reqwest::Url::parse(&format!("http://127.0.0.1/?{query}")).map_err(|_| ())?;
    let mut parameters = Parameters {
        token: None,
        interactions: None,
        unknown: false,
    };
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "token" if parameters.token.is_none() => parameters.token = Some(value.into_owned()),
            "interactions" if parameters.interactions.is_none() => {
                parameters.interactions = Some(value.into_owned())
            }
            "token" | "interactions" => return Err(()),
            _ => parameters.unknown = true,
        }
    }
    Ok(parameters)
}

fn valid_escapes(query: &[u8]) -> bool {
    let mut position = 0;
    while position < query.len() {
        if query[position] == b'%' {
            if query
                .get(position + 1)
                .is_none_or(|byte| !byte.is_ascii_hexdigit())
                || query
                    .get(position + 2)
                    .is_none_or(|byte| !byte.is_ascii_hexdigit())
            {
                return false;
            }
            position += 3;
        } else {
            if query[position] <= 0x20 || query[position] == 0x7f || query[position] == b'#' {
                return false;
            }
            position += 1;
        }
    }
    true
}

fn exchange(
    auth: &web_auth::Auth,
    request: &Request<Incoming>,
    authority: &Authority,
    kind: web_auth::Kind,
) -> Response<HostBody> {
    if request.method() != Method::GET {
        return guarded(response(StatusCode::METHOD_NOT_ALLOWED));
    }
    let Some(query) = request.uri().query() else {
        return guarded(response(StatusCode::BAD_REQUEST));
    };
    let Ok(parameters) = parameters(query) else {
        return guarded(response(StatusCode::BAD_REQUEST));
    };
    if kind == web_auth::Kind::Api
        && (parameters.unknown
            || parameters
                .interactions
                .as_deref()
                .is_some_and(|mode| mode != "none"))
    {
        return guarded(response(StatusCode::BAD_REQUEST));
    }
    if kind == web_auth::Kind::Browser && parameters.interactions.is_some() {
        return guarded(response(StatusCode::BAD_REQUEST));
    }
    let Some(token) = parameters.token.filter(|token| !token.is_empty()) else {
        return guarded(response(StatusCode::BAD_REQUEST));
    };
    let cookie = match auth.exchange(authority, request.headers(), &token, kind) {
        Ok(cookie) => cookie,
        Err(status) => return guarded(response(status)),
    };
    let (status, target) = match kind {
        web_auth::Kind::Browser => (StatusCode::SEE_OTHER, "./"),
        web_auth::Kind::Api => (StatusCode::FOUND, "./api/remote.mux"),
    };
    let mut reply = guarded(response(status));
    reply
        .headers_mut()
        .insert(header::LOCATION, HeaderValue::from_static(target));
    reply.headers_mut().insert(header::SET_COOKIE, cookie);
    reply
}

/// Exchange a manually entered launch token without putting it in a request URL.
pub(super) async fn exchange_manual(
    auth: &web_auth::Auth,
    request: Request<Incoming>,
    authority: &Authority,
) -> Response<HostBody> {
    guarded(manual_reply(auth, request, authority).await)
}

async fn manual_reply(
    auth: &web_auth::Auth,
    request: Request<Incoming>,
    authority: &Authority,
) -> Response<HostBody> {
    if request.method() != Method::POST {
        let mut reply = response(StatusCode::METHOD_NOT_ALLOWED);
        reply
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("POST"));
        return reply;
    }
    if !same_origin(&request, authority, true) || !remote_invite::local_fetch(&request) {
        return response(StatusCode::FORBIDDEN);
    }
    if request.uri().query().is_some() {
        return response(StatusCode::BAD_REQUEST);
    }
    let (parts, body) = request.into_parts();
    let token = match read_token(&parts.headers, body).await {
        Ok(token) => token,
        Err(status) => return response(status),
    };
    let cookie = match auth.exchange(authority, &parts.headers, &token, web_auth::Kind::Browser) {
        Ok(cookie) => cookie,
        Err(status) => return response(status),
    };
    let mut reply = response(StatusCode::NO_CONTENT);
    reply.headers_mut().insert(header::SET_COOKIE, cookie);
    reply
}

/// Read one canonical base64url browser credential from a bounded plaintext body.
pub(super) async fn read_token(headers: &HeaderMap, body: Incoming) -> Result<String, StatusCode> {
    let content_type = headers.get(header::CONTENT_TYPE);
    if headers.get_all(header::CONTENT_TYPE).iter().count() != 1
        || !content_type.is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"text/plain"))
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let body = remote_invite::read_body(body, TOKEN_LENGTH).await?;
    let token = std::str::from_utf8(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if token.len() != TOKEN_LENGTH
        || !URL_SAFE_NO_PAD
            .decode(token)
            .is_ok_and(|bytes| bytes.len() == 32)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(token.to_owned())
}

pub(super) fn guarded(mut reply: Response<HostBody>) -> Response<HostBody> {
    reply
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    reply
}

/// End open account and event streams when their admitted owner session ends.
pub(super) fn restrict_body(reply: Response<HostBody>, peer: web_auth::Peer) -> Response<HostBody> {
    let reply = guarded(reply);
    let streaming = reply
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| {
            let media_type = media_type.trim();
            media_type.eq_ignore_ascii_case("text/event-stream")
                || media_type.eq_ignore_ascii_case("application/x-ndjson")
        });
    if reply.status() == StatusCode::SWITCHING_PROTOCOLS
        || !streaming
        || reply.body().is_end_stream()
        || reply.body().size_hint().upper().is_some()
    {
        return reply;
    }
    let (parts, body) = reply.into_parts();
    let frames = stream::unfold((body, peer), |(mut body, peer)| async move {
        let frame = tokio::select! {
            biased;
            _ = peer.ended() => return None,
            frame = body.frame() => frame?,
        };
        Some((frame, (body, peer)))
    });
    Response::from_parts(parts, StreamBody::new(frames).boxed_unsync())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_origin_follows_the_listener_scheme() {
        let authority: Authority = "127.0.0.1:54321".parse().unwrap();
        for (origin, secure, accepted) in [
            ("http://127.0.0.1:54321", false, true),
            ("https://127.0.0.1:54321", true, true),
            ("http://127.0.0.1:54321", true, false),
            ("https://127.0.0.1:54321", false, false),
            ("https://127.0.0.1:54322", true, false),
        ] {
            let request = Request::builder()
                .header(header::ORIGIN, origin)
                .header("x-forwarded-proto", "https")
                .body(())
                .unwrap();
            assert_eq!(same_origin(&request, &authority, secure), accepted);
        }
        let duplicate = Request::builder()
            .header(header::ORIGIN, "https://127.0.0.1:54321")
            .header(header::ORIGIN, "https://127.0.0.1:54321")
            .body(())
            .unwrap();
        assert!(!same_origin(&duplicate, &authority, true));
    }

    #[test]
    fn launch_parameters_reject_duplicates_and_malformed_encoding() {
        let parsed = parameters("token=abc_def-123&interactions=none").unwrap();
        assert_eq!(parsed.token.as_deref(), Some("abc_def-123"));
        assert_eq!(parsed.interactions.as_deref(), Some("none"));
        assert!(!parsed.unknown);
        for invalid in [
            "token=one&token=two",
            "to%6ben=one&token=two",
            "interactions=none&interactions=none",
            "token=%",
            "token=%0",
            "token=%GG",
            "token=unsafe#fragment",
            "token=unsafe value",
        ] {
            assert!(parameters(invalid).is_err(), "{invalid}");
        }
        assert!(parameters(&"a".repeat(MAX_QUERY_BYTES + 1)).is_err());
    }
}
