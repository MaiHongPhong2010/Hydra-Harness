//! Scoped viewer streams carrying access projections and authorized session cursors.

use super::{chat::Chat, downlink, remote_access, remote_access_shares};
use futures_util::StreamExt;
use http_body_util::Full;
use hyper::{
    body::{Bytes, Incoming},
    Request, Response, StatusCode,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::{
    protocol::{frame::coding::CloseCode, CloseFrame},
    Message,
};

const SESSION_EVENTS: &str = "session/events";
const SESSION_EVENT_ACTION: &str = "event:session/events";
const MAX_ID_BYTES: usize = 128;

/// Attach only this admitted viewer's lifetime to its bounded stream socket.
pub(super) fn upgrade(
    request: Request<Incoming>,
    peer: remote_access_shares::Peer,
    access: remote_access::Registry,
    chat: Arc<Chat>,
) -> Result<Response<Full<Bytes>>, StatusCode> {
    let principal = peer.principal().clone();
    downlink::upgrade_with(request, None, move |socket| async move {
        tokio::select! {
            biased;
            _ = peer.ended() => {},
            _ = serve(socket, chat, access, principal) => {},
        }
    })
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum RequestFrame {
    Open {
        #[serde(rename = "streamId")]
        stream_id: String,
        endpoint: String,
        payload: Value,
    },
    Cancel {
        #[serde(rename = "streamId")]
        stream_id: String,
    },
}

impl RequestFrame {
    fn parse(text: &str) -> Option<Self> {
        let frame: Self = serde_json::from_str(text).ok()?;
        let id = match &frame {
            Self::Open {
                stream_id,
                endpoint,
                ..
            } if bounded_name(endpoint) => stream_id,
            Self::Cancel { stream_id } => stream_id,
            _ => return None,
        };
        bounded_name(id).then_some(frame)
    }
}

fn bounded_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ID_BYTES
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

async fn serve(
    mut socket: downlink::Socket,
    chat: Arc<Chat>,
    access: remote_access::Registry,
    principal: remote_access::Principal,
) {
    let event_action = remote_access::Action::new(SESSION_EVENT_ACTION)
        .expect("fixed session event action is valid");
    let mut following: Option<(String, remote_access::Subscription)> = None;
    let mut events: Option<(String, broadcast::Receiver<Value>)> = None;
    loop {
        tokio::select! {
            biased;
            message = socket.next() => {
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(message @ Message::Ping(_))) => {
                        if !downlink::continue_receiving(&mut socket, Some(Ok(message))).await {
                            return;
                        }
                        continue;
                    }
                    Some(Ok(Message::Pong(_))) => continue,
                    Some(Ok(Message::Binary(_))) => {
                        close(&mut socket, CloseCode::Unsupported, "text messages required").await;
                        return;
                    }
                    _ => return,
                };
                let Some(frame) = RequestFrame::parse(&text) else {
                    close(&mut socket, CloseCode::Policy, "invalid shared stream request").await;
                    return;
                };
                match frame {
                    RequestFrame::Open { stream_id, endpoint, payload } => {
                        if following.as_ref().is_some_and(|(id, _)| id == &stream_id)
                            || events.as_ref().is_some_and(|(id, _)| id == &stream_id)
                        {
                            close(&mut socket, CloseCode::Policy, "duplicate shared stream identity").await;
                            return;
                        }
                        let refusal = if endpoint == "$events" {
                            Some(("gateway/interactions-forbidden", "Interactive event streams are unavailable."))
                        } else if !matches!(endpoint.as_str(), remote_access::FOLLOW_ACTION | SESSION_EVENTS) {
                            Some(("gateway/invocation-unavailable", "This shared stream endpoint is unavailable."))
                        } else if payload != json!({"args":{}}) {
                            Some(("gateway/arguments-invalid", "This shared stream requires empty arguments."))
                        } else if (endpoint == remote_access::FOLLOW_ACTION && following.is_some())
                            || (endpoint == SESSION_EVENTS && events.is_some())
                        {
                            Some(("gateway/protocol", "This shared stream is already open."))
                        } else {
                            None
                        };
                        if let Some((code, message)) = refusal {
                            if failure(&mut socket, &stream_id, code, message).await.is_err() { return; }
                            continue;
                        }
                        if endpoint == remote_access::FOLLOW_ACTION {
                            following = Some((stream_id, access.subscribe(principal.clone())));
                        } else {
                            let (baseline, receiver) = chat.subscribe(false);
                            drop(baseline);
                            events = Some((stream_id, receiver));
                        }
                    }
                    RequestFrame::Cancel { stream_id } => {
                        if following.as_ref().is_some_and(|(id, _)| id == &stream_id) {
                            following = None;
                        }
                        if events.as_ref().is_some_and(|(id, _)| id == &stream_id) {
                            events = None;
                        }
                    }
                }
            }
            frames = async { following.as_mut().expect("enabled access stream").1.next().await }, if following.is_some() => {
                let id = &following.as_ref().expect("enabled access stream").0;
                match frames {
                    Some(frames) => {
                        for frame in frames {
                            if item(&mut socket, id, json!(frame)).await.is_err() { return; }
                        }
                    }
                    None => {
                        if end(&mut socket, id).await.is_err() { return; }
                        following = None;
                    }
                }
            }
            event = async { events.as_mut().expect("enabled session stream").1.recv().await }, if events.is_some() => {
                let id = &events.as_ref().expect("enabled session stream").0;
                match event {
                    Ok(event) => {
                        if let Some(value) = notification(&access, &principal, &event_action, &event) {
                            if item(&mut socket, id, value).await.is_err() { return; }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        close(&mut socket, CloseCode::Again, "reconnect and refresh shared history").await;
                        return;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        if end(&mut socket, id).await.is_err() { return; }
                        events = None;
                    }
                }
            }
        }
    }
}

/// Authorize the exact committed session before constructing its public cursor.
fn notification(
    access: &remote_access::Registry,
    principal: &remote_access::Principal,
    action: &remote_access::Action,
    frame: &Value,
) -> Option<Value> {
    if frame.get("type")?.as_str()? != "session/event" {
        return None;
    }
    let session_id = frame.get("sessionId")?.as_str()?;
    let resource = remote_access::Resource::session(session_id).ok()?;
    let sequence = frame.get("event")?.get("seq")?.as_u64()?;
    if !access
        .decide(principal, action, &[resource], None)
        .allowed()
    {
        return None;
    }
    Some(json!({"type":"session/changed","sessionId":session_id,"lastSeq":sequence}))
}

async fn close(socket: &mut downlink::Socket, code: CloseCode, reason: &'static str) {
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        socket.close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })),
    )
    .await;
}

