//! HTTPS admission and resource-scoped read routes for native Session sharing.

use super::{
    box_body, chat, json_body,
    remote_access::{Action, Decision, Resource},
    remote_access_shares::{Peer, Shares},
    remote_access_stream, remote_invite, response, sessions, web_auth, web_auth_http, Host,
    HostBody,
};
use hyper::{
    body::Incoming,
    header::{self, HeaderValue},
    http::uri::Authority,
    Method, Request, Response, StatusCode,
};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc, time::Duration};

const PAGE: &str = "/remote-access/shared";
const HTML: &str = include_str!("remote_access_shared.html");
const CSP: &str = concat!(
    "default-src 'none'; base-uri 'none'; ",
    "form-action 'none'; frame-ancestors 'none'; ",
    "script-src 'sha256-DZAvtBCoY45Fl0ut0D7A/TI+kIl/82lYyuTK9Lm7DW8='; ",
    "style-src 'sha256-UlkrcRLEgeX+P/3OhwCDuNO7fEpmFV04BltTGiKgurw='",
);
const JSON_LIMIT: usize = 1024;

#[derive(Clone, Copy)]
pub(super) struct Config {
    pub lifetime: Duration,
    pub capacity: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lifetime: Duration::from_secs(3600),
            capacity: 64,
        }
    }
}

pub(super) enum GuestRoute {
    Page,
    List,
    History,
    Stream,
}

impl GuestRoute {
    pub fn resolve(path: &str) -> Option<Self> {
        match path {
            PAGE => Some(Self::Page),
            "/remote-access/shared/list" => Some(Self::List),
            "/remote-access/shared/history" => Some(Self::History),
            "/remote-access/shared/stream" => Some(Self::Stream),
            _ => None,
        }
    }
}

pub(super) enum OwnerRoute {
    List,
    Create,
    Revoke,
}

