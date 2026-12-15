//! Project the same media cards from committed events for live and reopened chats.

use serde_json::{json, Value};

pub(super) fn call(event: &Value) -> Option<Value> {
    if event["type"] != "tool/call" {
        return None;
    }
    let name = event["data"]["name"].as_str()?;
    let arguments: Value = serde_json::from_str(event["data"]["arguments"].as_str()?).ok()?;
    super::media::call_view(name, &arguments).map(|view| json!({"for":"call","view":view}))
}

pub(super) fn result(event: &Value, call: &Value) -> Option<Value> {
    if event["type"] != "tool/result" {
        return None;
    }
    let name = call["data"]["name"].as_str()?;
    let arguments: Value = serde_json::from_str(call["data"]["arguments"].as_str()?).ok()?;
    super::media::result_view(name, &arguments, &event["data"]["meta"])
        .map(|view| json!({"for":"result","view":view}))
}
