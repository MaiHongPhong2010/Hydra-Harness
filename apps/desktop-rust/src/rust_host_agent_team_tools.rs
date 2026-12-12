//! Shared-task tools from DeepSeek da0d9842537f4ce472691d53ad9467eaa5a0b0a8.
//! The board owns task validation; live subagent discovery resolves model-facing names.

use serde_json::{json, Map, Value};
use std::io;

use super::agent_team;

pub(super) const POLICY: &str = "Agent Teams is available in this session.\nThe Team Lead and all teammates share the same working directory and filesystem. Edits are immediately visible to every member. Split write work into disjoint scopes, record expected write scopes on shared tasks, and use task dependencies when work must be ordered. Write-scope overlap is advisory, not a lock.\nUse the names returned by subagent, subagent_fork, or list_agents as owner when assigning or filtering shared tasks. The root can reassign tasks to itself or any continuable descendant; other agents claim ready tasks themselves. Shared-task workflow is list, get, claim with the current revision, perform the work, then complete. Task readiness never starts an owner. The root agent must wait for required teammates before giving the final answer.\nTask changes do not end wait_agent calls, add inbox messages, or start idle agents. Use send_message when another agent needs to act on a task.";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tool {
    Create,
    List,
    Get,
    Update,
}

#[derive(Debug)]
pub(super) enum Request {
    Create(agent_team::Create),
    List {
        status: Option<agent_team::Status>,
        owner: Option<String>,
        unowned: Option<bool>,
        ready: Option<bool>,
        cursor: usize,
        limit: usize,
    },
    Get {
        task_id: String,
    },
    Update {
        task_id: String,
        expected_revision: u64,
        action: agent_team::Action,
        subject: Option<String>,
        description: Option<String>,
        blocked_by: Option<Vec<String>>,
        write_scopes: Option<Vec<String>>,
        owner: Option<String>,
    },
}

impl Tool {
    pub const ALL: [Self; 4] = [Self::Create, Self::List, Self::Get, Self::Update];

