//! Exercise the native producer, Desktop pipe and renderer frame leases in a real window.

use hydra_desktop_rust::shared_texture_d3d::Device;
use serde_json::{json, Value};
use std::{io, sync::Arc, time::Duration};
use tokio::time::{self, Instant};

use super::shared_texture::{Capabilities, Claim, Hub};

const READY_TIMEOUT: Duration = Duration::from_secs(35);
const FRAME_TIMEOUT: Duration = Duration::from_secs(15);
const SIDE: u32 = 16;

async fn ready(claim: &Claim) -> io::Result<Capabilities> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut reason = "the presentation document did not become ready".to_owned();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, reason));
        }
        match claim
            .capabilities(remaining.min(Duration::from_secs(2)))
            .await
        {
            Ok(capabilities) if capabilities.supported => return Ok(capabilities),
            Ok(capabilities) => {
                if let Some(value) = capabilities.reason {
                    reason = value;
                }
            }
            Err(error) => reason = error.to_string(),
        }
        time::sleep_until(deadline.min(Instant::now() + Duration::from_millis(250))).await;
    }
}

fn nv12(y: u8, u: u8, v: u8) -> Vec<u8> {
    let plane = (SIDE * SIDE) as usize;
    let mut bytes = vec![y; plane];
    for _ in 0..plane / 4 {
        bytes.extend_from_slice(&[u, v]);
    }
    bytes
}

/// Verify frame delivery and read completion through the actual private Desktop connection.
pub(super) async fn run(hub: Arc<Hub>) -> io::Result<Value> {
    let claim = hub.claim()?;
    if hub.claim().err().map(|error| error.kind()) != Some(io::ErrorKind::WouldBlock) {
        return Err(io::Error::other(
            "the native texture claim was not exclusive",
        ));
    }
    let capabilities = ready(&claim).await?;
    let adapter = capabilities.adapter_luid.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "the Desktop compositor reported no adapter",
        )
    })?;
    if claim.adapter_luid(Duration::from_secs(2)).await?.as_deref() != Some(adapter.as_str()) {
        return Err(io::Error::other(
            "the compositor adapter changed before production",
        ));
    }
    let producer = Device::for_adapter(&adapter)?;
    if producer.luid() != adapter {
        return Err(io::Error::other(
            "the texture producer selected a different adapter",
        ));
    }
    let sink = claim.native_sink(Duration::from_secs(2)).await?;
    let mut receipts = Vec::new();
    for (ordinal, color, bytes) in [
        (1, "red", nv12(81, 90, 240)),
        (2, "blue", nv12(41, 240, 110)),
    ] {
        let frame = producer.create(SIDE, SIDE, &bytes)?;
        let pending = sink.present(frame, json!({"ordinal":ordinal}))?;
        let delivered = time::timeout(FRAME_TIMEOUT, pending.delivered())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the renderer did not acknowledge the native frame",
                )
            })?;
        if !delivered {
            return Err(io::Error::other("the renderer refused the native frame"));
        }
        let settled = time::timeout(FRAME_TIMEOUT, pending.settled())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the renderer did not finish reading the native frame",
                )
            })?;
        if !settled {
            return Err(io::Error::other(
                "the renderer invalidated the native frame",
            ));
        }
        receipts.push(json!({"id":pending.id(),"ordinal":ordinal,"color":color,"delivered":true,"settled":true}));
    }
    claim.release();
    claim.release();
    let stale = sink.present(
        producer.create(SIDE, SIDE, &nv12(81, 90, 240))?,
        Value::Null,
    );
    if stale.err().map(|error| error.kind()) != Some(io::ErrorKind::NotConnected) {
        return Err(io::Error::other(
            "a released texture sink admitted another frame",
        ));
    }
    let next = hub.claim()?;
    next.release();
    Ok(json!({
        "supported":true,"adapterLuid":adapter,"format":"NV12","width":SIDE,"height":SIDE,
        "exclusiveClaim":true,"frames":receipts,"idempotentRelease":true,
        "staleSinkRefused":true,"claimReacquired":true
    }))
}
