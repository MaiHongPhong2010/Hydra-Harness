//! Agent Team v2 board snapshots, root-owned replay and pure compare-and-set transitions.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fmt, io,
};

pub(super) const NAMESPACE: &str = "agent-team";
pub(super) const MODE_EVENT: &str = "team/mode";
pub(super) const TASK_EVENT: &str = "team/task";
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    pub max_tasks: usize,
    pub default_enabled: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_tasks: 256,
            default_enabled: false,
        }
    }
}
impl Config {
    pub fn defaults() -> Value {
        json!({"maxTasks":256,"defaultEnabled":false})
    }
    pub fn schema() -> Value {
        json!({"maxTasks":{"type":"number"},"defaultEnabled":{"type":"boolean"}})
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        if !value.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid agent-team settings",
            ));
        }
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid agent-team settings")
        })?;
        if config.max_tasks == 0 || config.max_tasks as u64 > MAX_SAFE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "maxTasks must be a positive safe integer",
            ));
        }
        Ok(config)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: String,
}
impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
fn invalid(message: impl Into<String>) -> Error {
    Error::new("TEAM_INVALID_ARGUMENT", message)
}
fn corrupt(message: impl Into<String>) -> Error {
    Error::new("TEAM_STATE_CORRUPT", message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Pending,
    InProgress,
    Completed,
    Deleted,
}
impl Status {
    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "pending" => Ok(Self::Pending),
            "in_progress" => Ok(Self::InProgress),
            "completed" => Ok(Self::Completed),
            "deleted" => Ok(Self::Deleted),
            _ => Err(invalid("invalid Team task status")),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Claim,
    Release,
    Edit,
    SetDependencies,
    Complete,
    Reopen,
    Reassign,
    Delete,
}
impl Action {
    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "claim" => Ok(Self::Claim),
            "release" => Ok(Self::Release),
            "edit" => Ok(Self::Edit),
            "set_dependencies" => Ok(Self::SetDependencies),
            "complete" => Ok(Self::Complete),
            "reopen" => Ok(Self::Reopen),
            "reassign" => Ok(Self::Reassign),
            "delete" => Ok(Self::Delete),
            _ => Err(invalid("invalid Team task action")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Task {
    pub id: String,
    pub revision: u64,
    pub subject: String,
    pub description: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    pub blocked_by: Vec<String>,
    pub write_scopes: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskView {
    #[serde(flatten)]
    pub task: Task,
    pub ready: bool,
    pub write_scope_warnings: Vec<String>,
}
#[derive(Clone, Debug)]
pub(super) struct Actor {
    pub id: String,
    pub name: Option<String>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    pub subject: String,
    pub description: String,
    #[serde(default)]
    pub blocked_by: Vec<String>,
    #[serde(default)]
    pub write_scopes: Vec<String>,
}
#[derive(Clone, Debug)]
pub(super) struct Update {
    pub task_id: String,
    pub expected_revision: u64,
    pub action: Action,
    pub subject: Option<String>,
    pub description: Option<String>,
    pub blocked_by: Option<Vec<String>>,
    pub write_scopes: Option<Vec<String>>,
    /// The runtime admits this root or continuable descendant before passing its identity.
    pub owner: Option<Actor>,
}
#[derive(Clone, Debug)]
pub(super) struct List {
    pub status: Option<Status>,
    pub owner_id: Option<String>,
    pub unowned: Option<bool>,
    pub ready: Option<bool>,
    pub cursor: usize,
    pub limit: usize,
}
impl Default for List {
    fn default() -> Self {
        Self {
            status: None,
            owner_id: None,
            unowned: None,
            ready: None,
            cursor: 0,
            limit: 50,
        }
    }
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page {
    pub tasks: Vec<TaskView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct State {
    root_id: String,
    inherited_event_count: u64,
    enabled: Option<bool>,
    tasks: Vec<Task>,
    next_task_number: u64,
    pub failure: Option<String>,
}
impl State {
    pub fn new(root_id: &str, inherited_event_count: u64) -> Self {
        Self {
            root_id: root_id.into(),
            inherited_event_count,
            next_task_number: 1,
            ..Self::default()
        }
    }
    pub fn replay<'a>(
        root_id: &str,
        inherited: u64,
        events: impl IntoIterator<Item = &'a Value>,
    ) -> Self {
        let mut state = Self::new(root_id, inherited);
        for event in events {
            state.fold(event);
        }
        state
    }
    pub fn replay_same_session(&self, events: &[Value]) -> io::Result<Self> {
        Ok(Self::replay(
            &self.root_id,
            self.inherited_event_count,
            events,
        ))
    }
    pub fn selection(&self) -> Option<bool> {
        self.enabled
    }
    pub fn enabled(&self) -> bool {
        self.enabled == Some(true)
    }
    pub fn relevant(&self) -> bool {
        self.selection().is_some() || !self.tasks.is_empty() || self.failure.is_some()
    }
    pub fn ensure_healthy(&self) -> Result<(), Error> {
        match &self.failure {
            Some(message) => Err(corrupt(message.clone())),
            None => Ok(()),
        }
    }
    fn board(&self) -> Result<(), Error> {
        self.ensure_healthy()?;
        if !self.enabled() {
            return Err(Error::new(
                "TEAM_DISABLED",
                "enable Agent Teams for this Session before using the task board",
            ));
        }
        Ok(())
    }
    pub fn fold(&mut self, event: &Value) {
        let result = match event["type"].as_str() {
            Some(MODE_EVENT) => {
                if event["seq"]
                    .as_u64()
                    .is_some_and(|seq| seq < self.inherited_event_count)
                {
                    return;
                }
                let value = &event["data"];
                match value
                    .as_object()
                    .filter(|fields| fields.len() == 1)
                    .and_then(|fields| fields.get("enabled"))
                    .and_then(Value::as_bool)
                {
                    Some(enabled) => {
                        self.enabled = Some(enabled);
                        Ok(())
                    }
                    None => Err(corrupt(
                        "persisted Agent Teams team/mode payload is invalid",
                    )),
                }
            }
            Some(TASK_EVENT) if self.failure.is_none() => self.fold_task(&event["data"]),
            _ => Ok(()),
        };
        if let Err(error) = result {
            if self.failure.is_none() {
                self.failure = Some(error.message);
            }
        }
    }
    fn fold_task(&mut self, value: &Value) -> Result<(), Error> {
        let fields = value
            .as_object()
            .ok_or_else(|| corrupt("persisted Team task selector is invalid"))?;
        let version = fields
            .get("version")
            .and_then(Value::as_u64)
            .filter(|v| *v <= MAX_SAFE)
            .ok_or_else(|| corrupt("persisted Team task version is invalid"))?;
        let team_id = fields
            .get("teamId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| corrupt("persisted Team identity is invalid"))?;
        if team_id != self.root_id {
            return Ok(());
        }
        if version != 2 {
            return Err(corrupt(format!(
                "unsupported Agent Teams event version {version}"
            )));
        }
        if fields.len() != 3 || !fields.contains_key("task") {
            return Err(corrupt("persisted Team task payload is invalid"));
        }
        let raw = &fields["task"];
        if ["ownerId", "ownerName"]
            .iter()
            .any(|key| raw.get(*key) == Some(&Value::Null))
        {
            return Err(corrupt(
                "persisted optional task owner must be a string when present",
            ));
        }
        let task: Task = serde_json::from_value(raw.clone())
            .map_err(|_| corrupt("persisted Team task snapshot is invalid"))?;
        validate_snapshot(&task)?;
        match self.tasks.iter().find(|prior| prior.id == task.id) {
            None if task.revision != 1 => {
                return Err(corrupt(format!(
                    "team task {} must begin at revision 1",
                    task.id
                )))
            }
            Some(prior) if prior.revision.checked_add(1) != Some(task.revision) => {
                return Err(corrupt(format!(
                    "team task {} revision is not contiguous",
                    task.id
                )))
            }
            _ => {}
        }
        graph_candidate(&self.tasks, &task).map_err(|error| corrupt(error.message))?;
        if let Some(number) = numeric_task_id(&task.id) {
            self.next_task_number = self
                .next_task_number
                .max(number.saturating_add(1).min(MAX_SAFE));
        }
        if let Some(prior) = self.tasks.iter_mut().find(|prior| prior.id == task.id) {
            *prior = task;
        } else {
            self.tasks.push(task);
        }
        self.enabled = Some(self.enabled.unwrap_or(true));
        Ok(())
    }
    pub fn event_payload(&self, task: &Task) -> Value {
        json!({"version":2,"teamId":self.root_id,"task":task})
    }
    pub fn projection(&self) -> Value {
        let tasks = self
            .tasks
            .iter()
            .filter(|task| task.status != Status::Deleted)
            .map(|task| self.view(task))
            .collect::<Vec<_>>();
        let mut value = json!({"enabled":self.enabled(),"tasks":tasks});
        if let Some(failure) = &self.failure {
            value["failure"] = json!(failure);
        }
        value
    }
    pub fn get(&self, id: &str) -> Result<TaskView, Error> {
        self.board()?;
        let task = self
            .tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or_else(|| {
                Error::new("TEAM_TASK_NOT_FOUND", format!("team task {id:?} not found"))
            })?;
        Ok(self.view(task))
    }
    pub fn list(&self) -> Result<Vec<TaskView>, Error> {
        self.board()?;
        Ok(self
            .tasks
            .iter()
            .filter(|task| task.status != Status::Deleted)
            .map(|task| self.view(task))
            .collect())
    }
    pub fn page(&self, query: &List) -> Result<Page, Error> {
        if query.cursor as u64 > MAX_SAFE
            || !(1..=100).contains(&query.limit)
            || query.status == Some(Status::Deleted)
        {
            return Err(invalid("invalid Team task page"));
        }
        if query.owner_id.is_some() && query.unowned.is_some() {
            return Err(invalid("owner and unowned filters cannot be combined"));
        }
        let filtered = self
            .list()?
            .into_iter()
            .filter(|view| {
                query.status.is_none_or(|status| view.task.status == status)
                    && query
                        .owner_id
                        .as_ref()
                        .is_none_or(|owner| view.task.owner_id.as_ref() == Some(owner))
                    && query
                        .unowned
                        .is_none_or(|unowned| view.task.owner_id.is_none() == unowned)
                    && query.ready.is_none_or(|ready| view.ready == ready)
            })
            .collect::<Vec<_>>();
        let end = query.cursor.saturating_add(query.limit);
        Ok(Page {
            tasks: filtered
                .iter()
                .skip(query.cursor)
                .take(query.limit)
                .cloned()
                .collect(),
            next_cursor: (end < filtered.len()).then_some(end),
        })
    }
    pub fn view(&self, task: &Task) -> TaskView {
        let mut warnings = Vec::new();
        if matches!(task.status, Status::Pending | Status::InProgress) {
            for other in &self.tasks {
                if other.id == task.id || other.status != Status::InProgress {
                    continue;
                }
                if task
                    .write_scopes
                    .iter()
                    .any(|left| other.write_scopes.iter().any(|right| overlap(left, right)))
                {
                    let warning = format!("write scopes overlap with {}", other.id);
                    if !warnings.contains(&warning) {
                        warnings.push(warning);
                    }
                }
            }
        }
        TaskView {
            task: task.clone(),
            ready: task.status == Status::Pending && self.ready(task),
            write_scope_warnings: warnings,
        }
    }
    fn ready(&self, task: &Task) -> bool {
        task.blocked_by.iter().all(|id| {
            self.tasks
                .iter()
                .any(|blocker| blocker.id == *id && blocker.status == Status::Completed)
        })
    }
    pub fn create(&self, request: &Create, _actor: &Actor, config: &Config) -> Result<Task, Error> {
        self.board()?;
        if self
            .tasks
            .iter()
            .filter(|task| task.status != Status::Deleted)
            .count()
            >= config.max_tasks
        {
            return Err(Error::new(
                "TEAM_TASK_LIMIT",
                format!("Team task limit {} reached", config.max_tasks),
            ));
        }
        let id = format!("task-{}", self.next_task_number);
        if self.next_task_number == 0 || self.tasks.iter().any(|task| task.id == id) {
            return Err(Error::new(
                "TEAM_TASK_LIMIT",
                "Team task id space exhausted",
            ));
        }
        let task = Task {
            id,
            revision: 1,
            subject: required_text(&request.subject, "subject", 200)?,
            description: required_text(&request.description, "description", 16384)?,
            status: Status::Pending,
            owner_id: None,
            owner_name: None,
            blocked_by: self.dependencies(&request.blocked_by, None)?,
            write_scopes: write_scopes(&request.write_scopes)?,
        };
        graph_candidate(&self.tasks, &task)?;
        Ok(task)
    }
    pub fn update(&self, request: &Update, actor: &Actor) -> Result<Task, Error> {
        self.board()?;
        let current = self
            .tasks
            .iter()
            .find(|task| task.id == request.task_id)
            .ok_or_else(|| {
                Error::new(
                    "TEAM_TASK_NOT_FOUND",
                    format!("team task {:?} not found", request.task_id),
                )
            })?;
        if current.revision != request.expected_revision {
            return Err(Error::new(
                "TEAM_TASK_STALE_REVISION",
                format!(
                    "stale team task {:?} revision {}; current revision is {}",
                    current.id, request.expected_revision, current.revision
                ),
            ));
        }
        if current.status == Status::Deleted {
            return Err(Error::new(
                "TEAM_TASK_DELETED",
                format!("team task {:?} is deleted", current.id),
            ));
        }
        let lead = actor.id == self.root_id;
        let owner = current.owner_id.as_deref() == Some(&actor.id);
        let authorize = || {
            if lead || owner {
                Ok(())
            } else {
                Err(Error::new(
                    "TEAM_TASK_UNAUTHORIZED",
                    "task mutation requires its owner or Team Lead",
                ))
            }
        };
        let transition = |status: Status, message: &str| {
            if current.status == status {
                Ok(())
            } else {
                Err(Error::new("TEAM_TASK_INVALID_TRANSITION", message))
            }
        };
        let mut next = current.clone();
        match request.action {
            Action::Claim => {
                if current
                    .owner_id
                    .as_ref()
                    .is_some_and(|owner| *owner != actor.id)
                {
                    return Err(Error::new(
                        "TEAM_TASK_ALREADY_CLAIMED",
                        format!("team task {:?} is owned by another member", current.id),
                    ));
                }
                if current.status != Status::Pending || !self.ready(current) {
                    return Err(Error::new(
                        "TEAM_TASK_BLOCKED",
                        format!(
                            "team task {:?} requires pending status and completed dependencies",
                            current.id
                        ),
                    ));
                }
                set_owner(&mut next, Some(actor))?;
                next.status = Status::InProgress;
            }
            Action::Release => {
                authorize()?;
                transition(
                    Status::InProgress,
                    "only an in-progress task can be released",
                )?;
                next.status = Status::Pending;
                set_owner(&mut next, None)?;
            }
            Action::Edit => {
                authorize()?;
                if request.subject.is_none()
                    && request.description.is_none()
                    && request.write_scopes.is_none()
                {
                    return Err(invalid(
                        "task edit requires subject, description, or write_scopes",
                    ));
                }
                if let Some(subject) = &request.subject {
                    next.subject = required_text(subject, "subject", 200)?;
                }
                if let Some(description) = &request.description {
                    next.description = required_text(description, "description", 16384)?;
                }
                if let Some(scopes) = &request.write_scopes {
                    next.write_scopes = write_scopes(scopes)?;
                }
            }
            Action::SetDependencies => {
                authorize()?;
                next.blocked_by = self.dependencies(
                    request
                        .blocked_by
                        .as_ref()
                        .ok_or_else(|| invalid("set_dependencies requires blocked_by"))?,
                    Some(&current.id),
                )?;
            }
            Action::Complete => {
                authorize()?;
                transition(Status::InProgress, "only an in-progress task can complete")?;
                next.status = Status::Completed;
            }
            Action::Reopen => {
                authorize()?;
                transition(Status::Completed, "only a completed task can reopen")?;
                next.status = Status::Pending;
                set_owner(&mut next, None)?;
            }
            Action::Reassign => {
                if !lead {
                    return Err(Error::new(
                        "TEAM_LEAD_REQUIRED",
                        "only the Team Lead can reassign tasks",
                    ));
                }
                if !matches!(current.status, Status::Pending | Status::InProgress) {
                    return Err(Error::new(
                        "TEAM_TASK_INVALID_TRANSITION",
                        "only a pending or in-progress task can be reassigned",
                    ));
                }
                if request.owner.is_some() && !self.ready(current) {
                    return Err(Error::new(
                        "TEAM_TASK_BLOCKED",
                        format!("team task {:?} is blocked", current.id),
                    ));
                }
                set_owner(&mut next, request.owner.as_ref())?;
                next.status = if request.owner.is_some() {
                    Status::InProgress
                } else {
                    Status::Pending
                };
            }
            Action::Delete => {
                authorize()?;
                if let Some(dependent) = self.tasks.iter().find(|task| {
                    task.status != Status::Deleted
                        && task.id != current.id
                        && task.blocked_by.contains(&current.id)
                }) {
                    return Err(Error::new(
                        "TEAM_TASK_HAS_DEPENDENTS",
                        format!("team task {:?} still blocks {:?}", current.id, dependent.id),
                    ));
                }
                next.status = Status::Deleted;
            }
        }
        next.revision = current
            .revision
            .checked_add(1)
            .filter(|revision| *revision <= MAX_SAFE)
            .ok_or_else(|| Error::new("TEAM_TASK_LIMIT", "Team task revision space exhausted"))?;
        graph_candidate(&self.tasks, &next)?;
        Ok(next)
    }
    fn dependencies(&self, values: &[String], own: Option<&str>) -> Result<Vec<String>, Error> {
        let mut seen = HashSet::new();
        for id in values {
            if own == Some(id.as_str()) {
                return Err(Error::new(
                    "TEAM_TASK_DEPENDENCY_CYCLE",
                    "a team task cannot block itself",
                ));
            }
            if !seen.insert(id) {
                return Err(invalid(format!("duplicate blocker {id:?}")));
            }
            if !self
                .tasks
                .iter()
                .any(|task| task.id == *id && task.status != Status::Deleted)
            {
                return Err(Error::new(
                    "TEAM_TASK_NOT_FOUND",
                    format!("blocker task {id:?} not found"),
                ));
            }
        }
        Ok(values.to_vec())
    }
}
fn numeric_task_id(id: &str) -> Option<u64> {
    let suffix = id.strip_prefix("task-")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse().ok()
}
fn valid_id(id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    if let Some(raw) = id
        .strip_prefix("task-")
        .filter(|raw| !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return raw.parse::<u64>().is_ok_and(|number| number <= MAX_SAFE);
    }
    true
}
fn validate_snapshot(task: &Task) -> Result<(), Error> {
    if !valid_id(&task.id)
        || task.revision == 0
        || task.revision > MAX_SAFE
        || task.blocked_by.iter().any(|id| !valid_id(id))
        || task.owner_id.as_ref().is_some_and(String::is_empty)
        || task.owner_name.as_ref().is_some_and(String::is_empty)
        || (task.owner_name.is_some() && task.owner_id.is_none())
    {
        return Err(corrupt("persisted Team task fields are invalid"));
    }
    Ok(())
}
fn set_owner(task: &mut Task, owner: Option<&Actor>) -> Result<(), Error> {
    task.owner_id = None;
    task.owner_name = None;
    if let Some(owner) = owner {
        if owner.id.is_empty() || owner.name.as_ref().is_some_and(String::is_empty) {
            return Err(invalid("task owner identity must be nonempty"));
        }
        task.owner_id = Some(owner.id.clone());
        task.owner_name = owner
            .name
            .as_ref()
            .filter(|name| **name != owner.id)
            .cloned();
    }
    Ok(())
}
fn required_text(value: &str, field: &str, maximum: usize) -> Result<String, Error> {
    let text=value.trim_matches(|c|matches!(c,'\u{0009}'..='\u{000d}'|'\u{0020}'|'\u{00a0}'|'\u{1680}'|'\u{2000}'..='\u{200a}'|'\u{2028}'|'\u{2029}'|'\u{202f}'|'\u{205f}'|'\u{3000}'|'\u{feff}'));
    if text.is_empty() {
        return Err(invalid(format!("{field} must be non-empty")));
    }
    if text.encode_utf16().count() > maximum {
        return Err(invalid(format!("{field} exceeds {maximum} characters")));
    }
    Ok(text.to_owned())
}
fn write_scope(value: &str) -> Result<String, Error> {
    let replaced = value.replace('\\', "/");
    let normalized = replaced
        .strip_prefix("./")
        .unwrap_or(&replaced)
        .trim_end_matches('/');
    let bytes = normalized.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if normalized.is_empty()
        || normalized.starts_with('/')
        || drive
        || normalized
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(Error::new(
            "TEAM_INVALID_WRITE_SCOPE",
            format!("invalid workspace-relative write scope {value:?}"),
        ));
    }
    Ok(normalized.into())
}
fn write_scopes(values: &[String]) -> Result<Vec<String>, Error> {
    let mut result = Vec::new();
    for value in values {
        let scope = write_scope(value)?;
        if !result.contains(&scope) {
            result.push(scope);
        }
    }
    Ok(result)
}
fn overlap(left: &str, right: &str) -> bool {
    left == right
        || left
            .strip_prefix(right)
            .is_some_and(|rest| rest.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|rest| rest.starts_with('/'))
}
fn graph_candidate(current: &[Task], candidate: &Task) -> Result<(), Error> {
    let mut tasks = current
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect::<HashMap<_, _>>();
    tasks.insert(&candidate.id, candidate);
    for task in tasks.values().filter(|task| task.status != Status::Deleted) {
        let mut seen = HashSet::new();
        for blocker in &task.blocked_by {
            if blocker == &task.id {
                return Err(Error::new(
                    "TEAM_TASK_DEPENDENCY_CYCLE",
                    "a Team task cannot block itself",
                ));
            }
            if !seen.insert(blocker) {
                return Err(invalid("a Team task repeats a blocker"));
            }
            if !tasks
                .get(blocker.as_str())
                .is_some_and(|task| task.status != Status::Deleted)
            {
                return Err(Error::new(
                    "TEAM_TASK_NOT_FOUND",
                    "a Team task blocker is missing or deleted",
                ));
            }
        }
    }
    let mut counts = HashMap::new();
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for task in tasks.values().filter(|task| task.status != Status::Deleted) {
        counts.insert(task.id.as_str(), task.blocked_by.len());
        for blocker in &task.blocked_by {
            dependents.entry(blocker).or_default().push(&task.id);
        }
    }
    let mut ready = counts
        .iter()
        .filter_map(|(id, count)| (*count == 0).then_some(*id))
        .collect::<Vec<_>>();
    let mut visited = 0;
    while let Some(id) = ready.pop() {
        visited += 1;
        for dependent in dependents.get(id).into_iter().flatten() {
            let count = counts
                .get_mut(dependent)
                .expect("every dependent belongs to the graph");
            *count -= 1;
            if *count == 0 {
                ready.push(*dependent);
            }
        }
    }
    if visited != counts.len() {
        return Err(Error::new(
            "TEAM_TASK_DEPENDENCY_CYCLE",
            "Team task dependency cycle",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn actor(id: &str) -> Actor {
        Actor {
            id: id.into(),
            name: Some(if id == "root" {
                "lead".into()
            } else {
                format!("worker/{id}")
            }),
        }
    }
    fn board() -> State {
        let mut state = State::new("root", 0);
        state.fold(&json!({"type":MODE_EVENT,"seq":0,"data":{"enabled":true}}));
        state
    }
    fn create(state: &mut State, subject: &str, blocked: &[&str], scopes: &[&str]) -> Task {
        let task = state
            .create(
                &Create {
                    subject: subject.into(),
                    description: "Acceptance criteria".into(),
                    blocked_by: blocked.iter().map(|s| s.to_string()).collect(),
                    write_scopes: scopes.iter().map(|s| s.to_string()).collect(),
                },
                &actor("root"),
                &Config::default(),
            )
            .unwrap();
        commit(state, &task);
        task
    }
    fn commit(state: &mut State, task: &Task) {
        state.fold(&json!({"type":TASK_EVENT,"data":state.event_payload(task)}));
    }
    fn update(id: &str, revision: u64, action: Action) -> Update {
        Update {
            task_id: id.into(),
            expected_revision: revision,
            action,
            subject: None,
            description: None,
            blocked_by: None,
            write_scopes: None,
            owner: None,
        }
    }
    #[test]
    fn mode_and_tasks_replay_once_on_the_root_and_old_roster_mail_is_inert() {
        let mut root = board();
        let task = create(&mut root, "Review", &[], &[]);
        let rows = vec![
            json!({"seq":0,"type":MODE_EVENT,"data":{"enabled":true}}),
            json!({"seq":1,"type":TASK_EVENT,"data":root.event_payload(&task)}),
            json!({"seq":2,"type":"team/member","data":{"invalid":true}}),
            json!({"seq":3,"type":"team/message/queued","data":null}),
        ];
        let restored = State::replay("root", 0, &rows);
        assert_eq!(restored.get("task-1").unwrap().task, task);
        assert_eq!(restored.selection(), Some(true));
        let fork = State::replay("fork", 4, &rows);
        assert!(!fork.enabled());
        assert!(!fork.relevant());
        assert!(fork.failure.is_none());
        let partial = State::new("fork", 10).replay_same_session(&rows).unwrap();
        assert!(!partial.relevant());
        let mut historical = State::new("root", 0);
        commit(&mut historical, &task);
        assert!(historical.enabled());
        historical.fold(&json!({"type":MODE_EVENT,"data":{"enabled":false}}));
        assert_eq!(
            historical.projection()["tasks"].as_array().unwrap().len(),
            1
        );
        assert_eq!(historical.list().unwrap_err().code, "TEAM_DISABLED");
        historical.fold(&json!({"type":MODE_EVENT,"data":{"enabled":true}}));
        assert_eq!(historical.get("task-1").unwrap().task, task);
    }
    #[test]
    fn persisted_corruption_retains_last_board_and_mode_can_still_change() {
        let mut state = board();
        let task = create(&mut state, "Task", &[], &[]);
        let mut bad = task.clone();
        bad.revision = 3;
        commit(&mut state, &bad);
        assert!(state.failure.is_some());
        assert_eq!(state.projection()["tasks"][0]["revision"], 1);
        assert_eq!(state.get("task-1").unwrap_err().code, "TEAM_STATE_CORRUPT");
        state.fold(&json!({"type":MODE_EVENT,"data":{"enabled":false}}));
        assert!(!state.enabled());
        assert!(state.failure.is_some());
        let mut state = board();
        let mut raw = state.event_payload(&task);
        raw["task"]["ownerName"] = json!("historical-name");
        state.fold(&json!({"type":TASK_EVENT,"data":raw}));
        assert!(state.failure.is_some());
        let mut state = board();
        let mut raw = state.event_payload(&task);
        raw["task"]["ownerId"] = Value::Null;
        state.fold(&json!({"type":TASK_EVENT,"data":raw}));
        assert!(state.failure.is_some());
        let mut foreign = State::new("different", 0);
        let mut raw = state.event_payload(&task);
        raw["version"] = json!(99);
        foreign.fold(&json!({"type":TASK_EVENT,"data":raw}));
        assert!(foreign.failure.is_none());
    }
    #[test]
    fn task_claim_cas_ownership_complete_release_and_reopen_are_distinct() {
        let mut state = board();
        let task = create(&mut state, "  Task  ", &[], &[]);
        assert_eq!(task.subject, "Task");
        let claimed = state
            .update(&update("task-1", 1, Action::Claim), &actor("a"))
            .unwrap();
        assert_eq!(claimed.owner_name.as_deref(), Some("worker/a"));
        commit(&mut state, &claimed);
        assert_eq!(
            state
                .update(&update("task-1", 1, Action::Claim), &actor("b"))
                .unwrap_err()
                .code,
            "TEAM_TASK_STALE_REVISION"
        );
        assert_eq!(
            state
                .update(&update("task-1", 2, Action::Claim), &actor("root"))
                .unwrap_err()
                .code,
            "TEAM_TASK_ALREADY_CLAIMED"
        );
        assert_eq!(
            state
                .update(&update("task-1", 2, Action::Complete), &actor("b"))
                .unwrap_err()
                .code,
            "TEAM_TASK_UNAUTHORIZED"
        );
        let completed = state
            .update(&update("task-1", 2, Action::Complete), &actor("a"))
            .unwrap();
        assert_eq!(completed.owner_id.as_deref(), Some("a"));
        commit(&mut state, &completed);
        let reopened = state
            .update(&update("task-1", 3, Action::Reopen), &actor("root"))
            .unwrap();
        assert_eq!(reopened.status, Status::Pending);
        assert!(reopened.owner_id.is_none());
        assert!(reopened.owner_name.is_none());
        commit(&mut state, &reopened);
        let claimed = state
            .update(&update("task-1", 4, Action::Claim), &actor("a"))
            .unwrap();
        commit(&mut state, &claimed);
        let released = state
            .update(&update("task-1", 5, Action::Release), &actor("a"))
            .unwrap();
        assert_eq!(released.status, Status::Pending);
        assert!(released.owner_id.is_none());
    }
    #[test]
    fn dependency_dag_readiness_and_reassignment_require_explicit_authority() {
        let mut state = board();
        create(&mut state, "First", &[], &[]);
        create(&mut state, "Second", &["task-1"], &[]);
        assert!(!state.get("task-2").unwrap().ready);
        assert_eq!(
            state
                .update(&update("task-2", 1, Action::Claim), &actor("a"))
                .unwrap_err()
                .code,
            "TEAM_TASK_BLOCKED"
        );
        let mut changed = update("task-1", 1, Action::SetDependencies);
        changed.blocked_by = Some(vec!["task-2".into()]);
        assert_eq!(
            state.update(&changed, &actor("root")).unwrap_err().code,
            "TEAM_TASK_DEPENDENCY_CYCLE"
        );
        assert_eq!(
            state
                .update(&update("task-1", 1, Action::Delete), &actor("root"))
                .unwrap_err()
                .code,
            "TEAM_TASK_HAS_DEPENDENTS"
        );
        let mut assigned = update("task-1", 1, Action::Reassign);
        assigned.owner = Some(actor("a"));
        assert_eq!(
            state.update(&assigned, &actor("a")).unwrap_err().code,
            "TEAM_LEAD_REQUIRED"
        );
        let task = state.update(&assigned, &actor("root")).unwrap();
        commit(&mut state, &task);
        let task = state
            .update(&update("task-1", 2, Action::Complete), &actor("a"))
            .unwrap();
        commit(&mut state, &task);
        assert!(state.get("task-2").unwrap().ready);
        let mut assigned = update("task-2", 1, Action::Reassign);
        assigned.owner = Some(actor("b"));
        let task = state.update(&assigned, &actor("root")).unwrap();
        commit(&mut state, &task);
        let task = state
            .update(&update("task-2", 2, Action::Reassign), &actor("root"))
            .unwrap();
        assert_eq!(task.status, Status::Pending);
        assert!(task.owner_id.is_none());
    }
    #[test]
    fn scopes_are_advisory_component_prefixes_and_pages_keep_creation_order() {
        let mut state = board();
        let first = create(&mut state, "First", &[], &["./src\\one/", "src/one"]);
        assert_eq!(first.write_scopes, vec!["src/one"]);
        create(&mut state, "Second", &[], &["src"]);
        create(&mut state, "Third", &[], &["src-two"]);
        let task = state
            .update(&update("task-1", 1, Action::Claim), &actor("a"))
            .unwrap();
        commit(&mut state, &task);
        assert_eq!(
            state.get("task-2").unwrap().write_scope_warnings,
            vec!["write scopes overlap with task-1"]
        );
        assert!(state.get("task-3").unwrap().write_scope_warnings.is_empty());
        let page = state
            .page(&List {
                limit: 1,
                ..List::default()
            })
            .unwrap();
        assert_eq!(page.tasks[0].task.id, "task-1");
        assert_eq!(page.next_cursor, Some(1));
        assert_eq!(
            state
                .page(&List {
                    owner_id: Some("a".into()),
                    ..List::default()
                })
                .unwrap()
                .tasks
                .len(),
            1
        );
        assert!(state
            .page(&List {
                owner_id: Some("a".into()),
                unowned: Some(false),
                ..List::default()
            })
            .is_err());
        for scope in [
            "",
            "/etc",
            "C:relative",
            "a/../b",
            "a//b",
            "././a",
            "\\\\server\\share",
        ] {
            assert_eq!(
                write_scope(scope).unwrap_err().code,
                "TEAM_INVALID_WRITE_SCOPE"
            );
        }
        assert!(required_text(&"🦀".repeat(101), "subject", 200).is_err());
        assert_eq!(
            required_text("\u{feff}Good\u{feff}", "subject", 200).unwrap(),
            "Good"
        );
    }
    #[test]
    fn deleted_tasks_free_capacity_without_reusing_ids_or_losing_tombstones() {
        let mut state = board();
        create(&mut state, "First", &[], &[]);
        let config = Config {
            max_tasks: 1,
            default_enabled: false,
        };
        let request = Create {
            subject: "Second".into(),
            description: "Details".into(),
            blocked_by: vec![],
            write_scopes: vec![],
        };
        assert_eq!(
            state
                .create(&request, &actor("root"), &config)
                .unwrap_err()
                .code,
            "TEAM_TASK_LIMIT"
        );
        let task = state
            .update(&update("task-1", 1, Action::Delete), &actor("root"))
            .unwrap();
        commit(&mut state, &task);
        assert_eq!(state.get("task-1").unwrap().task.status, Status::Deleted);
        assert!(state.list().unwrap().is_empty());
        assert_eq!(
            state.create(&request, &actor("root"), &config).unwrap().id,
            "task-2"
        );
        for value in [
            json!(null),
            json!({"maxTasks":0}),
            json!({"defaultEnabled":null}),
            json!({"maxMembers":8}),
        ] {
            assert!(Config::parse(&value).is_err());
        }
        assert_eq!(Config::parse(&Config::defaults()).unwrap().max_tasks, 256);
    }

    #[test]
    fn editing_and_dependency_updates_wait_for_the_authoritative_event() {
        let mut state = board();
        create(&mut state, "First", &[], &[]);
        create(&mut state, "Second", &[], &[]);
        let mut change = update("task-2", 1, Action::SetDependencies);
        change.blocked_by = Some(vec!["task-1".into()]);
        let next = state.update(&change, &actor("root")).unwrap();
        assert!(state.get("task-2").unwrap().ready);
        commit(&mut state, &next);
        assert!(!state.get("task-2").unwrap().ready);
        let mut edit = update("task-2", 2, Action::Edit);
        edit.description = Some("  Revised acceptance criteria  ".into());
        edit.write_scopes = Some(vec!["./src/".into()]);
        assert_eq!(
            state.update(&edit, &actor("b")).unwrap_err().code,
            "TEAM_TASK_UNAUTHORIZED"
        );
        let next = state.update(&edit, &actor("root")).unwrap();
        assert_eq!(next.description, "Revised acceptance criteria");
        assert_eq!(next.write_scopes, vec!["src"]);
        assert_eq!(state.get("task-2").unwrap().task.revision, 2);
        commit(&mut state, &next);
        assert_eq!(state.get("task-2").unwrap().task.revision, 3);
        let mut duplicate = update("task-2", 3, Action::SetDependencies);
        duplicate.blocked_by = Some(vec!["task-1".into(), "task-1".into()]);
        assert_eq!(
            state.update(&duplicate, &actor("root")).unwrap_err().code,
            "TEAM_INVALID_ARGUMENT"
        );
    }
}
