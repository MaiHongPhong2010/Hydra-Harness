//! Local, same-origin streams of snapshot changes over the client Remote protocol.

use super::{chat::Chat, response, Bytes, HostBody, Method, Request, Response, StatusCode, Value};
use futures_util::{stream, StreamExt};
use http_body_util::{BodyExt, Limited, StreamBody};
use hyper::{
    body::{Frame, Incoming},
    header::{self, HeaderValue},
};
use std::{io, sync::Arc, time::Duration};
use tokio::time::{self, Instant, MissedTickBehavior};

pub(super) const ACCOUNTS: &str = "/api/connectorAccounts/watch";
const HEARTBEAT: Duration = Duration::from_secs(2);

/// Subscribe before reading the baseline so a concurrent change cannot be lost.
pub(super) async fn watch(chat: &Arc<Chat>, request: Request<Incoming>) -> Response<HostBody> {
    if request.method() != Method::POST {
        return response(StatusCode::METHOD_NOT_ALLOWED);
    }
    if request.uri().query().is_some()
        || Limited::new(request.into_body(), 0)
            .collect()
            .await
            .is_err()
    {
        return response(StatusCode::BAD_REQUEST);
    }
    follow(chat, chat.watch_connector_accounts(), |chat| async move {
        chat.connector_account_snapshot().await
    })
    .await
}

async fn follow<T, F, Fut>(
    chat: &Arc<Chat>,
    changes: tokio::sync::watch::Receiver<T>,
    read: F,
) -> Response<HostBody>
where
    T: Send + Sync + 'static,
    F: Fn(Arc<Chat>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Value> + Send + 'static,
{
    let current = read(Arc::clone(chat)).await;
    let first = frame(&current);
    let mut ticker = time::interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let updates = stream::unfold(
        (Arc::clone(chat), changes, current, ticker, read),
        |(chat, mut changes, mut current, mut ticker, read)| async move {
            let next = loop {
                tokio::select! {
                    changed = changes.changed() => {
                        changed.ok()?;
                        let snapshot = read(Arc::clone(&chat)).await;
                        if snapshot != current {
                            current = snapshot;
                            break frame(&current);
                        }
                    }
                    _ = ticker.tick() => break Frame::data(Bytes::from_static(b"\n")),
                }
            };
            Some((
                Ok::<_, io::Error>(next),
                (chat, changes, current, ticker, read),
            ))
        },
    );
    let frames = stream::iter([Ok(first)]).chain(updates);
    let mut reply = Response::new(StreamBody::new(frames).boxed_unsync());
    reply.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    reply
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply
}

fn frame(snapshot: &Value) -> Frame<Bytes> {
    Frame::data(Bytes::from(format!("{snapshot}\n")))
}
