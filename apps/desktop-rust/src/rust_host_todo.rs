//! Native implementation of the session-scoped `todo_write` tool.

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) const NAME: &str = "todo_write";
const STATUSES: [&str; 6] = [
    "pending",
    "in_progress",
    "completed",
    "blocked",
    "failed",
    "cancelled",
];

pub(super) fn schema() -> Value {
    json!({"name":NAME,"description":"Replace the current task list with the entire todos array. Keep at most one task in progress.",
        "parameters":{"type":"object","additionalProperties":false,"required":["todos"],"properties":{
            "todos":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["content","status"],
                "properties":{"content":{"type":"string"},"status":{"type":"string","enum":STATUSES}}}}}}})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    todos: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    content: String,
    status: String,
}

pub(super) fn execute(name: &str, arguments: &str) -> Result<(Value, String), &'static str> {
    if name != NAME {
        return Err("Tool is not available in the Rust Host");
    }
    let input: Input =
        serde_json::from_str(arguments).map_err(|_| "Invalid todo_write arguments")?;
    let mut seen = HashSet::new();
    let mut counts = [0; 6];
    let mut list = Vec::new();
    for item in &input.todos {
        let content = item.content.trim();
        if content.is_empty() || !seen.insert(content) {
            return Err("Todo content must be non-empty and unique");
        }
        let status = STATUSES
            .iter()
            .position(|status| *status == item.status)
            .ok_or("Invalid todo status")?;
        counts[status] += 1;
        list.push(json!({"content":content,"status":item.status}));
    }
    let [pending, active, completed, blocked, failed, cancelled] = counts;
    if active > 1 {
        return Err("At most one task can be in_progress");
    }
    let mut message = format!(
        "Updated todo list: {pending} pending, {active} in progress, {completed} completed"
    );
    if blocked + failed + cancelled > 0 {
        message.push_str(&format!(
            ", {blocked} blocked, {failed} failed, {cancelled} cancelled"
        ));
    }
    message.push('.');
    Ok((json!(list), message))
}
