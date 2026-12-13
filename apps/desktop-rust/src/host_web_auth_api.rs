//! Authenticated, noninteractive Remote streams owned by one API connection.

use super::{chat::Chat, downlink, remote_access, web_auth};
use futures_util::StreamExt;
use http_body_util::Full;
use hyper::{
    body::{Bytes, Incoming},
    Request, Response, StatusCode,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio_tungstenite::tungstenite::{
    protocol::{frame::coding::CloseCode, CloseFrame},
    Message,
};

const ACCOUNT_WATCH: &str = "connectorAccounts/watch";
const MAX_STREAMS: usize = 16;

/// Bind the admitted API credential to the lifetime of its Remote stream socket.
pub(super) fn upgrade(
    request: Request<Incoming>,
    peer: web_auth::Peer,
    lease: web_auth::ApiLease,
    chat: Arc<Chat>,
    access: remote_access::Registry,
) -> Result<Response<Full<Bytes>>, StatusCode> {
    if !peer.principal().is_owner() {
        return Err(StatusCode::FORBIDDEN);
    }
    let principal = peer.principal().clone();
    downlink::upgrade_with(request, Some(peer), move |socket| async move {
        let _lease = lease;
        serve(socket, chat, access, principal).await;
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
    Item {
        #[serde(rename = "streamId")]
        stream_id: String,
        #[serde(default, rename = "value")]
        _value: Option<Value>,
    },
    End {
        #[serde(rename = "streamId")]
        stream_id: String,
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
            } if !endpoint.is_empty() => stream_id,
            Self::Item { stream_id, .. } | Self::End { stream_id } | Self::Cancel { stream_id } => {
                stream_id
            }
            Self::Open { .. } => return None,
        };
        (!id.is_empty()).then_some(frame)
    }
}

async fn serve(
    mut socket: downlink::Socket,
    chat: Arc<Chat>,
    access: remote_access::Registry,
    principal: remote_access::Principal,
) {
    let mut changes = chat.watch_connector_accounts();
    let mut streams = BTreeSet::<String>::new();
    let mut access_streams = BTreeSet::<String>::new();
    let mut current = Value::Null;
    loop {
        tokio::select! {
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
                    close(&mut socket, CloseCode::Policy, "invalid Remote stream request").await;
                    return;
                };
                match frame {
                    RequestFrame::Open { stream_id, endpoint, payload } => {
                        if streams.contains(&stream_id) || access_streams.contains(&stream_id) {
                            close(&mut socket, CloseCode::Policy, "invalid Remote stream request").await;
                            return;
                        }
                        let error = if endpoint == "$events" {
                            Some(("gateway/interactions-forbidden", "forwarded Remote events require interactions=answer"))
                        } else if !matches!(endpoint.as_str(), ACCOUNT_WATCH | remote_access::FOLLOW_ACTION) {
                            Some(("gateway/invocation-unavailable", "no active Remote method exports this endpoint"))
                        } else if payload != json!({"args":{}}) {
                            Some(("gateway/arguments-invalid", "stream requires an empty args object"))
                        } else if streams.len() + access_streams.len() == MAX_STREAMS {
                            Some(("gateway/protocol", "Remote stream connection has reached its stream limit"))
                        } else {
                            None
                        };
                        if let Some((code, message)) = error {
                            if failure(&mut socket, &stream_id, &endpoint, code, message).await.is_err() { return; }
                            continue;
                        }
                        if endpoint == remote_access::FOLLOW_ACTION {
                            let baseline = json!(access.snapshot(&principal).baseline());
                            if item(&mut socket, &stream_id, &baseline).await.is_err() { return; }
                            access_streams.insert(stream_id);
                            continue;
                        }
                        streams.insert(stream_id.clone());
                        let snapshot = chat.connector_account_snapshot().await;
                        if snapshot != current {
                            current = snapshot;
                            if publish(&mut socket, &streams, &current).await.is_err() { return; }
                        } else if item(&mut socket, &stream_id, &current).await.is_err() { return; }
                    }
                    RequestFrame::Cancel { stream_id } => {
                        streams.remove(&stream_id);
                        access_streams.remove(&stream_id);
                    }
                    RequestFrame::Item { .. } | RequestFrame::End { .. } => {},
                }
            }
            changed = changes.changed(), if !streams.is_empty() => {
                if changed.is_err() { return; }
                let snapshot = chat.connector_account_snapshot().await;
                if snapshot != current {
                    current = snapshot;
                    if publish(&mut socket, &streams, &current).await.is_err() { return; }
                }
            }
        }
    }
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

async fn publish(
    socket: &mut downlink::Socket,
    streams: &BTreeSet<String>,
    value: &Value,
) -> Result<(), ()> {
    for id in streams {
        item(socket, id, value).await?;
    }
    Ok(())
}

async fn item(socket: &mut downlink::Socket, id: &str, value: &Value) -> Result<(), ()> {
    downlink::send_text(
        socket,
        json!({"type":"item","streamId":id,"value":value}).to_string(),
    )
    .await
}

async fn failure(
    socket: &mut downlink::Socket,
    id: &str,
    endpoint: &str,
    code: &str,
    message: &str,
) -> Result<(), ()> {
    downlink::send_text(socket, json!({"type":"error","streamId":id,"error":{
        "code":code,"message":format!("typert gateway: {endpoint}: {message}"),"details":{"endpoint":endpoint}
    }}).to_string()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_frames_require_exact_fields_and_nonempty_ids() {
        for valid in [
            r#"{"type":"open","streamId":"one","endpoint":"connectorAccounts/watch","payload":{"args":{}}}"#,
            r#"{"type":"cancel","streamId":"one"}"#,
            r#"{"type":"item","streamId":"one"}"#,
            r#"{"type":"item","streamId":"one","value":null}"#,
            r#"{"type":"end","streamId":"one"}"#,
        ] {
            assert!(RequestFrame::parse(valid).is_some());
        }
        for invalid in [
            r#"{"type":"cancel","streamId":""}"#,
            r#"{"type":"open","streamId":"one","endpoint":"","payload":{}}"#,
            r#"{"type":"cancel","streamId":"one","payload":{}}"#,
            r#"{"type":"ack","streamId":"one"}"#,
            r#"{"type":"item","streamId":"one","other":0}"#,
        ] {
            assert!(RequestFrame::parse(invalid).is_none());
        }
    }
}
