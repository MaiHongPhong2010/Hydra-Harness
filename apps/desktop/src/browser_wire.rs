//! Browser frames shared by the Desktop supervisor and the Rust Host.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PREFIX: &str = "HYDRA_DESKTOP_BRIDGE:";
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
struct Frame<T> {
    token: T,
    message: Value,
}

pub fn encode(token: &str, message: Value) -> Option<Vec<u8>> {
    let encoded = serde_json::to_vec(&Frame { token, message }).ok()?;
    (encoded.len() <= MAX_BYTES).then_some(encoded)
}

pub fn decode(token: &str, encoded: &[u8]) -> Option<Value> {
    if encoded.len() > MAX_BYTES {
        return None;
    }
    let frame: Frame<String> = serde_json::from_slice(encoded).ok()?;
    (frame.token == token).then_some(frame.message)
}
