//! The packaged Web client's downlink-only session and Host event sockets.

use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::{
    body::{Bytes, Incoming},
    upgrade, Request, Response,
};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{sync::broadcast, time::timeout};
use tokio_tungstenite::{
    tungstenite::{
        handshake::server,
        protocol::{frame::coding::CloseCode, CloseFrame, Role, WebSocketConfig},
        Message,
    },
    WebSocketStream,
};

use super::{chat::Chat, web_auth::Peer};

pub(super) type Socket = WebSocketStream<TokioIo<upgrade::Upgraded>>;

pub(super) fn upgrade_socket(
    request: Request<Incoming>,
    host: bool,
    chat: Arc<Chat>,
    owner: Option<Peer>,
) -> Result<Response<Full<Bytes>>, hyper::StatusCode> {
    upgrade_with(request, owner, move |mut socket| async move {
        let (baseline, mut events) = chat.subscribe(host);
        drop(chat);
        for event in baseline {
            if send(&mut socket, event).await.is_err() {
                return;
            }
        }
        loop {
            tokio::select! {
                message = socket.next() => {
                    if !continue_receiving(&mut socket, message).await { break; }
                }
                event = events.recv() => match event {
                    Ok(event) => if send(&mut socket, event).await.is_err() { break },
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = timeout(Duration::from_secs(1), socket.close(Some(CloseFrame { code:CloseCode::Again, reason:"reconnect and refresh history".into() }))).await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    })
}

/// Refuse invalid handshakes before reserving an API peer's only socket.
pub(super) fn valid_upgrade(request: &Request<Incoming>) -> bool {
    server::create_response_with_body(request, Full::<Bytes>::default).is_ok()
}

/// Upgrade an admitted downlink and hand its bounded socket to the stream owner.
pub(super) fn upgrade_with<F>(
    mut request: Request<Incoming>,
    owner: Option<Peer>,
    serve: impl FnOnce(Socket) -> F + Send + 'static,
) -> Result<Response<Full<Bytes>>, hyper::StatusCode>
where
    F: Future<Output = ()> + Send + 'static,
{
    let reply = server::create_response_with_body(&request, Full::default)
        .map_err(|_| hyper::StatusCode::BAD_REQUEST)?;
    let upgrade = upgrade::on(&mut request);
    tokio::spawn(async move {
        let Ok(Ok(transport)) = timeout(Duration::from_secs(5), upgrade).await else {
            return;
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(4096))
            .max_frame_size(Some(4096));
        let socket =
            WebSocketStream::from_raw_socket(TokioIo::new(transport), Role::Server, Some(config))
                .await;
        match owner {
            Some(owner) => tokio::select! {
                biased;
                _ = owner.ended() => {},
                _ = serve(socket) => {},
            },
            None => serve(socket).await,
        }
    });
    Ok(reply)
}

/// Accept WebSocket control frames and stop if the peer sends data to a downlink.
pub(super) async fn continue_receiving(
    socket: &mut Socket,
    message: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
) -> bool {
    match message {
        Some(Ok(Message::Text(_) | Message::Binary(_))) => {
            let _ = timeout(
                Duration::from_secs(1),
                socket.close(Some(CloseFrame {
                    code: CloseCode::Policy,
                    reason: "downlink only".into(),
                })),
            )
            .await;
            false
        }
        Some(Ok(Message::Ping(_))) => matches!(
            timeout(Duration::from_secs(5), socket.flush()).await,
            Ok(Ok(()))
        ),
        Some(Ok(Message::Pong(_))) => true,
        _ => false,
    }
}

async fn send(socket: &mut Socket, mut event: Value) -> Result<(), ()> {
    let rpc_id = event
        .as_object_mut()
        .and_then(|event| event.remove("rpcId"))
        .unwrap_or_else(|| json!(uuid::Uuid::new_v4().to_string()));
    let envelope =
        json!({"type":"server-request","rpcId":rpc_id,"method":event["type"],"payload":event});
    send_text(socket, envelope.to_string()).await
}

pub(super) async fn send_text(socket: &mut Socket, text: String) -> Result<(), ()> {
    timeout(
        Duration::from_secs(5),
        socket.send(Message::Text(text.into())),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())
}
