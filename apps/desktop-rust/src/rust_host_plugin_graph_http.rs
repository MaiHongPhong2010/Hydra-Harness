//! Publish the effective Web contribution graph over the existing client HMR protocol.

use super::{
    client_bundle_revisions::Catalog, creation_client, downlink, native_plugins::WebPluginStates,
    native_surfaces::Document, response, web_auth::Peer, Bytes, HostBody,
};
use futures_util::{stream, StreamExt};
use http_body_util::{BodyExt, StreamBody};
use hyper::{
    body::{Frame, Incoming},
    header, Request, Response, StatusCode,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io, sync::Arc, time::Duration};
use tokio::{
    sync::watch,
    time::{self, Instant, MissedTickBehavior},
};

pub(super) const PATH: &str = "/plugins/events";
const HEARTBEAT: Duration = Duration::from_secs(2);

/// Send the current and subsequent effective graphs using the Node client's SSE protocol.
pub(super) fn follow(
    document: Arc<Document>,
    updates: watch::Receiver<WebPluginStates>,
    head: bool,
) -> Response<HostBody> {
    let mut reply = if head {
        response(StatusCode::OK)
    } else {
        let follower = Follower::new(document, updates);
        let baseline = sse_frame(graph_frame(&follower.graph));
        let mut ticker = time::interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let increments = stream::unfold(
            (follower, ticker),
            |(mut follower, mut ticker)| async move {
                let frames = tokio::select! {
                    changed = follower.changed() => {
                        let previous = changed?;
                        let mut frames = vec![sse_frame(graph_frame(&follower.graph))];
                        frames.extend(rebuilt_hints(&previous, &follower.graph).map(sse_frame));
                        frames
                    }
                    _ = ticker.tick() => vec![Frame::data(Bytes::from_static(b": heartbeat\n\n"))],
                };
                Some((frames, (follower, ticker)))
            },
        )
        .flat_map(|frames| stream::iter(frames.into_iter().map(Ok::<_, io::Error>)));
        let frames = stream::iter([Ok(baseline)]).chain(increments);
        Response::new(StreamBody::new(frames).boxed_unsync())
    };
    let headers = reply.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    reply
}

/// Give the native browser a graph downlink outside the HTTP request pool.
pub(super) fn upgrade(
    request: Request<Incoming>,
    document: Arc<Document>,
    updates: watch::Receiver<WebPluginStates>,
    owner: Option<Peer>,
) -> Response<HostBody> {
    downlink::upgrade_with(request, owner, move |mut socket| async move {
        let mut follower = Follower::new(document, updates);
        if downlink::send_text(&mut socket, graph_frame(&follower.graph).to_string())
            .await
            .is_err()
        {
            return;
        }
        loop {
            tokio::select! {
                changed = follower.changed() => {
                    if changed.is_none()
                        || downlink::send_text(&mut socket, graph_frame(&follower.graph).to_string()).await.is_err()
                    {
                        break;
                    }
                }
                message = socket.next() => {
                    if !downlink::continue_receiving(&mut socket, message).await { break; }
                }
            }
        }
    })
    .map(|reply| reply.map(super::box_body))
    .unwrap_or_else(response)
}

struct Follower {
    document: Arc<Document>,
    updates: watch::Receiver<WebPluginStates>,
    bundles: watch::Receiver<Arc<Catalog>>,
    creators: Option<watch::Receiver<Arc<creation_client::Catalog>>>,
    graph: Value,
}

impl Follower {
    fn new(document: Arc<Document>, mut updates: watch::Receiver<WebPluginStates>) -> Self {
        let bundles = document.bundles.subscribe();
        let creators = document
            .creators
            .as_ref()
            .map(|revisions| revisions.subscribe());
        let graph = project(&document, *updates.borrow_and_update());
        Self {
            document,
            updates,
            bundles,
            creators,
            graph,
        }
    }

    async fn changed(&mut self) -> Option<Value> {
        loop {
            tokio::select! {
                updated = self.updates.changed() => updated.ok()?,
                updated = self.bundles.changed() => updated.ok()?,
                updated = async {
                    match self.creators.as_mut() {
                        Some(creators) => creators.changed().await,
                        None => std::future::pending().await,
                    }
                } => updated.ok()?,
            }
            let next = project(&self.document, *self.updates.borrow_and_update());
            if next != self.graph {
                return Some(std::mem::replace(&mut self.graph, next));
            }
        }
    }
}

fn project(document: &Document, states: WebPluginStates) -> Value {
    document
        .graph(Some(states), true)
        .expect("admitted Web graph has HMR")
}

fn graph_frame(graph: &Value) -> Value {
    json!({"type":"graph","graph":graph})
}

fn rebuilt_hints<'a>(previous: &'a Value, current: &'a Value) -> impl Iterator<Item = Value> + 'a {
    let prior: BTreeMap<_, _> = revisions(previous).collect();
    revisions(current).filter_map(move |(id, rev)| {
        prior
            .get(id)
            .is_some_and(|old| *old != rev)
            .then(|| json!({"type":"rebuilt","id":id,"rev":rev}))
    })
}

fn revisions(graph: &Value) -> impl Iterator<Item = (&str, &str)> {
    graph["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["id"].as_str()?, entry["rev"].as_str()?)))
}

fn sse_frame(frame: Value) -> Frame<Bytes> {
    Frame::data(Bytes::from(format!("data: {frame}\n\n")))
}
