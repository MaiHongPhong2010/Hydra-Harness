//! Native implementation of the session-scoped `todo_write` tool.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, io};

pub(super) const NAME: &str = "todo_write";
pub(super) const NAMESPACE: &str = "tool-todo";

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    pub allow_parallel_in_progress: bool,
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        if !value.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid tool-todo settings",
            ));
        }
        serde_json::from_value(value.clone())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid tool-todo settings"))
    }

    pub fn defaults() -> Value {
        json!({"allowParallelInProgress":false})
    }

    pub fn schema() -> Value {
        json!({"allowParallelInProgress":{"type":"boolean"}})
    }
}
const STATUSES: [&str; 6] = [
    "pending",
    "in_progress",
    "completed",
    "blocked",
    "failed",
    "cancelled",
];

pub(super) fn schema(config: &Config) -> Value {
    let active = if config.allow_parallel_in_progress {
        "While work can proceed, mark active tasks `in_progress`; several only for concurrent work. "
    } else {
        "While work can proceed, keep exactly one todo `in_progress`. "
    };
    let description = format!(
        "Replace the current task list with the ENTIRE todos array on each call. \
         Plan concrete steps before multi-step work; skip trivial tasks. \
         {active}\
         Mark `completed` only after verifying the outcome. Use `blocked` for missing prerequisites, \
         `failed` for unsuccessful attempts, `cancelled` for abandoned work; put the reason in content. \
         Keep statuses consistent with deliverables and the final answer."
    );
    json!({"name":NAME,"description":description,
        "parameters":{"type":"object","additionalProperties":false,"required":["todos"],"properties":{
            "todos":{"type":"array","description":"The COMPLETE task list, replacing any previous list.","items":{"type":"object","additionalProperties":false,"required":["content","status"],
                "properties":{"content":{"type":"string","description":"What the task is — a short imperative line."},"status":{"type":"string","enum":STATUSES,
                    "description":"pending (not started) | in_progress (now) | completed (verified done) | blocked (missing prerequisite) | failed (unsuccessful) | cancelled (abandoned)."}}}}}}})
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

pub(super) fn execute(arguments: &str, config: &Config) -> Result<(Value, String), &'static str> {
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
    if !config.allow_parallel_in_progress && active > 1 {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parallel() -> Value {
        json!({"todos":[{"content":" first task ","status":"in_progress"},{"content":"second task","status":"in_progress"}]})
    }

    #[test]
    fn only_an_explicit_true_policy_accepts_parallel_active_tasks() {
        let input = parallel().to_string();
        for value in [json!({}), Config::defaults()] {
            let config = Config::parse(&value).unwrap();
            assert!(!config.allow_parallel_in_progress);
            assert_eq!(
                execute(&input, &config),
                Err("At most one task can be in_progress")
            );
            let description = schema(&config)["description"].as_str().unwrap().to_owned();
            assert!(description.contains("keep exactly one todo `in_progress`"));
            assert!(!description.contains("several only for concurrent work"));
        }
        let config = Config::parse(&json!({"allowParallelInProgress":true})).unwrap();
        let (todos, text) = execute(&input, &config).unwrap();
        assert_eq!(
            todos,
            json!([{"content":"first task","status":"in_progress"},{"content":"second task","status":"in_progress"}])
        );
        assert_eq!(
            text,
            "Updated todo list: 0 pending, 2 in progress, 0 completed."
        );
        let description = schema(&config)["description"].as_str().unwrap().to_owned();
        assert!(description.contains("several only for concurrent work"));
        assert!(!description.contains("exactly one todo"));
    }

    #[test]
    fn malformed_configuration_and_todo_items_remain_rejected() {
        for value in [
            json!(null),
            json!([]),
            json!({"unknown":true}),
            json!({"allowParallelInProgress":1}),
            json!({"allowParallelInProgress":"true"}),
            json!({"allowParallelInProgress":null}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        for config in [
            Config::default(),
            Config {
                allow_parallel_in_progress: true,
            },
        ] {
            for input in [
                json!({"todos":[{"content":" ","status":"pending"}]}),
                json!({"todos":[{"content":"same","status":"pending"},{"content":" same ","status":"completed"}]}),
                json!({"todos":[{"content":"item","status":"unknown"}]}),
                json!({"todos":[{"content":"item","status":"pending","id":"extra"}]}),
            ] {
                assert!(execute(&input.to_string(), &config).is_err(), "{input}");
            }
        }
    }
}
