//! Model Schedule tools from DeepSeek da0d9842537f4ce472691d53ad9467eaa5a0b0a8.
//! Recurrence interpretation and delivery remain owned by the Schedule service.

use serde_json::{json, Map, Value};
use std::fmt;

pub(super) const MIN_EVERY_INTERVAL_SECONDS: u64 = 60;
pub(super) const DEFAULT_LIST_LIMIT: u64 = 100;
pub(super) const MAX_LIST_LIMIT: u64 = 500;
pub(super) const MAX_TITLE_LENGTH: usize = 120;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub(super) const GUIDANCE: &str = "Only create or modify scheduled tasks at the user's explicit request; prior explicit user authorization for the running scheduled task remains valid.";
const TITLE_HELP: &str = "Task name of at most 120 characters in the user's language: action plus object. Omit timing, status, ids, and bracketed suffixes.";
const RRULE_HELP: &str = "Supported RFC 5545 subset: one DTSTART line, a newline, and one RRULE line. DTSTART ends in Z for UTC or carries TZID with an IANA time zone; a fixed offset such as UTC+5 is Etc/GMT-5, with the sign reversed. DTSTART must name an existing local time. A TZID rule keeps local clock time across daylight-saving changes; generated nonexistent local times are skipped, and repeated ones occur once, at the earlier instant. DTSTART may be in the past; delivery starts with the first occurrence after creation. A one-time delivery is RRULE:FREQ=DAILY;COUNT=1. No SECONDLY; BYSECOND takes one value. COUNT is at most 1000; use UNTIL for longer rules. MINUTELY and HOURLY accept no BY parts, so select clock times with DAILY or WEEKLY plus BYHOUR and BYMINUTE. BYMONTHDAY and ordinal BYDAY require MONTHLY or YEARLY; BYYEARDAY and BYWEEKNO require YEARLY. Ordinal BYDAY cannot combine with BYWEEKNO. Each FREQ period allows at most 10080 candidates before BYSETPOS, which accepts at most 31 values. UNTIL is a UTC instant ending in Z. Example: \"DTSTART;TZID=Asia/Singapore:20260901T080000\\nRRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1\"";
const PATCH_FIELDS: [&str; 5] = ["title", "prompt", "rrule", "target", "active"];
const CALLER_ERRORS: [&str; 2] = ["subagent_session", "internal_error"];
const CREATE_ERRORS: [&str; 7] = [
    "invalid_prompt",
    "invalid_rule",
    "invalid_time_zone",
    "not_future",
    "frequency_too_high",
    "subagent_session",
    "internal_error",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tool {
    Create,
    List,
    View,
    Edit,
}

impl Tool {
    pub const ALL: [Self; 4] = [Self::Create, Self::List, Self::View, Self::Edit];

    pub fn name(self) -> &'static str {
        match self {
            Self::Create => "schedule_create",
            Self::List => "schedule_list",
            Self::View => "schedule_view",
            Self::Edit => "schedule_edit",
        }
    }

    #[cfg(test)]
    fn is_concurrency_safe(self) -> bool {
        matches!(self, Self::List | Self::View)
    }

    pub fn schema(self, new_session_interval_seconds: u64) -> Value {
        let target = json!({"type":"string","enum":["this_session","new_once","new"],"description":target_help(new_session_interval_seconds)});
        let (description, properties, required) = match self {
            Self::Create => (
                "Create a scheduled task. At each occurrence of rrule, prompt is delivered to the target session as a scheduled message from the user. The result includes the task id and the next occurrence as scheduledAt in UTC and scheduledAtLocal in the zone of rrule. After downtime, only the latest missed occurrence is delivered. Delivery can repeat after a crash.",
                json!({"title":{"type":"string","description":TITLE_HELP},"prompt":{"type":"string","description":"Instruction delivered at each occurrence."},"rrule":{"type":"string","description":RRULE_HELP},"target":target}), json!(["title","prompt","rrule","target"])),
            Self::List => (
                "List scheduled tasks, including tasks created from other sessions. Active tasks come first, ordered by scheduledAt.",
                json!({"active":{"type":"boolean","description":"true for active tasks only; false for paused and ended tasks only; omitted for all tasks."},"limit":{"type":"integer","description":"Page size from 1 to 500; defaults to 100."},"offset":{"type":"integer","description":"Number of tasks to skip; defaults to 0."}}), json!([])),
            Self::View => ("View one scheduled task by id.", json!({"id":{"type":"string","description":"Task id."}}), json!(["id"])),
            Self::Edit => (
                "Update, pause, resume, or delete one scheduled task by id. Deleting does not retract queued messages.",
                json!({
                    "id":{"type":"string","description":"Task id."},
                    "action":{"type":"string","enum":["update","delete"],"description":"update applies the provided fields, at least one; delete removes the task."},
                    "title":{"type":"string","description":TITLE_HELP},
                    "prompt":{"type":"string","description":"New instruction delivered at each occurrence."},
                    "rrule":{"type":"string","description":"New recurrence in the schedule_create rrule format."},
                    "target":{"type":"string","enum":["this_session","new_once","new"],"description":"Omit to retain the destination and its creation settings. Providing target replaces them; new_once reserves a different Session. New targets capture this Session's working directory and preset. Choices are the same as schedule_create."},
                    "active":{"type":"boolean","description":"false pauses the task; true resumes only if its timing has a future occurrence. Otherwise provide a new rrule."},
                    "expectedUpdatedAt":{"type":"string","description":"updatedAt from the latest result that returned this task; if the task changed after that result, the result is schedule_conflict and nothing changes."}
                }), json!(["id","action"])),
        };
        json!({"name":self.name(),"description":description,"parameters":{"type":"object","additionalProperties":true,"properties":properties,"required":required}})
    }

    pub fn parse(self, arguments: &str) -> Result<Action, Error> {
        let value: Value = serde_json::from_str(arguments).map_err(|_| Error::arguments())?;
        let fields = value.as_object().ok_or_else(Error::arguments)?;
        Ok(match self {
            Self::Create => Action::Create(Create {
                title: title(text(fields, "title")?)?,
                prompt: prompt(text(fields, "prompt")?)?,
                rrule: text(fields, "rrule")?.into(),
                target: target(text(fields, "target")?)?,
            }),
            Self::List => {
                let limit = optional_integer(fields, "limit")?;
                let offset = optional_integer(fields, "offset")?;
                if limit.is_some_and(|limit| limit == 0 || limit > MAX_LIST_LIMIT) {
                    return Err(Error::input(
                        "invalid_rule",
                        "limit must be an integer from 1 through 500.",
                    ));
                }
                Action::List(List {
                    active: optional_bool(fields, "active")?,
                    limit,
                    offset,
                })
            }
            Self::View => Action::View {
                id: text(fields, "id")?.into(),
            },
            Self::Edit => {
                let id = text(fields, "id")?.to_owned();
                let expected_updated_at = optional_text(fields, "expectedUpdatedAt")?;
                let mut patch = Patch {
                    title: optional_text(fields, "title")?,
                    prompt: optional_text(fields, "prompt")?,
                    rrule: optional_text(fields, "rrule")?,
                    target: optional_text(fields, "target")?
                        .map(|value| target(&value))
                        .transpose()?,
                    active: optional_bool(fields, "active")?,
                };
                let action = match text(fields, "action")? {
                    "delete" => {
                        if PATCH_FIELDS.iter().any(|key| fields.contains_key(*key)) {
                            return Err(Error::input(
                                "invalid_selector",
                                "delete accepts only id, action, and expectedUpdatedAt.",
                            ));
                        }
                        Edit::Delete {
                            id,
                            expected_updated_at,
                        }
                    }
                    "update" => {
                        if !PATCH_FIELDS.iter().any(|key| fields.contains_key(*key)) {
                            return Err(Error::input("invalid_selector", "update requires at least one of title, prompt, rrule, target, or active."));
                        }
                        patch.title = patch.title.map(|value| title(&value)).transpose()?;
                        patch.prompt = patch.prompt.map(|value| prompt(&value)).transpose()?;
                        Edit::Update {
                            id,
                            patch,
                            expected_updated_at,
                        }
                    }
                    _ => return Err(Error::arguments()),
                };
                Action::Edit(action)
            }
        })
    }

    pub fn output_schema(self) -> Value {
        let task = task_schema();
        let missing = object(
            json!({"id":{"type":"string"},"code":{"type":"string","const":"schedule_not_found"}}),
            &["id", "code"],
        );
        let branches = match self {
            Self::Create => vec![task, error_schema(&CREATE_ERRORS)],
            Self::List => vec![
                object(
                    json!({"items":{"type":"array","items":task},"shown":{"type":"integer"},"total":{"type":"integer"},"limit":{"type":"integer"},"offset":{"type":"integer"}}),
                    &["items", "shown", "total", "limit", "offset"],
                ),
                error_schema(&["invalid_rule", "subagent_session", "internal_error"]),
            ],
            Self::View => vec![task, missing, error_schema(&CALLER_ERRORS)],
            Self::Edit => vec![
                task,
                object(
                    json!({"id":{"type":"string"},"deleted":{"type":"boolean","const":true}}),
                    &["id", "deleted"],
                ),
                missing,
                object(
                    json!({"id":{"type":"string"},"code":{"type":"string","const":"schedule_conflict"}}),
                    &["id", "code"],
                ),
                error_schema(&[
                    "invalid_selector",
                    "invalid_prompt",
                    "invalid_rule",
                    "invalid_time_zone",
                    "not_future",
                    "frequency_too_high",
                    "subagent_session",
                    "internal_error",
                ]),
            ],
        };
        json!({"oneOf":branches})
    }

    pub fn present_call(self, arguments: &Value) -> Value {
        let (title, kind, raw) = match self {
            Self::Create => ("Create scheduled task", "other", arguments.get("title")),
            Self::List => ("List scheduled tasks", "read", None),
            Self::View => ("View scheduled task", "read", arguments.get("id")),
            Self::Edit => (
                if arguments["action"] == "delete" {
                    "Delete scheduled task"
                } else {
                    "Edit scheduled task"
                },
                "other",
                arguments.get("id"),
            ),
        };
        let mut view = json!({"card":"generic","title":title,"kind":kind});
        if let Some(raw) = raw {
            view["rawInput"] = raw.clone();
        }
        view
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Action {
    Create(Create),
    List(List),
    View { id: String },
    Edit(Edit),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Create {
    pub title: String,
    pub prompt: String,
    pub rrule: String,
    pub target: Target,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct List {
    pub active: Option<bool>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Edit {
    Update {
        id: String,
        patch: Patch,
        expected_updated_at: Option<String>,
    },
    Delete {
        id: String,
        expected_updated_at: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Patch {
    pub title: Option<String>,
    pub prompt: Option<String>,
    pub rrule: Option<String>,
    pub target: Option<Target>,
    pub active: Option<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Target {
    ThisSession,
    NewOnce,
    New,
}

impl Action {
    /// Resolve destinations using the calling Agent's trusted context, never model-supplied context fields.
    pub fn management_request(
        &self,
        session_id: &str,
        cwd: Option<&str>,
        agent_preset: Option<&str>,
    ) -> Value {
        let destination = |target: Target| match target {
            Target::ThisSession => json!({"kind":"session","sessionId":session_id}),
            Target::NewOnce | Target::New => {
                let mut create = json!({});
                if let Some(cwd) = cwd {
                    create["cwd"] = json!(cwd);
                }
                if let Some(preset) = agent_preset {
                    create["agentPreset"] = json!(preset);
                }
                json!({"kind":if target == Target::NewOnce {"new_once"} else {"new"},"create":create})
            }
        };
        match self {
            Self::Create(request) => {
                json!({"title":request.title,"prompt":request.prompt,"timing":{"kind":"rrule","rrule":request.rrule},"target":destination(request.target)})
            }
            Self::List(request) => {
                let mut fields = json!({});
                if let Some(active) = request.active {
                    fields["active"] = json!(active);
                }
                if let Some(limit) = request.limit {
                    fields["limit"] = json!(limit);
                }
                if let Some(offset) = request.offset {
                    fields["offset"] = json!(offset);
                }
                fields
            }
            Self::View { id } => json!({"id":id}),
            Self::Edit(edit) => {
                let (id, expected, mut request) = match edit {
                    Edit::Delete {
                        id,
                        expected_updated_at,
                    } => (id, expected_updated_at, json!({"action":"delete"})),
                    Edit::Update {
                        id,
                        patch,
                        expected_updated_at,
                    } => {
                        let mut fields = json!({});
                        if let Some(title) = &patch.title {
                            fields["title"] = json!(title);
                        }
                        if let Some(prompt) = &patch.prompt {
                            fields["prompt"] = json!(prompt);
                        }
                        if let Some(rrule) = &patch.rrule {
                            fields["timing"] = json!({"kind":"rrule","rrule":rrule});
                        }
                        if let Some(target) = patch.target {
                            fields["target"] = destination(target);
                        }
                        if let Some(active) = patch.active {
                            fields["active"] = json!(active);
                        }
                        (
                            id,
                            expected_updated_at,
                            json!({"action":"update","patch":fields}),
                        )
                    }
                };
                request["id"] = json!(id);
                if let Some(expected) = expected {
                    request["expectedUpdatedAt"] = json!(expected);
                }
                request
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
}

impl Error {
    fn arguments() -> Self {
        Self::input("INVALID_ARGS", "Invalid schedule tool arguments.")
    }
    fn input(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
    pub fn value(self) -> Value {
        json!({"code":self.code,"message":self.message})
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message)
    }
}
impl std::error::Error for Error {}

fn text<'a>(fields: &'a Map<String, Value>, key: &str) -> Result<&'a str, Error> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(Error::arguments)
}
fn optional_text(fields: &Map<String, Value>, key: &str) -> Result<Option<String>, Error> {
    fields
        .get(key)
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(Error::arguments)
        })
        .transpose()
}
fn optional_bool(fields: &Map<String, Value>, key: &str) -> Result<Option<bool>, Error> {
    fields
        .get(key)
        .map(|value| value.as_bool().ok_or_else(Error::arguments))
        .transpose()
}
fn optional_integer(fields: &Map<String, Value>, key: &str) -> Result<Option<u64>, Error> {
    fields
        .get(key)
        .map(|value| {
            let number = value.as_f64().ok_or_else(Error::arguments)?;
            if !number.is_finite() || number.fract() != 0.0 {
                return Err(Error::arguments());
            }
            value
                .as_u64()
                .filter(|value| *value <= MAX_SAFE_INTEGER)
                .or_else(|| {
                    value
                        .as_f64()
                        .filter(|value| {
                            value.is_finite()
                                && *value >= 0.0
                                && value.fract() == 0.0
                                && *value <= MAX_SAFE_INTEGER as f64
                        })
                        .map(|value| value as u64)
                })
                .ok_or_else(|| {
                    Error::input(
                        "invalid_rule",
                        "Schedule pagination requires non-negative safe integers.",
                    )
                })
        })
        .transpose()
}
fn title(value: &str) -> Result<String, Error> {
    let value = value.trim();
    if value.is_empty() || value.encode_utf16().count() > MAX_TITLE_LENGTH {
        return Err(Error::input(
            "invalid_prompt",
            "title must be non-empty and at most 120 characters.",
        ));
    }
    Ok(value.into())
}
fn prompt(value: &str) -> Result<String, Error> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::input(
            "invalid_prompt",
            "prompt must be non-empty after trimming.",
        ));
    }
    Ok(value.into())
}
fn target(value: &str) -> Result<Target, Error> {
    match value {
        "this_session" => Ok(Target::ThisSession),
        "new_once" => Ok(Target::NewOnce),
        "new" => Ok(Target::New),
        _ => Err(Error::arguments()),
    }
}

fn target_help(seconds: u64) -> String {
    let spacing = if seconds <= MIN_EVERY_INTERVAL_SECONDS {
        String::new()
    } else if seconds % 60 == 0 {
        format!(", at most once every {} minutes", seconds / 60)
    } else {
        format!(", at most once every {seconds} seconds")
    };
    format!("this_session delivers to this session; new_once delivers to the same new session every time, opened at the first delivery; new opens a different new session for every delivery{spacing}. New sessions use this session's working directory and preset. With this_session or new_once, a delivery waits until the previous one finishes, and only the latest occurrence that passed meanwhile is delivered. Use this_session for reminders and for follow-ups to this conversation; use new_once or new for independent work, such as a recurring report, and whenever the user asks for a new conversation.")
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}
fn error_schema(codes: &[&str]) -> Value {
    object(
        json!({"code":{"type":"string","enum":codes},"message":{"type":"string"}}),
        &["code", "message"],
    )
}
fn task_schema() -> Value {
    let create = object(
        json!({"cwd":{"type":"string"},"agentPreset":{"type":"string"}}),
        &[],
    );
    let target = json!({"oneOf":[
        object(json!({"kind":{"type":"string","const":"session"},"sessionId":{"type":"string"}}), &["kind","sessionId"]),
        object(json!({"kind":{"type":"string","const":"new_once"},"sessionId":{"type":"string"},"create":create}), &["kind","sessionId","create"]),
        object(json!({"kind":{"type":"string","const":"new"},"create":create}), &["kind","create"])
    ]});
    let base = json!({"id":{"type":"string"},"title":{"type":"string"},"prompt":{"type":"string"},"scheduledAt":{"type":"string"},"scheduledAtLocal":{"type":"string"},"target":target,"status":{"type":"string","enum":["active","paused","ended"]},"updatedAt":{"type":"string"},"lastDelivery":object(json!({"scheduledAt":{"type":"string"},"deliveredAt":{"type":"string"},"targetSessionId":{"type":"string"}}), &["scheduledAt","deliveredAt","targetSessionId"])});
    let mut branches = Vec::new();
    for (kind, extra) in [
        ("rrule", json!({"rrule":{"type":"string"}})),
        (
            "cron",
            json!({"expression":{"type":"string"},"timeZone":{"type":"string"}}),
        ),
        ("every", json!({"everySeconds":{"type":"integer"}})),
        ("after", json!({"afterSeconds":{"type":"integer"}})),
        ("at", json!({})),
        (
            "daily",
            json!({"time":{"type":"string"},"timeZone":{"type":"string"}}),
        ),
        (
            "weekly",
            json!({"time":{"type":"string"},"timeZone":{"type":"string"},"weekdays":{"type":"array","items":{"type":"integer"}}}),
        ),
    ] {
        let mut properties = base.as_object().expect("task properties").clone();
        properties.insert("kind".into(), json!({"type":"string","const":kind}));
        properties.extend(extra.as_object().expect("timing properties").clone());
        let mut required = vec![
            "id",
            "title",
            "prompt",
            "scheduledAt",
            "scheduledAtLocal",
            "target",
            "status",
            "kind",
        ];
        required.extend(
            extra
                .as_object()
                .expect("timing properties")
                .keys()
                .map(String::as_str),
        );
        branches.push(object(Value::Object(properties), &required));
    }
    json!({"oneOf":branches})
}

/// Keep model timing and management fields while withholding Host execution bookkeeping.
pub(super) fn project_task(task: &Value, scheduled_at_local: &str) -> Value {
    let mut projected = task.clone();
    if let Some(fields) = projected.as_object_mut() {
        for key in [
            "involvedSessionIds",
            "createdAt",
            "executionActive",
            "deliveryFloorEndsAt",
        ] {
            fields.remove(key);
        }
        fields.insert("scheduledAtLocal".into(), json!(scheduled_at_local));
        if let Some(delivery) = fields
            .get_mut("lastDelivery")
            .and_then(Value::as_object_mut)
        {
            delivery.retain(|key, _| {
                ["scheduledAt", "deliveredAt", "targetSessionId"].contains(&key.as_str())
            });
        }
    }
    projected
}

pub(super) fn render(value: &Value) -> String {
    value.to_string()
}

/// Rebuild the pending Schedule card from the committed call on both live and replay paths.
pub(super) fn call_view(event: &Value) -> Option<Value> {
    if event["type"] != "tool/call" {
        return None;
    }
    let tool = Tool::ALL
        .into_iter()
        .find(|tool| event["data"]["name"] == tool.name())?;
    let arguments = serde_json::from_str::<Value>(event["data"]["arguments"].as_str()?).ok()?;
    arguments.as_object()?;
    Some(json!({"for":"call","view":tool.present_call(&arguments)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    const RULE: &str = "DTSTART:20260916T010000Z\nRRULE:FREQ=DAILY";

    #[test]
    fn creation_uses_rrule_and_trusted_context_for_each_destination() {
        for (choice, kind) in [
            ("this_session", "session"),
            ("new_once", "new_once"),
            ("new", "new"),
        ] {
            let args = json!({"title":"  Queue check  ","prompt":"  Check the queue  ","rrule":RULE,"target":choice,"cwd":"untrusted","agentPreset":"untrusted","timing":{"kind":"after","afterSeconds":1}});
            let parsed = Tool::Create.parse(&args.to_string()).unwrap();
            let body = parsed.management_request(
                "calling-session",
                Some("/trusted/work"),
                Some("research"),
            );
            assert_eq!(body["title"], "Queue check");
            assert_eq!(body["prompt"], "Check the queue");
            assert_eq!(body["timing"], json!({"kind":"rrule","rrule":RULE}));
            assert_eq!(body["target"]["kind"], kind);
            if kind == "session" {
                assert_eq!(
                    body["target"],
                    json!({"kind":"session","sessionId":"calling-session"})
                );
            } else {
                assert_eq!(
                    body["target"]["create"],
                    json!({"cwd":"/trusted/work","agentPreset":"research"})
                );
            }
            assert!(!body.to_string().contains("untrusted"));
        }
    }

    #[test]
    fn edits_are_closed_actions_and_preserve_optimistic_revision() {
        let parsed = Tool::Edit
            .parse(
                r#"{"id":"task","action":"update","active":false,"expectedUpdatedAt":"revision"}"#,
            )
            .unwrap();
        assert_eq!(
            parsed.management_request("caller", None, None),
            json!({"id":"task","action":"update","patch":{"active":false},"expectedUpdatedAt":"revision"})
        );
        assert_eq!(
            Tool::Edit
                .parse(r#"{"id":"task","action":"update"}"#)
                .unwrap_err()
                .code,
            "invalid_selector"
        );
        assert_eq!(
            Tool::Edit
                .parse(r#"{"id":"task","action":"delete","active":false}"#)
                .unwrap_err()
                .code,
            "invalid_selector"
        );
        for args in [
            r#"{"id":"task","action":"delete","expectedUpdatedAt":null}"#,
            r#"{"id":"task","action":"update","active":null}"#,
            r#"{"id":"task","action":"run"}"#,
        ] {
            assert_eq!(Tool::Edit.parse(args).unwrap_err().code, "INVALID_ARGS");
        }
        let delete = Tool::Edit
            .parse(r#"{"id":"task","action":"delete","unknown":"ignored"}"#)
            .unwrap();
        assert_eq!(
            delete.management_request("caller", None, None),
            json!({"id":"task","action":"delete"})
        );
    }

    #[test]
    fn page_validation_and_null_rejection_keep_invalid_requests_out_of_management() {
        assert_eq!(
            Tool::List
                .parse("{}")
                .unwrap()
                .management_request("caller", None, None),
            json!({})
        );
        let page = Tool::List
            .parse(r#"{"active":false,"limit":500.0,"offset":0,"sessionId":"ignored"}"#)
            .unwrap();
        assert_eq!(
            page.management_request("caller", None, None),
            json!({"active":false,"limit":500,"offset":0})
        );
        for args in [
            r#"{"limit":0}"#,
            r#"{"limit":501}"#,
            r#"{"offset":-1}"#,
            r#"{"offset":1.5}"#,
            r#"{"offset":9007199254740992}"#,
            r#"{"limit":null}"#,
        ] {
            assert!(Tool::List.parse(args).is_err());
        }
        assert_eq!(
            Tool::List.parse(r#"{"active":null}"#).unwrap_err().code,
            "INVALID_ARGS"
        );
        let args =
            json!({"title":"🦀".repeat(61),"prompt":"value","rrule":RULE,"target":"this_session"});
        assert_eq!(
            Tool::Create.parse(&args.to_string()).unwrap_err().code,
            "invalid_prompt"
        );
        assert_eq!(
            Tool::Create
                .parse("not JSON secret")
                .unwrap_err()
                .to_string(),
            "Invalid schedule tool arguments."
        );
    }

    #[test]
    fn presented_schemas_have_four_rrule_only_inputs_and_all_task_output_variants() {
        assert_eq!(
            Tool::ALL.map(Tool::name),
            [
                "schedule_create",
                "schedule_list",
                "schedule_view",
                "schedule_edit"
            ]
        );
        let create = Tool::Create.schema(60);
        assert_eq!(
            create["parameters"]["required"],
            json!(["title", "prompt", "rrule", "target"])
        );
        assert_eq!(create["parameters"]["additionalProperties"], true);
        assert!(create["parameters"]["properties"].get("timing").is_none());
        assert!(create["parameters"]["properties"]["rrule"]["description"]
            .as_str()
            .unwrap()
            .contains("No SECONDLY"));
        assert!(!create.to_string().contains("at most once every"));
        assert!(
            Tool::Create.schema(120)["parameters"]["properties"]["target"]["description"]
                .as_str()
                .unwrap()
                .contains("at most once every 2 minutes")
        );
        assert!(
            Tool::Create.schema(90)["parameters"]["properties"]["target"]["description"]
                .as_str()
                .unwrap()
                .contains("at most once every 90 seconds")
        );
        assert_eq!(
            Tool::ALL.map(Tool::is_concurrency_safe),
            [false, true, true, false]
        );
        let output = Tool::View.output_schema();
        let kinds: Vec<_> = output["oneOf"][0]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|branch| branch["properties"]["kind"]["const"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["rrule", "cron", "every", "after", "at", "daily", "weekly"]
        );
        assert_eq!(
            Tool::Edit.present_call(&json!({"id":"task","action":"delete"})),
            json!({"card":"generic","title":"Delete scheduled task","kind":"other","rawInput":"task"})
        );
    }

    #[test]
    fn projected_results_exclude_delivery_bookkeeping_and_render_exact_json() {
        let task = json!({"id":"task","updatedAt":"revision","createdAt":"creation","involvedSessionIds":["private"],"executionActive":true,"deliveryFloorEndsAt":"later","lastDelivery":{"scheduledAt":"then","deliveredAt":"now","targetSessionId":"target","private":"omit"}});
        let projected = project_task(&task, "2026-09-16T09:00:00+08:00");
        assert_eq!(
            projected,
            json!({"id":"task","updatedAt":"revision","scheduledAtLocal":"2026-09-16T09:00:00+08:00","lastDelivery":{"scheduledAt":"then","deliveredAt":"now","targetSessionId":"target"}})
        );
        assert_eq!(
            serde_json::from_str::<Value>(&render(&projected)).unwrap(),
            projected
        );
        assert_eq!(task["createdAt"], "creation");
    }
}