async fn item(socket: &mut downlink::Socket, id: &str, value: Value) -> Result<(), ()> {
    downlink::send_text(
        socket,
        json!({"type":"item","streamId":id,"value":value}).to_string(),
    )
    .await
}

async fn end(socket: &mut downlink::Socket, id: &str) -> Result<(), ()> {
    downlink::send_text(socket, json!({"type":"end","streamId":id}).to_string()).await
}

async fn failure(
    socket: &mut downlink::Socket,
    id: &str,
    code: &str,
    message: &str,
) -> Result<(), ()> {
    downlink::send_text(
        socket,
        json!({"type":"error","streamId":id,"error":{
            "code":code,"message":message,"details":{}
        }})
        .to_string(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeSet,
        sync::atomic::{AtomicBool, Ordering},
    };

    struct SessionPolicy(Arc<AtomicBool>);

    impl remote_access::Policy for SessionPolicy {
        fn bindings(
            &self,
            principal: &remote_access::Principal,
        ) -> Result<Vec<remote_access::Binding>, remote_access::PolicyError> {
            if principal.subject() != Some("viewer") || !self.0.load(Ordering::Acquire) {
                return Ok(Vec::new());
            }
            Ok(vec![remote_access::Binding {
                resource: remote_access::Resource::session("allowed").unwrap(),
                actions: BTreeSet::from(
                    [remote_access::Action::new(SESSION_EVENT_ACTION).unwrap()],
                ),
                condition: None,
            }])
        }
    }

    #[test]
    fn shared_frames_reject_ambiguous_fields_and_unbounded_identities() {
        for frame in [
            json!({"type":"open","streamId":"one","endpoint":SESSION_EVENTS,"payload":{"args":{}}}),
            json!({"type":"cancel","streamId":"one"}),
        ] {
            assert!(RequestFrame::parse(&frame.to_string()).is_some());
        }
        for frame in [
            json!({"type":"cancel","streamId":""}),
            json!({"type":"cancel","streamId":"a".repeat(MAX_ID_BYTES + 1)}),
            json!({"type":"cancel","streamId":"with space"}),
            json!({"type":"cancel","streamId":"one","endpoint":SESSION_EVENTS}),
            json!({"type":"open","streamId":"one","endpoint":"","payload":{"args":{}}}),
            json!({"type":"open","streamId":"one","endpoint":SESSION_EVENTS,"payload":{"args":{}},"principal":"owner"}),
            json!({"type":"item","streamId":"one","value":{}}),
        ] {
            assert!(RequestFrame::parse(&frame.to_string()).is_none());
        }
    }

    #[test]
    fn cursors_are_exactly_scoped_sanitized_and_rechecked_after_grant_changes() {
        let access = remote_access::Registry::default();
        let granted = Arc::new(AtomicBool::new(true));
        let registration = access
            .register("shared", Arc::new(SessionPolicy(granted.clone())))
            .unwrap();
        let principal = remote_access::Principal::delegated("shared", "viewer").unwrap();
        let action = remote_access::Action::new(SESSION_EVENT_ACTION).unwrap();
        let event = json!({"type":"session/event","sessionId":"allowed","event":{"seq":3,
            "data":{"secret":"private prompt","attachment":"private path"}},"view":{"secret":"private view"}});
        assert_eq!(
            notification(&access, &principal, &action, &event),
            Some(json!({"type":"session/changed","sessionId":"allowed","lastSeq":3}))
        );
        for hidden in [
            json!({"type":"session/event","sessionId":"other","event":{"seq":3}}),
            json!({"type":"session/projection","sessionId":"allowed","seq":3}),
            json!({"type":"approval/request","sessionId":"allowed","event":{"seq":3}}),
            json!({"type":"session/event","sessionId":"allowed","event":{"seq":-1}}),
            json!({"type":"session/event","sessionId":"allowed"}),
        ] {
            assert_eq!(notification(&access, &principal, &action, &hidden), None);
        }
        let foreign = remote_access::Principal::delegated("shared", "another-viewer").unwrap();
        assert_eq!(notification(&access, &foreign, &action, &event), None);
        granted.store(false, Ordering::Release);
        access.invalidate();
        assert_eq!(notification(&access, &principal, &action, &event), None);
        granted.store(true, Ordering::Release);
        drop(registration);
        assert_eq!(notification(&access, &principal, &action, &event), None);
    }
}