impl OwnerRoute {
    pub fn resolve(path: &str) -> Option<Self> {
        match path {
            "/api/remoteAccess/shares/list" => Some(Self::List),
            "/api/remoteAccess/shares/create" => Some(Self::Create),
            "/api/remoteAccess/shares/revoke" => Some(Self::Revoke),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionRequest {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoryRequest {
    session_id: String,
    before_seq: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeRequest {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListingRequest {}

pub(super) async fn owner(
    host: &Host,
    shares: &Shares,
    route: OwnerRoute,
    request: Request<Incoming>,
    authority: &Authority,
    peer: Option<&web_auth::Peer>,
) -> Response<HostBody> {
    let Some(peer) = peer
        .filter(|p| p.kind() == web_auth::Kind::Browser && p.principal().is_owner() && p.active())
    else {
        return private(StatusCode::FORBIDDEN);
    };
    if let Err(status) = admit(&request, authority, &Method::POST) {
        return private(status);
    }
    match route {
        OwnerRoute::List => owner_list(host, shares, request, peer).await,
        OwnerRoute::Create => {
            let payload: SessionRequest = match json_request(request).await {
                Ok(payload) => payload,
                Err(status) => return private(status),
            };
            if !chat::valid_id(&payload.session_id) {
                return private(StatusCode::BAD_REQUEST);
            }
            let result = read_session(
                host,
                &json!({"sessionId":payload.session_id,"maxMessages":1}),
            )
            .await;
            if result["ok"] != true {
                return if result["error"]["code"] == "session-not-found" {
                    private(StatusCode::NOT_FOUND)
                } else {
                    private(StatusCode::INTERNAL_SERVER_ERROR)
                };
            }
            if !peer.active() {
                return private(StatusCode::UNAUTHORIZED);
            }
            let invitation = match shares.create(&payload.session_id, authority.as_str()) {
                Ok(invitation) => invitation,
                Err(status) => return private(status),
            };
            let url = format!("https://{authority}{PAGE}#{}", invitation.proof());
            let mut reply = json_body(json!({"id":invitation.id(), "url":url}));
            *reply.status_mut() = StatusCode::CREATED;
            web_auth_http::guarded(reply)
        }
        OwnerRoute::Revoke => {
            let payload: RevokeRequest = match json_request(request).await {
                Ok(payload) => payload,
                Err(status) => return private(status),
            };
            if !peer.active() {
                return private(StatusCode::UNAUTHORIZED);
            }
            let valid =
                uuid::Uuid::try_parse(&payload.id).is_ok_and(|id| id.to_string() == payload.id);
            private(if !valid {
                StatusCode::BAD_REQUEST
            } else if shares.revoke(&payload.id) {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::NOT_FOUND
            })
        }
    }
}

async fn owner_list(
    host: &Host,
    shares: &Shares,
    request: Request<Incoming>,
    peer: &web_auth::Peer,
) -> Response<HostBody> {
    if let Err(status) = json_request::<ListingRequest>(request).await {
        return private(status);
    }
    let Some(profile) = host.profile.clone() else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let _disk = match &host.chat {
        Some(chat) => Some(chat.disk.lock().await),
        None => None,
    };
    let Ok(Ok(mut listing)) =
        tokio::task::spawn_blocking(move || sessions::list_shareable(&profile)).await
    else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    if let Some(chat) = &host.chat {
        chat.annotate_listing(&mut listing);
    }
    let Some(rows) = listing["items"].as_array() else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    if !peer.active() {
        return private(StatusCode::UNAUTHORIZED);
    }
    let mut seen = BTreeSet::new();
    let sessions: Vec<_> = rows
        .iter()
        .filter_map(|row| session_row(row, &mut seen))
        .collect();
    web_auth_http::guarded(json_body(
        json!({"sessions":sessions, "shares":shares.list()}),
    ))
}

pub(super) async fn guest(
    host: &Host,
    shares: &Shares,
    route: GuestRoute,
    request: Request<Incoming>,
    authority: &Authority,
) -> Response<HostBody> {
    if matches!(route, GuestRoute::Page) && matches!(*request.method(), Method::GET | Method::HEAD)
    {
        if request.uri().query().is_some() {
            return private(StatusCode::BAD_REQUEST);
        }
        let connect = format!("{CSP}; connect-src 'self' wss://{authority}");
        let csp = HeaderValue::from_str(&connect).expect("validated TLS authority");
        let mut page = remote_invite::page(HTML, CSP, request.method(), StatusCode::OK);
        page.headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, csp);
        return web_auth_http::guarded(page);
    }
    let method = if matches!(route, GuestRoute::Stream) {
        Method::GET
    } else {
        Method::POST
    };
    if let Err(status) = admit(&request, authority, &method) {
        return private(status);
    }
    if matches!(route, GuestRoute::Page) {
        let (parts, body) = request.into_parts();
        let proof = match web_auth_http::read_token(&parts.headers, body).await {
            Ok(proof) => proof,
            Err(status) => return private(status),
        };
        return match shares.redeem(&proof, authority.as_str()) {
            Ok(cookie) => {
                let mut reply = private(StatusCode::NO_CONTENT);
                reply
                    .headers_mut()
                    .insert(header::SET_COOKIE, cookie.header().clone());
                reply
            }
            Err(status) => private(status),
        };
    }
    let Some(peer) = shares.authenticate(request.headers(), authority.as_str()) else {
        return private(StatusCode::UNAUTHORIZED);
    };
    match route {
        GuestRoute::List => list(host, peer, request).await,
        GuestRoute::History => history(host, peer, request).await,
        GuestRoute::Stream => {
            let Some(chat) = &host.chat else {
                return private(StatusCode::SERVICE_UNAVAILABLE);
            };
            web_auth_http::guarded(
                remote_access_stream::upgrade(
                    request,
                    peer,
                    host.remote_access.clone(),
                    Arc::clone(chat),
                )
                .map(|reply| reply.map(box_body))
                .unwrap_or_else(response),
            )
        }
        GuestRoute::Page => unreachable!("redemption handled before guest admission"),
    }
}

fn admit(
    request: &Request<Incoming>,
    authority: &Authority,
    method: &Method,
) -> Result<(), StatusCode> {
    if request.method() != method {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    if request.uri().query().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !remote_invite::local_fetch(request) || !web_auth_http::same_origin(request, authority, true)
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

async fn json_request<T: DeserializeOwned>(request: Request<Incoming>) -> Result<T, StatusCode> {
    let mut content_types = request.headers().get_all(header::CONTENT_TYPE).iter();
    let media_type = content_types
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next());
    if content_types.next().is_some()
        || !media_type.is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let bytes = remote_invite::read_body(request.into_body(), JSON_LIMIT).await?;
    serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)
}

async fn list(host: &Host, peer: Peer, request: Request<Incoming>) -> Response<HostBody> {
    if let Err(status) = json_request::<ListingRequest>(request).await {
        return private(status);
    }
    let action = Action::new("session/list").expect("fixed Session list action");
    let permitted: BTreeSet<_> = host
        .remote_access
        .snapshot(peer.principal())
        .grants
        .into_iter()
        .filter(|grant| grant.resource.kind() == "session" && grant.actions.contains(&action))
        .filter_map(|grant| grant.resource.id().map(str::to_owned))
        .collect();
    let Some(profile) = host.profile.clone() else {
        return private(StatusCode::SERVICE_UNAVAILABLE);
    };
    let _disk = match &host.chat {
        Some(chat) => Some(chat.disk.lock().await),
        None => None,
    };
    let Ok(Ok(mut listing)) =
        tokio::task::spawn_blocking(move || sessions::list_owned_for(&profile, &permitted)).await
    else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    if let Some(chat) = &host.chat {
        chat.annotate_listing(&mut listing);
    }
    let Some(rows) = listing["items"].as_array() else {
        return private(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut seen = BTreeSet::new();
    let items: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let session = row["sessionId"].as_str()?;
            let resource = Resource::session(session).ok()?;
            if !host
                .remote_access
                .allows(peer.principal(), &action, &resource)
            {
                return None;
            }
            session_row(row, &mut seen)
        })
        .collect();
    if !peer.active() {
        return private(StatusCode::UNAUTHORIZED);
    }
    web_auth_http::guarded(json_body(json!({"items":items})))
}

fn session_row<'a>(row: &'a Value, seen: &mut BTreeSet<&'a str>) -> Option<Value> {
    let session = row["sessionId"].as_str()?;
    let updated_at = row["updatedAt"].as_u64()?;
    if !seen.insert(session) {
        return None;
    }
    let title = row["projections"]["values"]["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .unwrap_or("Shared conversation");
    Some(json!({"sessionId":session, "title":title, "updatedAt":updated_at}))
}

async fn history(host: &Host, peer: Peer, request: Request<Incoming>) -> Response<HostBody> {
    let payload: HistoryRequest = match json_request(request).await {
        Ok(payload) => payload,
        Err(status) => return private(status),
    };
    let action = Action::new("session/history").expect("fixed Session history action");
    let resource = Resource::session(&payload.session_id)
        .ok()
        .filter(|_| chat::valid_id(&payload.session_id));
    let Some(resource) = resource else {
        return denied(&action, "resource-invalid");
    };
    let resources = [resource];
    let mut arguments = json!({"sessionId":payload.session_id});
    if let Some(before_seq) = payload.before_seq {
        if before_seq > super::session_log::MAX_SAFE_INTEGER {
            return private(StatusCode::BAD_REQUEST);
        }
        arguments["beforeSeq"] = json!(before_seq);
    }
    if let Decision::Deny { reason } =
        host.remote_access
            .decide(peer.principal(), &action, &resources, Some(&arguments))
    {
        return denied(&action, &reason);
    }
    let result = read_session(host, &arguments).await;
    if !peer.active() {
        return private(StatusCode::UNAUTHORIZED);
    }
    if let Decision::Deny { reason } =
        host.remote_access
            .decide(peer.principal(), &action, &resources, Some(&arguments))
    {
        return denied(&action, &reason);
    }
    if result["ok"] != true {
        return if result["error"]["code"] == "session-not-found" {
            private(StatusCode::NOT_FOUND)
        } else {
            private(StatusCode::INTERNAL_SERVER_ERROR)
        };
    }
    web_auth_http::guarded(json_body(transcript(&result["value"])))
}

async fn read_session(host: &Host, payload: &Value) -> Value {
    let _disk = match &host.chat {
        Some(chat) => Some(chat.disk.lock().await),
        None => None,
    };
    host.session_history(payload).await
}

fn transcript(history: &Value) -> Value {
    let events = history["events"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let messages: Vec<_> = events
        .iter()
        .filter_map(|row| {
            let event = &row["event"];
            if event["surfaceOp"] != "append" {
                return None;
            }
            let (role, content) = match event["type"].as_str()? {
                "user/message" if event["data"]["source"]["kind"] == "user" => {
                    ("user", &event["data"]["content"])
                }
                "assistant/message" => ("assistant", &event["data"]["message"]["content"]),
                _ => return None,
            };
            let text = content
                .as_array()?
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            (!text.is_empty()).then(|| json!({"role":role,"text":text,"seq":event["seq"]}))
        })
        .collect();
    let last = history["projections"]["asOfSeq"]
        .as_i64()
        .or_else(|| events.last().and_then(|row| row["event"]["seq"].as_i64()))
        .unwrap_or(-1);
    let before = if history["hasMore"] == true {
        events.first().and_then(|row| row["event"]["seq"].as_u64())
    } else {
        None
    };
    let version = history["versionId"].as_str().unwrap_or("original");
    json!({"messages":messages,"lastSeq":last,"hasMore":before.is_some(),"beforeSeq":before,"versionId":version})
}

fn private(status: StatusCode) -> Response<HostBody> {
    web_auth_http::guarded(response(status))
}

fn denied(action: &Action, reason: &str) -> Response<HostBody> {
    let mut reply = json_body(
        json!({"code":"remote-access/denied","details":{"action":action.as_str(),"reason":reason}}),
    );
    *reply.status_mut() = StatusCode::FORBIDDEN;
    web_auth_http::guarded(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_transcript_uses_public_visible_messages_and_preserves_the_page_cursor() {
        let page = json!({
            "events":[
                {"event":{"seq":10,"type":"request/header","data":{"instructions":"private request headers"}}},
                {"event":{"seq":11,"type":"user/message","surfaceOp":"append","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"Question"},{"type":"image","attachment":"private file"}]}}},
                {"event":{"seq":12,"type":"user/message","surfaceOp":"append","data":{"source":{"kind":"runtime"},"content":[{"type":"text","text":"internal reminder"}]}}},
                {"event":{"seq":13,"type":"assistant/message","surfaceOp":"append","data":{"message":{"content":[{"type":"text","text":"Answer"},{"type":"reasoning","text":"private reasoning"}]}}}}
            ],
            "hasMore":true,
            "versionId":"visible-branch"
        });
        assert_eq!(
            transcript(&page),
            json!({"messages":[{"role":"user","text":"Question","seq":11},{"role":"assistant","text":"Answer","seq":13}],
                "lastSeq":13,"beforeSeq":10,"hasMore":true,"versionId":"visible-branch"})
        );
    }
}