    pub fn name(self) -> &'static str {
        match self {
            Self::Create => "team_task_create",
            Self::List => "team_task_list",
            Self::Get => "team_task_get",
            Self::Update => "team_task_update",
        }
    }

    pub fn schema(self) -> Value {
        let (description, properties, required) = match self {
            Self::Create => (
                "Create one unowned pending task on the shared Team task board.",
                json!({"subject":{"type":"string","description":"Concise task title."},"description":{"type":"string","description":"Complete task details and acceptance criteria."},"blocked_by":{"type":"array","items":{"type":"string"},"description":"Task ids that must complete first."},"write_scopes":{"type":"array","items":{"type":"string"},"description":"Advisory file or directory prefixes relative to the workspace root; no absolute paths or \"..\" segments. Omit or pass [] if no workspace files will be modified."}}),
                json!(["subject","description"]),
            ),
            Self::List => (
                "List shared tasks, including readiness, owner, revision, blockers, and write-scope warnings.",
                json!({"status":{"type":"string","enum":["pending","in_progress","completed"],"description":"Optional exact status filter."},"owner":{"type":"string","description":"Optional owner agent name filter; cannot be combined with unowned."},"unowned":{"type":"boolean","description":"Filter tasks by whether they have no owner; cannot be combined with owner."},"ready":{"type":"boolean","description":"Optional readiness filter."},"cursor":{"type":"integer","description":"Zero-based result offset. Defaults to 0."},"limit":{"type":"integer","description":"Number of rows, 1 through 100. Defaults to 50."}}),
                json!([]),
            ),
            Self::Get => (
                "Read the complete latest value of one shared task before changing or executing it.",
                json!({"task_id":{"type":"string","description":"Shared task id."}}),
                json!(["task_id"]),
            ),
            Self::Update => (
                "Compare-and-set a shared task action using the latest revision from team_task_get or team_task_list.",
                json!({"task_id":{"type":"string","description":"Shared task id."},"expected_revision":{"type":"integer","description":"Current task revision used as the CAS precondition."},"action":{"type":"string","enum":["claim","release","edit","set_dependencies","complete","reopen","reassign","delete"],"description":"Task transition to apply."},"subject":{"type":"string","description":"Replacement title for edit."},"description":{"type":"string","description":"Replacement details for edit."},"blocked_by":{"type":"array","items":{"type":"string"},"description":"Complete blocker list for set_dependencies."},"write_scopes":{"type":"array","items":{"type":"string"},"description":"Replacement workspace-relative write scopes for edit. Omit to keep current scopes; [] clears them."},"owner":{"type":"string","description":"Agent name of the root or any continuable descendant for root-only reassign; omit to unassign."}}),
                json!(["task_id","expected_revision","action"]),
            ),
        };
        json!({"name":self.name(),"description":description,"parameters":{"type":"object","additionalProperties":false,"properties":properties,"required":required}})
    }

    pub fn parse(self, arguments: &Value) -> io::Result<Request> {
        let fields = arguments
            .as_object()
            .ok_or_else(|| invalid("tool arguments must be an object"))?;
        let schema = self.schema();
        let properties = schema["parameters"]["properties"].as_object().unwrap();
        if fields.keys().any(|key| !properties.contains_key(key)) {
            return Err(invalid("unknown Team tool argument"));
        }
        Ok(match self {
            Self::Create => Request::Create(agent_team::Create {
                subject: text(fields, "subject")?,
                description: text(fields, "description")?,
                blocked_by: optional_strings(fields, "blocked_by")?.unwrap_or_default(),
                write_scopes: optional_strings(fields, "write_scopes")?.unwrap_or_default(),
            }),
            Self::Get => Request::Get {
                task_id: text(fields, "task_id")?,
            },
            Self::List => {
                let status = optional_text(fields, "status")?
                    .map(|value| {
                        agent_team::Status::parse(&value)
                            .map_err(|error| invalid(&error.to_string()))
                    })
                    .transpose()?;
                if matches!(status, Some(agent_team::Status::Deleted)) {
                    return Err(invalid("deleted is not a task list status filter"));
                }
                let owner = optional_text(fields, "owner")?;
                let unowned = optional_bool(fields, "unowned")?;
                if owner.is_some() && unowned.is_some() {
                    return Err(invalid("owner and unowned filters cannot be combined"));
                }
                let cursor = optional_integer(fields, "cursor")?.unwrap_or(0);
                let limit = optional_integer(fields, "limit")?.unwrap_or(50);
                if !(1..=100).contains(&limit) {
                    return Err(invalid("limit must be an integer from 1 through 100"));
                }
                Request::List {
                    status,
                    owner,
                    unowned,
                    ready: optional_bool(fields, "ready")?,
                    cursor: usize::try_from(cursor)
                        .map_err(|_| invalid("cursor exceeds the platform result offset"))?,
                    limit: limit as usize,
                }
            }
            Self::Update => Request::Update {
                task_id: text(fields, "task_id")?,
                expected_revision: optional_integer(fields, "expected_revision")?
                    .ok_or_else(|| invalid("expected_revision is required"))?,
                action: agent_team::Action::parse(&text(fields, "action")?)
                    .map_err(|error| invalid(&error.to_string()))?,
                subject: optional_text(fields, "subject")?,
                description: optional_text(fields, "description")?,
                blocked_by: optional_strings(fields, "blocked_by")?,
                write_scopes: optional_strings(fields, "write_scopes")?,
                owner: optional_text(fields, "owner")?,
            },
        })
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn text(fields: &Map<String, Value>, key: &str) -> io::Result<String> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| invalid(&format!("{key} must be a string")))
}
fn optional_text(fields: &Map<String, Value>, key: &str) -> io::Result<Option<String>> {
    fields
        .contains_key(key)
        .then(|| text(fields, key))
        .transpose()
}
fn optional_bool(fields: &Map<String, Value>, key: &str) -> io::Result<Option<bool>> {
    fields
        .get(key)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| invalid(&format!("{key} must be a boolean")))
        })
        .transpose()
}
fn optional_integer(fields: &Map<String, Value>, key: &str) -> io::Result<Option<u64>> {
    fields
        .get(key)
        .map(|value| {
            value
                .as_u64()
                .filter(|number| *number <= MAX_SAFE_INTEGER)
                .ok_or_else(|| invalid(&format!("{key} must be a non-negative safe integer")))
        })
        .transpose()
}
fn optional_strings(fields: &Map<String, Value>, key: &str) -> io::Result<Option<Vec<String>>> {
    fields
        .get(key)
        .map(|value| {
            value
                .as_array()
                .ok_or_else(|| invalid(&format!("{key} must be a string array")))?
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid(&format!("{key} must contain only strings")))
                })
                .collect()
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn list_defaults_and_filters_match_the_named_board() {
        assert!(matches!(
            Tool::List.parse(&json!({})).unwrap(),
            Request::List {
                cursor: 0,
                limit: 50,
                ..
            }
        ));
        assert!(
            matches!(Tool::List.parse(&json!({"owner":"lead","ready":false,"status":"completed","cursor":2,"limit":100})).unwrap(),Request::List{owner:Some(owner),ready:Some(false),cursor:2,limit:100,..} if owner=="lead")
        );
        for invalid in [
            json!({"owner":"lead","unowned":false}),
            json!({"status":"deleted"}),
            json!({"limit":0}),
            json!({"limit":101}),
            json!({"cursor":-1}),
            json!({"cursor":9007199254740992u64}),
            json!({"ready":null}),
            json!({"ownerId":"private"}),
        ] {
            assert!(Tool::List.parse(&invalid).is_err(), "{invalid}");
        }
    }
    #[test]
    fn updates_preserve_cas_and_omitted_versus_empty_fields() {
        assert!(
            matches!(Tool::Update.parse(&json!({"task_id":"task-1","expected_revision":7,"action":"edit","write_scopes":[]})).unwrap(),Request::Update{expected_revision:7,write_scopes:Some(scopes),blocked_by:None,owner:None,..} if scopes.is_empty())
        );
        for invalid in [
            json!({"task_id":"x","expected_revision":1.5,"action":"claim"}),
            json!({"task_id":"x","expected_revision":1,"action":"spawn"}),
            json!({"task_id":"x","expected_revision":1,"action":"edit","owner":null}),
            json!({"task_id":"x","expected_revision":1,"action":"edit","blocked_by":[1]}),
        ] {
            assert!(Tool::Update.parse(&invalid).is_err(), "{invalid}");
        }
    }
    #[test]
    fn creation_keeps_domain_validation_on_the_board() {
        assert!(
            matches!(Tool::Create.parse(&json!({"subject":"  title  ","description":"details","write_scopes":["src/"]})).unwrap(),Request::Create(request) if request.subject=="  title  " && request.blocked_by.is_empty())
        );
        assert!(Tool::Create.parse(&json!({"subject":"title"})).is_err());
        assert!(Tool::Get.parse(&json!({"task_id":null})).is_err());
    }
}
