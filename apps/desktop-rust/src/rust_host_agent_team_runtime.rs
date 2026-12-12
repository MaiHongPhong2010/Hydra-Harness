//! Root-owned Agent Team mode, task transactions and model tool dispatch.

use super::{goal_runtime::CallError, subagent_runtime::SharedSubagentTree, *};
use crate::{
    agent_team::{self, Actor, List, State, TaskView, Update},
    agent_team_tools::{Request, Tool},
};

#[derive(Clone, Copy)]
pub(crate) enum Rpc {
    Get,
    SetEnabled,
}

impl Rpc {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Get => "agentTeams.get",
            Self::SetEnabled => "agentTeams.setEnabled",
        }
    }
}

struct TeamSnapshot {
    state: Arc<State>,
    has_used_model: bool,
}

impl TeamSnapshot {
    fn from_context(context: &crate::context::Context) -> Result<Self, CallError> {
        Ok(Self {
            state: context.team.clone().ok_or_else(root_required)?,
            has_used_model: context.header.is_some(),
        })
    }

    fn rpc_value(&self) -> Value {
        let mut value = self.state.projection();
        value["hasUsedModel"] = json!(self.has_used_model);
        value
    }
}

impl Chat {
    /// Return or persist the root's saved board without starting a conversation turn.
    pub(crate) async fn agent_team_rpc(self: &Arc<Self>, method: Rpc, payload: &Value) -> Value {
        if !self.native_plugins.enabled(NativePlugin::AgentTeam) {
            return failure(
                "method-not-found",
                "Agent Team is disabled on this Host",
                json!({}),
            );
        }
        let Some(id) = payload["sessionId"].as_str().filter(|id| valid_id(id)) else {
            return bad_request("Agent Team requires a sessionId");
        };
        let requested = match method {
            Rpc::Get if payload.as_object().is_some_and(|fields| fields.len() == 1) => None,
            Rpc::SetEnabled if payload.as_object().is_some_and(|fields| fields.len() == 2) => {
                let Some(enabled) = payload["enabled"].as_bool() else {
                    return bad_request("Agent Team mode must be a boolean");
                };
                Some(enabled)
            }
            _ => return bad_request("invalid Agent Team request"),
        };
        let chat = Arc::clone(self);
        let id = id.to_owned();
        self.managed(async move {
            let _disk = chat.disk.lock().await;
            let state = match chat.team_state_locked(&id).await {
                Ok(Some(state)) => state,
                Ok(None) => return session_not_found(&id),
                Err(error) => {
                    return failure(
                        error.info["code"].as_str().unwrap_or("internal"),
                        &error.message,
                        json!({"sessionId":id}),
                    )
                }
            };
            let Some(enabled) = requested.filter(|enabled| *enabled != state.state.enabled())
            else {
                return ok(state.rpc_value());
            };
            if let Some(refusal) = chat.mutation_refusal(&id) {
                return refusal;
            }
            let Ok(Some(writer)) = chat.title_writer_locked(&id).await else {
                return internal("the Team root transcript could not be opened");
            };
            if chat
                .commit_locked(&id, &writer, vec![mode_row(enabled)])
                .await
                .is_err()
            {
                return failure(
                    "TEAM_MODE_PERSISTENCE_UNCONFIRMED",
                    "the Team mode could not be saved",
                    json!({"sessionId":id}),
                );
            }
            match team_from_writer(&writer) {
                Ok(state) => ok(state.rpc_value()),
                Err(_) => internal("the Team projection is unavailable"),
            }
        })
        .await
    }

