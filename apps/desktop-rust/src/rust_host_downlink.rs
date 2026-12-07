//! The packaged Web client's downlink-only session and Host event sockets.

use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::{
    body::{Bytes, Incoming},
    upgrade, Request, Response,
};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{sync::broadcast, time::timeout};
use tokio_tungstenite::{
    tungstenite::{
        handshake::server,
        protocol::{frame::coding::CloseCode, CloseFrame, Role, WebSocketConfig},
        Message,
    },
    WebSocketStream,
};

use super::chat::Chat;

pub(super) fn upgrade_socket(
    mut request: Request<Incoming>,
    host: bool,
    chat: Arc<Chat>,
) -> Result<Response<Full<Bytes>>, hyper::StatusCode> {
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
        let mut socket =
            WebSocketStream::from_raw_socket(TokioIo::new(transport), Role::Server, Some(config))
                .await;
        let (baseline, mut events) = chat.subscribe(host);
        drop(chat);
        for event in baseline {
            if send(&mut socket, event).await.is_err() {
                return;
            }
        }
        loop {
            tokio::select! {
                message = socket.next() => match message {
                    Some(Ok(Message::Text(_) | Message::Binary(_))) => {
                        let _ = timeout(Duration::from_secs(1), socket.close(Some(CloseFrame { code:CloseCode::Policy, reason:"downlink only".into() }))).await;
                        break;
                    }
                    Some(Ok(Message::Ping(_))) => {
                        if !matches!(timeout(Duration::from_secs(5), socket.flush()).await, Ok(Ok(()))) { break }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    _ => break,
                },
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
    });
    Ok(reply)
}

async fn send(
    socket: &mut WebSocketStream<TokioIo<upgrade::Upgraded>>,
    event: Value,
) -> Result<(), ()> {
    let envelope = json!({"type":"server-request","rpcId":uuid::Uuid::new_v4().to_string(),"method":event["type"],"payload":event});
    timeout(
        Duration::from_secs(5),
        socket.send(Message::Text(envelope.to_string().into())),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())
}
