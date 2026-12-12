//! Model-facing schema for Web session message delivery.

use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const NAME: &str = "session_send_message";

pub(super) fn schema() -> Value {
    json!({
        "name":NAME,
        "description":"Send a message to an independent session. Use this tool only when the user explicitly asks you to send a message to another session.",
        "parameters":{
            "type":"object",
            "properties":{
                "session_id":{"type":"string","description":"The target session ID."},
                "message":{"type":"string","description":"Nonblank message to deliver."}
            },
            "required":["session_id","message"],
            "additionalProperties":false
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Arguments {
    pub session_id: String,
    pub message: String,
}

pub(super) fn call_view(event: &Value) -> Option<Value> {
    if event["type"] != "tool/call" || event["data"]["name"] != NAME {
        return None;
    }
    let args: Arguments = serde_json::from_str(event["data"]["arguments"].as_str()?).ok()?;
    Some(json!({
        "for":"call",
        "view":{
            "card":"generic",
            "kind":"other",
            "title":"Send message",
            "rawInput":args.session_id,
            "content":[{"type":"text","text":args.message}]
        }
    }))
}