    /// Use the current live root selection to decide whether the prepared step offers Team tools.
    pub(super) async fn team_enabled_for_step(
        &self,
        id: &str,
        driver: &Driver,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<bool> {
        if !self.native_plugins.enabled(NativePlugin::AgentTeam) {
            return Ok(false);
        }
        let Some(root) = self.subagents.tree_root(id) else {
            return Ok(driver
                .writer
                .lock()
                .unwrap()
                .context
                .team
                .as_ref()
                .is_some_and(|team| team.enabled()));
        };
        let _disk = self.disk.lock().await;
        let state = self
            .team_state_locked(&root)
            .await
            .map_err(|error| io::Error::other(error.message))?;
        if !state.is_some_and(|snapshot| snapshot.state.enabled()) {
            return Ok(false);
        }
        Ok(self
            .shared_subagent_tree_locked(id, driver, cancel)
            .await
            .is_ok_and(|tree| tree.root == root))
    }

    pub(super) async fn agent_team_tool(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        tool: Tool,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, CallError> {
        let input = serde_json::from_str::<Value>(arguments)
            .map_err(|error| team_error("TEAM_INVALID_ARGUMENT", error.to_string()))?;
        let request = tool
            .parse(&input)
            .map_err(|error| team_error("TEAM_INVALID_ARGUMENT", error.to_string()))?;
        let _disk = self.disk.lock().await;
        let tree = self
            .shared_subagent_tree_locked(step.session, driver, cancel)
            .await?;
        let root = &tree.root;
        let state = self
            .team_state_locked(root)
            .await?
            .ok_or_else(root_required)?
            .state;
        if !state.enabled() {
            return Err(team_error(
                "TEAM_DISABLED",
                "enable Agent Teams for this Session before using the task board",
            ));
        }
        state.ensure_healthy()?;
        let actor = Actor {
            id: step.session.to_owned(),
            name: Some(tree.sender_name.clone()),
        };
        let task = match request {
            Request::Get { task_id } => return Ok(model_task(state.get(&task_id)?)),
            Request::List {
                status,
                owner,
                unowned,
                ready,
                cursor,
                limit,
            } => {
                let owner_id = owner
                    .as_deref()
                    .map(|name| tree.resolve(name).map(str::to_owned))
                    .transpose()?;
                let page = state.page(&List {
                    status,
                    owner_id,
                    unowned,
                    ready,
                    cursor,
                    limit,
                })?;
                let mut result =
                    json!({"tasks":page.tasks.into_iter().map(model_task).collect::<Vec<_>>()});
                if let Some(next_cursor) = page.next_cursor {
                    result["nextCursor"] = json!(next_cursor);
                }
                return Ok(result);
            }
            Request::Create(input) => {
                let config = self
                    .composition_environment()
                    .map_err(persistence_error)?
                    .agent_team_config()
                    .ok_or_else(|| {
                        team_error("TEAM_DISABLED", "Agent Team is disabled on this Host")
                    })?;
                state.create(&input, &actor, &config)?
            }
            Request::Update {
                task_id,
                expected_revision,
                action,
                subject,
                description,
                blocked_by,
                write_scopes,
                owner,
            } => {
                let owner = owner
                    .as_deref()
                    .map(|name| team_member(&tree, name))
                    .transpose()?;
                if let Some(owner) = &owner {
                    self.check_shared_participants(root, step.session, &owner.id, cancel)?;
                }
                state.update(
                    &Update {
                        task_id,
                        expected_revision,
                        action,
                        subject,
                        description,
                        blocked_by,
                        write_scopes,
                        owner,
                    },
                    &actor,
                )?
            }
        };
        let writer = self
            .title_writer_locked(root)
            .await
            .map_err(persistence_error)?
            .ok_or_else(root_required)?;
        self.check_shared_participants(root, step.session, root, cancel)?;
        let event = row("team/task", state.event_payload(&task));
        self.commit_locked(root, &writer, vec![event])
            .await
            .map_err(persistence_error)?;
        let committed = team_from_writer(&writer)?;
        Ok(model_task(committed.state.get(&task.id)?))
    }

    /// Caller holds disk and supplies the physical root id from the public agent tree or Web scope.
    async fn team_state_locked(&self, id: &str) -> Result<Option<TeamSnapshot>, CallError> {
        let (active, blank) = {
            let live = self.live.lock().unwrap();
            let session = live.get(id);
            if session
                .and_then(|node| node.header.as_ref())
                .is_some_and(|header| header.origin.is_some())
            {
                return Err(root_required());
            }
            (
                session.and_then(|node| {
                    node.activity
                        .as_ref()
                        .map(|activity| Arc::clone(&activity.writer))
                }),
                session.is_some_and(|node| node.header.is_none()),
            )
        };
        if let Some(writer) = active {
            return team_from_writer(&writer).map(Some);
        }
        let profile = self.profile.clone();
        let root = id.to_owned();
        let owner = Arc::clone(&self.owner);
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let store = Store::open(&profile).map_err(persistence_error)?;
            if let Some(artifact) = store
                .artifacts(Some(&root))
                .map_err(persistence_error)?
                .pop()
            {
                if artifact.header.origin.is_some() || artifact.header.delegation_depth() != 0 {
                    return Err(root_required());
                }
                let transcript = store.read_only(&artifact).map_err(persistence_error)?;
                return TeamSnapshot::from_context(&transcript.context).map(Some);
            }
            Ok(blank.then(|| TeamSnapshot {
                state: Arc::new(State::new(&root, 0)),
                has_used_model: false,
            }))
        })
        .await
        .map_err(persistence_error)?
    }
}

pub(super) fn mode_row(enabled: bool) -> Row {
    row("team/mode", json!({"enabled":enabled}))
}

pub(super) fn new_root_team_mode(
    environment: &crate::composition_runtime::Environment,
) -> Option<Row> {
    environment
        .agent_team_config()
        .filter(|config| config.default_enabled)
        .map(|_| mode_row(true))
}

fn team_from_writer(writer: &Arc<Mutex<Writer>>) -> Result<TeamSnapshot, CallError> {
    TeamSnapshot::from_context(&writer.lock().unwrap().context)
}

fn model_task(view: TaskView) -> Value {
    let mut value = serde_json::to_value(view).expect("validated Team task is serializable");
    let fields = value.as_object_mut().expect("Team task is an object");
    let owner_id = fields.remove("ownerId");
    if let Some(owner) = fields
        .remove("ownerName")
        .filter(|value| !value.is_null())
        .or(owner_id)
    {
        fields.insert("owner".to_owned(), owner);
    }
    value
}

fn team_member(tree: &SharedSubagentTree, name: &str) -> Result<Actor, CallError> {
    let id = tree.resolve(name)?;
    if !tree.can_own_task(id) {
        return Err(team_error(
            "TEAM_MEMBER_NOT_FOUND",
            format!("agent {name:?} is not a continuable member of this Team"),
        ));
    }
    Ok(Actor {
        id: id.to_owned(),
        name: Some(tree.member_name(id)),
    })
}

fn root_required() -> CallError {
    team_error(
        "TEAM_LEAD_REQUIRED",
        "change Team mode from the root Session",
    )
}

fn persistence_error(error: impl std::fmt::Display) -> CallError {
    team_error("TEAM_TASK_PERSISTENCE_UNCONFIRMED", error.to_string())
}

fn team_error(code: &str, message: impl Into<String>) -> CallError {
    CallError {
        message: message.into(),
        info: json!({"name":"TeamError","code":code}),
    }
}

impl From<agent_team::Error> for CallError {
    fn from(error: agent_team::Error) -> Self {
        team_error(error.code, error.message)
    }
}
