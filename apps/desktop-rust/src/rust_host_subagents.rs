//! Native subagent descriptors, provider-bound controls and exact process-local ownership.

use super::session_log::{Header, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::Mutex,
};
use tokio::sync::Notify;

const MAX_SAFE: u64 = 9_007_199_254_740_991;
pub(super) const ROOT_AGENT_NAME: &str = "lead";

pub(super) fn is_agent_name(value: &str) -> bool {
    value != ROOT_AGENT_NAME
        && (1..=32).contains(&value.len())
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub(super) fn join_agent_path(parent: Option<&str>, name: Option<&str>) -> Option<String> {
    let (parent, name) = (parent?, name?);
    Some(if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    })
}

pub(super) fn agent_address(path: Option<&str>, id: &str) -> String {
    match path {
        Some("") => ROOT_AGENT_NAME.to_owned(),
        Some(path) => path.to_owned(),
        None => id.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Mode {
    OneShot,
    Continuable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Descriptor {
    pub version: u64,
    pub mode: Mode,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_filter: Option<Value>,
}

impl Descriptor {
    pub fn decode(value: &Value) -> io::Result<Option<Self>> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("subagent descriptor must be an object"))?;
        let version = fields
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| invalid("subagent descriptor version must be an integer"))?;
        if version != 2 {
            return Ok(None);
        }
        let descriptor: Self = serde_json::from_value(value.clone()).map_err(invalid)?;
        if fields
            .get("name")
            .is_some_and(|value| value.as_str().is_none_or(|name| !is_agent_name(name)))
        {
            return Err(invalid("subagent name must be a lowercase segment of at most 32 characters other than lead"));
        }
        if descriptor.mode == Mode::Continuable && descriptor.label.is_none() {
            return Err(invalid("continuable subagent descriptor requires label"));
        }
        if descriptor.mode == Mode::OneShot
            && [
                "name",
                "agentProvider",
                "agentModel",
                "persona",
                "toolFilter",
            ]
            .iter()
            .any(|key| fields.contains_key(*key))
        {
            return Err(invalid(
                "one-shot descriptor contains continuation composition",
            ));
        }
        if let Some(filter) = &descriptor.tool_filter {
            validate_filter(filter)?;
        }
        Ok(Some(descriptor))
    }
    pub fn row(&self) -> Value {
        serde_json::to_value(self).expect("subagent descriptor is JSON-safe")
    }
}

fn validate_filter(value: &Value) -> io::Result<()> {
    let fields = value
        .as_object()
        .ok_or_else(|| invalid("subagent toolFilter must be an object"))?;
    if fields.is_empty() || fields.keys().any(|key| key != "allow" && key != "deny") {
        return Err(invalid(
            "subagent toolFilter requires only allow and/or deny",
        ));
    }
    for value in fields.values() {
        if !value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string))
        {
            return Err(invalid("subagent toolFilter requires string arrays"));
        }
    }
    Ok(())
}

pub(super) fn validate_child(
    header: &Header,
    events: &[Value],
    pending: Option<&Descriptor>,
) -> io::Result<Descriptor> {
    if header.origin.as_deref() != Some("subagent")
        || header.parent_session.as_deref().is_none_or(str::is_empty)
        || header.delegation_depth() == 0
    {
        return Err(invalid("session is not a delegated subagent"));
    }
    let suffix = &events[header.seed_length().min(events.len() as u64) as usize..];
    let descriptors: Vec<_> = suffix
        .iter()
        .filter(|event| event["type"] == "subagent/descriptor")
        .collect();
    if descriptors.is_empty() {
        if suffix.iter().any(|event| {
            matches!(
                event["type"].as_str(),
                Some("turn/start" | "request/header" | "user/message" | "assistant/message")
            )
        }) {
            return Err(invalid("subagent initial turn lacks its own descriptor"));
        }
        return pending
            .cloned()
            .ok_or_else(|| invalid("subagent has no establishing owner"));
    }
    if descriptors.len() != 1 || descriptors[0].get("surfaceOp").is_some() {
        return Err(invalid(
            "subagent descriptor must occur once outside model history",
        ));
    }
    let descriptor = Descriptor::decode(&descriptors[0]["data"])?
        .ok_or_else(|| invalid("unsupported subagent descriptor version"))?;
    let position = suffix
        .iter()
        .position(|event| std::ptr::eq(event, descriptors[0]))
        .unwrap();
    let prefix = &suffix[..position];
    if !prefix.iter().any(|event| event["type"] == "turn/start")
        || prefix
            .iter()
            .any(|event| matches!(event["type"].as_str(), Some("turn/end" | "request/header")))
    {
        return Err(invalid(
            "subagent descriptor must enter its first turn before a model request",
        ));
    }
    Ok(descriptor)
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AgentOptions {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub max_tokens: Option<u64>,
}

#[derive(Clone)]
pub(super) struct DelegationConfig {
    pub provider: String,
    pub tool_name: String,
    pub background: Mode,
    pub enable_background: bool,
    pub max_depth: Option<u64>,
    pub options: AgentOptions,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Delivery {
    Quiet,
    NextStep,
}

#[derive(Clone)]
pub(super) struct Config {
    pub limits: Limits,
    pub providers: Providers,
    pub spawn: DelegationConfig,
    pub fork: DelegationConfig,
    pub report_delivery: Delivery,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Limits {
    pub max_active_per_tree: Option<u64>,
    pub max_children_per_tree: Option<u64>,
}
impl Limits {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("subagent settings must be an object"))?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "maxActivePerTree" | "maxChildrenPerTree"))
        {
            return Err(invalid("unknown subagent setting"));
        }
        let number = |key: &str| -> io::Result<Option<u64>> {
            fields
                .get(key)
                .map(|value| {
                    value
                        .as_f64()
                        .filter(|limit| {
                            limit.is_finite()
                                && limit.fract() == 0.0
                                && *limit >= 1.0
                                && *limit <= MAX_SAFE as f64
                        })
                        .map(|limit| limit as u64)
                        .ok_or_else(|| invalid("subagent limits must be positive safe integers"))
                })
                .transpose()
        };
        Ok(Self {
            max_active_per_tree: number("maxActivePerTree")?,
            max_children_per_tree: number("maxChildrenPerTree")?,
        })
    }
    pub fn capped(self) -> bool {
        self.max_active_per_tree.is_some() || self.max_children_per_tree.is_some()
    }
}
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ProviderKind {
    Spawn,
    Fork,
}
#[derive(Clone)]
pub(super) struct Providers {
    pub spawn: String,
    pub fork: String,
}
impl Providers {
    pub fn resolve(&self, name: &str) -> Option<ProviderKind> {
        if name == self.spawn {
            Some(ProviderKind::Spawn)
        } else if name == self.fork {
            Some(ProviderKind::Fork)
        } else {
            None
        }
    }
}
fn provider_name(value: &Value, default: &str) -> io::Result<String> {
    let fields = value
        .as_object()
        .ok_or_else(|| invalid("subagent provider settings must be an object"))?;
    if fields.keys().any(|key| key != "providerName") {
        return Err(invalid("unknown subagent provider setting"));
    }
    let name=fields.get("providerName").map_or(Some(default),Value::as_str).filter(|name|!name.is_empty()&&name.len()<=128&&name.trim()==*name&&!name.chars().any(char::is_control)).ok_or_else(||invalid("subagent providerName must be a trimmed nonempty string of at most 128 UTF-8 bytes without control characters"))?;
    Ok(name.into())
}

fn parse_delegation(value: &Value, provider: &str) -> io::Result<DelegationConfig> {
    let fields = value
        .as_object()
        .ok_or_else(|| invalid("subagent tool configuration must be an object"))?;
    if fields.keys().any(|key| {
        ![
            "provider",
            "toolName",
            "enableRunInBackground",
            "backgroundMode",
            "maxDepth",
            "agentOptions",
            "persona",
            "toolFilter",
        ]
        .contains(&key.as_str())
    }) {
        return Err(invalid("unknown subagent tool setting"));
    }
    if fields.contains_key("persona") || fields.contains_key("toolFilter") {
        return Err(invalid(
            "native subagent providers do not yet support persona or toolFilter",
        ));
    }
    let text = |key: &str, default: &str| -> io::Result<String> {
        match fields.get(key) {
            Some(value) => value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    invalid("subagent provider and tool names must be non-empty strings")
                }),
            None => Ok(default.to_owned()),
        }
    };
    let default = if provider == "spawn" {
        "subagent"
    } else {
        "subagent_fork"
    };
    let provider_name = text("provider", provider)?;
    let background = match fields.get("backgroundMode") {
        Some(value) => serde_json::from_value(value.clone()).map_err(invalid)?,
        None => {
            if provider == "spawn" {
                Mode::Continuable
            } else {
                Mode::OneShot
            }
        }
    };
    let enable_background = match fields.get("enableRunInBackground") {
        Some(value) => value
            .as_bool()
            .ok_or_else(|| invalid("enableRunInBackground must be boolean"))?,
        None => true,
    };
    let max_depth = match fields.get("maxDepth") {
        Some(value) if value == "provider-managed" => None,
        Some(value) => Some(value.as_u64().filter(|n| *n <= MAX_SAFE).ok_or_else(|| {
            invalid("maxDepth must be a non-negative safe integer or provider-managed")
        })?),
        None => Some(3),
    };
    let options: AgentOptions = fields.get("agentOptions").map_or_else(
        || Ok(AgentOptions::default()),
        |value| serde_json::from_value(value.clone()).map_err(invalid),
    )?;
    if options
        .max_tokens
        .is_some_and(|value| value == 0 || value > MAX_SAFE)
    {
        return Err(invalid(
            "subagent maxTokens must be a positive safe integer",
        ));
    }
    Ok(DelegationConfig {
        provider: provider_name,
        tool_name: text("toolName", default)?,
        background,
        enable_background,
        max_depth,
        options,
    })
}

fn parse_report(report: &Value) -> io::Result<Delivery> {
    let fields = report
        .as_object()
        .ok_or_else(|| invalid("subagent report settings must be an object"))?;
    if fields.keys().any(|key| key != "reportDelivery") {
        return Err(invalid("unknown subagent report setting"));
    }
    fields
        .get("reportDelivery")
        .map_or(Ok(Delivery::NextStep), |value| {
            serde_json::from_value(value.clone()).map_err(invalid)
        })
}

pub(super) fn validate(namespace: &str, value: &Value) -> io::Result<()> {
    match namespace {
        "subagent" => Limits::parse(value).map(|_| ()),
        "subagent-spawn-in-process" => provider_name(value, "spawn").map(|_| ()),
        "subagent-fork-in-process" => provider_name(value, "fork").map(|_| ()),
        "tool-subagent" => parse_delegation(value, "spawn").map(|_| ()),
        "tool-subagent-fork" => parse_delegation(value, "fork").map(|_| ()),
        "tool-subagent-report" => parse_report(value).map(|_| ()),
        _ => Err(invalid("unknown subagent namespace")),
    }
}

impl Config {
    pub fn parse(
        service: &Value,
        spawn_provider: &Value,
        fork_provider: &Value,
        spawn: &Value,
        fork: &Value,
        report: &Value,
    ) -> io::Result<Self> {
        let report_delivery = parse_report(report)?;
        let config = Self {
            limits: Limits::parse(service)?,
            providers: Providers {
                spawn: provider_name(spawn_provider, "spawn")?,
                fork: provider_name(fork_provider, "fork")?,
            },
            spawn: parse_delegation(spawn, "spawn")?,
            fork: parse_delegation(fork, "fork")?,
            report_delivery,
        };
        if config.providers.spawn == config.providers.fork {
            return Err(invalid("subagent provider names must be distinct"));
        }
        if config.providers.resolve(&config.spawn.provider).is_none()
            || config.providers.resolve(&config.fork.provider).is_none()
        {
            return Err(invalid(
                "native subagent tool references an unavailable provider",
            ));
        }
        let names = [
            config.spawn.tool_name.as_str(),
            config.fork.tool_name.as_str(),
            "send_message",
            "interrupt_agent",
            "list_agents",
            "wait_agent",
            "report",
        ];
        if names.iter().collect::<HashSet<_>>().len() != names.len() {
            return Err(invalid("subagent tool names must be distinct"));
        }
        Ok(config)
    }
}

pub(super) fn defaults(namespace: &str) -> Value {
    match namespace {
        "subagent" => json!({}),
        "subagent-spawn-in-process" => json!({"providerName":"spawn"}),
        "subagent-fork-in-process" => json!({"providerName":"fork"}),
        "tool-subagent" => {
            json!({"provider":"spawn","toolName":"subagent","enableRunInBackground":true,"backgroundMode":"continuable","maxDepth":3})
        }
        "tool-subagent-fork" => {
            json!({"provider":"fork","toolName":"subagent_fork","enableRunInBackground":true,"backgroundMode":"one-shot","maxDepth":3})
        }
        "tool-subagent-report" => json!({"reportDelivery":"next-step"}),
        _ => Value::Null,
    }
}
pub(super) fn schema(namespace: &str) -> Value {
    if namespace == "subagent" {
        return json!({"maxActivePerTree":{"type":"number","min":1,"max":MAX_SAFE,"step":1},"maxChildrenPerTree":{"type":"number","min":1,"max":MAX_SAFE,"step":1}});
    }
    if matches!(
        namespace,
        "subagent-spawn-in-process" | "subagent-fork-in-process"
    ) {
        return json!({"providerName":{"type":"string"}});
    }
    if namespace == "tool-subagent-report" {
        return json!({"reportDelivery":{"type":"union","list":[{"type":"const","value":"quiet"},{"type":"const","value":"next-step"}]}});
    }
    json!({"provider":{"type":"string"},"toolName":{"type":"string"},"enableRunInBackground":{"type":"boolean"},"backgroundMode":{"type":"union","list":[{"type":"const","value":"one-shot"},{"type":"const","value":"continuable"}]},"maxDepth":{"type":"union","list":[{"type":"number","min":0,"step":1},{"type":"const","value":"provider-managed"}]},"agentOptions":{"type":"object","dict":{"provider":{"type":"string"},"model":{"type":"string"},"maxTokens":{"type":"number","min":1,"step":1}}}})
}

#[derive(Clone, Copy)]
pub(super) enum Rpc {
    List,
    History,
    Prompt,
    Interrupt,
}
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Tool {
    Spawn,
    Fork,
    Send,
    Interrupt,
    List,
    Wait,
    Report,
}
impl Tool {
    pub const ALL: [Self; 7] = [
        Self::Spawn,
        Self::Fork,
        Self::Send,
        Self::Interrupt,
        Self::List,
        Self::Wait,
        Self::Report,
    ];
    pub fn name(self, config: &Config) -> &str {
        match self {
            Self::Spawn => &config.spawn.tool_name,
            Self::Fork => &config.fork.tool_name,
            Self::Send => "send_message",
            Self::Interrupt => "interrupt_agent",
            Self::List => "list_agents",
            Self::Wait => "wait_agent",
            Self::Report => "report",
        }
    }
    pub fn available(self, mode: Option<Mode>) -> bool {
        !matches!(self, Self::Report) || mode == Some(Mode::Continuable)
    }
    pub fn schema(self, config: &Config) -> Value {
        let text = json!({"type":"string"});
        let (description,mut properties,required)=match self {
            Self::Spawn|Self::Fork=>{
                let deployment=if matches!(self,Self::Spawn){&config.spawn}else{&config.fork};
                let fields=json!({"description":{"type":"string","description":"A short description of the delegated task, for display."},
                    "name":{"type":"string","description":"Optional name unique among your direct children: start with a lower-case letter, use lower-case letters, digits and hyphens, and keep at most 32 characters. The root reserves lead. Omitted names use agent-1, agent-2, and so on."},
                    "prompt":{"type":"string","description":if config.providers.resolve(&deployment.provider)==Some(ProviderKind::Fork) {"Instructions for a child inheriting completed parent conversation turns; the current in-flight turn is excluded."}else{"Self-contained instructions for a fresh child with no parent conversation history."}}});
                ("Start a named child agent for delegated work in this workspace. Discovery and messaging use its returned name; its runtime delivers the eventual result.",fields,json!(["description","prompt"]))
            },
            Self::Send=>("Send a message to another agent in your tree. Working agents receive it at their next step; idle agents start a turn. Returns delivery confirmation, not a reply.",json!({"agent":{"type":"string","description":"Agent name from list_agents, such as lead or reviewer/checker; a Session id also works."},"message":text}),json!(["agent","message"])),
            Self::Interrupt=>("Request cancellation of a descendant's current turn without waiting for settlement. Queued messages remain parked, and that agent's descendants keep running.",json!({"agent":{"type":"string","description":"Name of a direct child or deeper descendant; a Session id also works."}}),json!(["agent"])),
            Self::List=>("List the root and every reachable continuable agent in your tree, including names, descriptions, activity and shared capacity. running means a turn is executing; inactive does not indicate task completion, success or failure. corrupt, unsupported and unavailable describe unreadable branches. Readable one-shot and unsupported children remain traversal nodes for their descendants.",json!({}),json!([])),
            Self::Wait=>("Wait for new input in your next-step inbox, including agent messages, completion notices and user steering. Existing unreported input returns immediately. A false timedOut means input is pending; code execution must finish before the model receives it.",json!({"timeout_ms":{"type":"integer","minimum":10000,"maximum":3600000,"description":"Wait duration in milliseconds, from 10000 through 3600000. Defaults to 30000."}}),json!([])),
            Self::Report=>("Report selected findings to your direct parent. Reporting does not end your turn.",json!({"output":text}),json!(["output"])),
        };
        if properties.is_null() {
            properties = json!({});
        }
        json!({"name":self.name(config),"description":description,"parameters":{"type":"object","additionalProperties":false,"properties":properties,"required":required}})
    }
}

pub(super) struct Output {
    pub text: String,
    pub value: Value,
}

#[derive(Clone)]
pub(super) struct Resident {
    pub parent: String,
    pub descriptor: Descriptor,
    pub addresses: Option<(String, String)>,
    pub sent_result_to_parent: bool,
    pub initial: bool,
    pub announced: bool,
    pub epoch: String,
    pub admissions: usize,
    pub pending_notice: Option<Value>,
    pub settling: bool,
    pub boundary: u64,
}
#[derive(Default)]
struct Owned {
    closed: bool,
    retired: HashSet<String>,
    residents: HashMap<String, Resident>,
    slots: HashMap<String, String>,
    pending_names: HashMap<String, PendingName>,
}

struct PendingName {
    parent: String,
    name: String,
    epoch: String,
}

pub(super) struct NameReservation<'a> {
    runtime: &'a Runtime,
    child: String,
    name: String,
    epoch: String,
}

impl NameReservation<'_> {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn release(&mut self) {
        let mut state = self.runtime.state.lock().unwrap();
        if state
            .pending_names
            .get(&self.child)
            .is_some_and(|pending| pending.epoch == self.epoch)
        {
            state.pending_names.remove(&self.child);
        }
        self.runtime.changed.notify_waiters();
    }
}

impl Drop for NameReservation<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum NameError {
    Invalid,
    Duplicate,
    Draining,
    ActivationClosing,
}

impl NameError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid => "INVALID_AGENT_NAME",
            Self::Duplicate => "DUPLICATE_AGENT_NAME",
            Self::Draining => "DRAINING",
            Self::ActivationClosing => "ACTIVATION_CLOSING",
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::Invalid => "agent name must use 1-32 lowercase letters, digits, or hyphens starting with a letter, other than lead",
            Self::Duplicate => "agent name is already used by another subagent you created; choose another name",
            Self::Draining => "subagent admission is draining",
            Self::ActivationClosing => "subagent activation is already reserved",
        }
    }
}
#[derive(Default)]
pub(super) struct Runtime {
    state: Mutex<Owned>,
    pub changed: Notify,
}
impl Runtime {
    /// Reserve a public child's sibling name against committed names and live creations.
    /// `establish` transfers the claim only when the supplied descriptor keeps this name.
    pub fn reserve_name<'a>(
        &'a self,
        parent: &str,
        id: &str,
        committed: &HashSet<String>,
        requested: Option<&str>,
    ) -> Result<NameReservation<'a>, NameError> {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.retired.contains(parent) || state.retired.contains(id) {
            return Err(NameError::Draining);
        }
        if state.pending_names.contains_key(id) || state.residents.contains_key(id) {
            return Err(NameError::ActivationClosing);
        }
        let taken = |name: &str| {
            committed.contains(name)
                || state
                    .pending_names
                    .values()
                    .any(|pending| pending.parent == parent && pending.name == name)
                || state.residents.values().any(|resident| {
                    resident.parent == parent && resident.descriptor.name.as_deref() == Some(name)
                })
        };
        let name = match requested {
            Some(name) if !is_agent_name(name) => return Err(NameError::Invalid),
            Some(name) if taken(name) => return Err(NameError::Duplicate),
            Some(name) => name.to_owned(),
            None => (1_u64..)
                .map(|ordinal| format!("agent-{ordinal}"))
                .find(|name| !taken(name))
                .expect("finite reservations leave an unused generated agent name"),
        };
        let epoch = uuid::Uuid::new_v4().to_string();
        state.pending_names.insert(
            id.into(),
            PendingName {
                parent: parent.into(),
                name: name.clone(),
                epoch: epoch.clone(),
            },
        );
        Ok(NameReservation {
            runtime: self,
            child: id.into(),
            name,
            epoch,
        })
    }

    /// Read the root already assigned to a child's live capacity reservation.
    pub fn tree_root(&self, id: &str) -> Option<String> {
        self.state.lock().unwrap().slots.get(id).cloned()
    }

    pub fn active_in_tree(&self, root: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .slots
            .values()
            .filter(|tree| tree.as_str() == root)
            .count()
    }

    pub fn reserve_capacity(
        &self,
        id: &str,
        root: &str,
        limit: Option<u64>,
    ) -> Result<(), AdmissionError> {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.retired.contains(id) || state.retired.contains(root) {
            return Err(AdmissionError::Draining);
        }
        if state.slots.contains_key(id) {
            return Err(AdmissionError::Duplicate);
        }
        if limit.is_some_and(|limit| {
            state
                .slots
                .values()
                .filter(|tree| tree.as_str() == root)
                .count() as u64
                >= limit
        }) {
            return Err(AdmissionError::Capacity);
        }
        state.slots.insert(id.into(), root.into());
        Ok(())
    }
    pub fn release_capacity(&self, id: &str) {
        self.state.lock().unwrap().slots.remove(id);
        self.changed.notify_waiters();
    }
    pub fn descriptor(&self, id: &str) -> Option<Descriptor> {
        self.state
            .lock()
            .unwrap()
            .residents
            .get(id)
            .map(|resident| resident.descriptor.clone())
    }
    pub fn resident(&self, id: &str) -> Option<Resident> {
        self.state.lock().unwrap().residents.get(id).cloned()
    }
    pub fn establish(
        &self,
        id: &str,
        parent: &str,
        descriptor: Descriptor,
        initial: bool,
        boundary: u64,
    ) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if descriptor.name.is_some() && descriptor.mode != Mode::Continuable {
            return Err(invalid(
                "only continuable public children can have agent names",
            ));
        }
        if state.closed || state.retired.contains(id) || state.retired.contains(parent) {
            return Err(invalid("subagent admission is draining"));
        }
        if let Some(resident) = state.residents.get(id) {
            if resident.parent != parent {
                return Err(invalid("subagent belongs to another parent"));
            }
            return Ok(());
        }
        if let Some(pending) = state.pending_names.get(id) {
            if pending.parent != parent || descriptor.name.as_deref() != Some(pending.name.as_str())
            {
                return Err(invalid(
                    "subagent descriptor does not match its name reservation",
                ));
            }
        }
        if descriptor.name.as_deref().is_some_and(|name| {
            state.residents.values().any(|resident| {
                resident.parent == parent && resident.descriptor.name.as_deref() == Some(name)
            }) || state.pending_names.iter().any(|(child, pending)| {
                child != id && pending.parent == parent && pending.name == name
            })
        }) {
            return Err(invalid("subagent name is already reserved by a sibling"));
        }
        state.pending_names.remove(id);
        state.residents.insert(
            id.to_owned(),
            Resident {
                parent: parent.to_owned(),
                descriptor,
                addresses: None,
                sent_result_to_parent: false,
                initial,
                announced: false,
                epoch: uuid::Uuid::new_v4().to_string(),
                admissions: 0,
                pending_notice: None,
                settling: false,
                boundary,
            },
        );
        Ok(())
    }
    pub fn announce(&self, id: &str) {
        if let Some(resident) = self.state.lock().unwrap().residents.get_mut(id) {
            resident.announced = true;
        }
    }
    pub fn set_addresses(&self, id: &str, name: &str, parent: &str) {
        if let Some(resident) = self.state.lock().unwrap().residents.get_mut(id) {
            resident.addresses = Some((name.to_owned(), parent.to_owned()));
        }
    }
    pub fn record_parent_message(&self, id: &str, target: &str) {
        if let Some(resident) = self.state.lock().unwrap().residents.get_mut(id) {
            if resident.parent == target {
                resident.sent_result_to_parent = true;
            }
        }
    }
    pub fn begin_delivery(&self, id: &str) -> io::Result<String> {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.retired.contains(id) {
            return Err(invalid("subagent admission is draining"));
        }
        let resident = state
            .residents
            .get_mut(id)
            .ok_or_else(|| invalid("subagent activation is unavailable"))?;
        if resident.pending_notice.is_some() || resident.settling {
            return Err(invalid("subagent settlement is awaiting acknowledgement"));
        }
        resident.admissions += 1;
        Ok(resident.epoch.clone())
    }
    pub fn end_delivery(&self, id: &str, epoch: &str) {
        if let Some(resident) = self
            .state
            .lock()
            .unwrap()
            .residents
            .get_mut(id)
            .filter(|resident| resident.epoch == epoch)
        {
            resident.admissions = resident
                .admissions
                .checked_sub(1)
                .expect("owned subagent admission");
        }
        self.changed.notify_waiters();
    }
    pub fn claim_settlement(&self, id: &str, notice: Value) -> Option<Resident> {
        let mut state = self.state.lock().unwrap();
        if state
            .residents
            .values()
            .any(|resident| resident.parent == id)
        {
            return None;
        }
        if !state.residents.get(id).is_some_and(|resident| {
            resident.admissions == 0 && resident.announced && !resident.settling
        }) {
            return None;
        }
        let resident = state.residents.get_mut(id).unwrap();
        if resident.pending_notice.is_none() {
            resident.pending_notice = Some(notice);
        }
        resident.settling = true;
        Some(resident.clone())
    }
    pub fn ack_settlement(&self, id: &str, epoch: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        if !state
            .residents
            .get(id)
            .is_some_and(|resident| resident.epoch == epoch && resident.settling)
        {
            return false;
        }
        state.residents.remove(id);
        state.slots.remove(id);
        self.changed.notify_waiters();
        true
    }
    pub fn release_settlement(&self, id: &str, epoch: &str) {
        if let Some(resident) = self
            .state
            .lock()
            .unwrap()
            .residents
            .get_mut(id)
            .filter(|resident| resident.epoch == epoch)
        {
            resident.settling = false;
        }
        self.changed.notify_waiters();
    }
    pub fn pending_settlements(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .residents
            .iter()
            .filter(|(_, resident)| resident.pending_notice.is_some() && !resident.settling)
            .map(|(id, _)| id.clone())
            .collect()
    }
    pub fn observe(&self, id: &str, events: &[Value]) {
        if events
            .iter()
            .any(|event| event["type"] == "subagent/descriptor")
        {
            if let Some(resident) = self.state.lock().unwrap().residents.get_mut(id) {
                resident.initial = false;
            }
        }
        self.changed.notify_waiters();
    }
    pub fn release(&self, id: &str) -> Option<Resident> {
        let mut state = self.state.lock().unwrap();
        let result = state.residents.remove(id);
        state.slots.remove(id);
        state.pending_names.remove(id);
        self.changed.notify_waiters();
        result
    }
    pub fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.pending_names.clear();
        self.changed.notify_waiters();
    }
    pub fn retire(&self, ids: &HashSet<String>) {
        let mut state = self.state.lock().unwrap();
        state.retired.extend(ids.iter().cloned());
        state
            .pending_names
            .retain(|child, pending| !ids.contains(child) && !ids.contains(&pending.parent));
        self.changed.notify_waiters();
    }
    pub fn permits(&self, id: &str) -> bool {
        let state = self.state.lock().unwrap();
        !state.closed && !state.retired.contains(id)
    }
    pub fn children(&self, parent: &str) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .residents
            .iter()
            .filter(|(_, resident)| resident.parent == parent)
            .map(|(id, _)| id.clone())
            .collect()
    }
}

pub(super) enum AdmissionError {
    Capacity,
    Draining,
    Duplicate,
}
impl AdmissionError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Capacity => "SUBAGENT_CAPACITY",
            Self::Draining => "DRAINING",
            Self::Duplicate => "ACTIVATION_CLOSING",
        }
    }
    pub fn message(&self) -> &'static str {
        match self {
            Self::Capacity => {
                "delegation tree is at its active child limit; wait for a child to settle"
            }
            Self::Draining => "subagent admission is draining",
            Self::Duplicate => "subagent capacity is already reserved",
        }
    }
}

pub(super) fn validate_admission_event(event: &Value) -> io::Result<()> {
    if event["type"] != "subagent/admission" {
        return Ok(());
    }
    if event.get("ignorable").is_some()
        || event.get("surfaceOp").is_some()
        || event["data"].as_object().is_none_or(|fields| {
            fields.len() != 1
                || !fields
                    .get("parentId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
        })
    {
        return Err(invalid(
            "invalid required log-only subagent admission record",
        ));
    }
    Ok(())
}
pub(super) fn admission_count(events: &[Value]) -> io::Result<u64> {
    let mut count = 0u64;
    for event in events
        .iter()
        .filter(|event| event["type"] == "subagent/admission")
    {
        validate_admission_event(event)?;
        count = count
            .checked_add(1)
            .filter(|count| *count <= MAX_SAFE)
            .ok_or_else(|| invalid("subagent admission count exceeds safe integer"))?;
    }
    Ok(count)
}

pub(super) struct Child {
    pub header: Header,
    pub events: Vec<Value>,
    pub descriptor: Descriptor,
}
pub(super) fn child(profile: &Path, id: &str) -> io::Result<Option<Child>> {
    let store = Store::open(profile)?;
    let Some(artifact) = store.artifacts(Some(id))?.pop() else {
        return Ok(None);
    };
    let transcript = store.read_only(&artifact)?;
    let descriptor = validate_child(&artifact.header, &transcript.events, None)?;
    Ok(Some(Child {
        header: artifact.header,
        events: transcript.events,
        descriptor,
    }))
}

/// Enumerate actual durable direct children without materializing either agent.
pub(super) const WORKFLOW_MEMBER: &str = "workflow/member";

enum CatalogChild {
    Known(Descriptor),
    Unsupported,
}

pub(super) fn catalog(
    profile: &Path,
    parent: &str,
    running: &HashSet<String>,
) -> io::Result<Vec<Value>> {
    let store = Store::open(profile)?;
    let mut artifacts = store.artifacts(None)?;
    let parents: HashSet<_> = artifacts
        .iter()
        .filter(|artifact| artifact.header.origin.as_deref() == Some("subagent"))
        .filter_map(|artifact| artifact.header.parent_session.clone())
        .collect();
    artifacts.sort_by(|a, b| {
        a.header
            .created_at
            .cmp(&b.header.created_at)
            .then_with(|| a.header.id.cmp(&b.header.id))
    });
    let mut rows = Vec::new();
    for artifact in artifacts.into_iter().filter(|artifact| {
        artifact.header.origin.as_deref() == Some("subagent")
            && artifact.header.parent_session.as_deref() == Some(parent)
    }) {
        let id = &artifact.header.id;
        match store.read_only(&artifact).and_then(|transcript| {
            let suffix=&transcript.events[artifact.header.seed_length().min(transcript.events.len() as u64) as usize..];
            if suffix.iter().any(|event| event["type"] == WORKFLOW_MEMBER) { return Ok(None) }
            let Some(event)=suffix.iter().find(|event|event["type"]=="subagent/descriptor") else{return Ok(None)};
            if Descriptor::decode(&event["data"])?.is_none(){return Ok(Some(CatalogChild::Unsupported))}
            validate_child(&artifact.header,&transcript.events,None).map(|descriptor|Some(CatalogChild::Known(descriptor)))
        }) {
            Ok(Some(CatalogChild::Known(descriptor)))=>{
                let mut row=json!({"kind":"child","id":id,"mode":descriptor.mode,"activity":if running.contains(id){"running"}else{"inactive"},"hasChildren":parents.contains(id)});
                if let Some(label)=descriptor.label{row["label"]=json!(label)}
                if let Some(name)=descriptor.name{row["name"]=json!(name)}
                rows.push(row);
            },
            Ok(Some(CatalogChild::Unsupported))=>rows.push(json!({"kind":"diagnostic","id":id,"reason":"unsupported"})),
            Ok(None)=>{},
            Err(error)=>rows.push(json!({"kind":"diagnostic","id":id,"reason":if matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::PermissionDenied|io::ErrorKind::Interrupted|io::ErrorKind::WouldBlock){"unavailable"}else{"corrupt"}})),
        }
    }
    Ok(rows)
}

pub(super) fn final_output(events: &[Value]) -> Vec<Value> {
    let message = events
        .iter()
        .rev()
        .filter(|event| event["type"] == "assistant/message")
        .find_map(|event| {
            event["data"]["message"]["content"]
                .as_array()
                .filter(|parts| !parts.is_empty())
                .cloned()
        });
    if let Some(message) = message {
        return message;
    }
    let partial = events
        .iter()
        .filter(|event| {
            event["type"] == "assistant/chunk" && event["data"]["chunk"]["type"] == "text-delta"
        })
        .filter_map(|event| event["data"]["chunk"]["text"].as_str())
        .collect::<String>();
    if partial.is_empty() {
        Vec::new()
    } else {
        vec![json!({"type":"text","text":partial})]
    }
}
pub(super) fn stop_reason(events: &[Value]) -> String {
    events
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/end")
        .and_then(|event| event["data"]["reason"]["kind"].as_str())
        .unwrap_or("error")
        .to_owned()
}
pub(super) fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

#[cfg(test)]
mod naming_tests {
    use super::*;

    fn descriptor(name: Option<&str>) -> Descriptor {
        Descriptor {
            version: 2,
            mode: Mode::Continuable,
            provider: "spawn".into(),
            name: name.map(str::to_owned),
            label: Some("Named child".into()),
            agent_provider: None,
            agent_model: None,
            persona: None,
            tool_filter: None,
        }
    }

    #[test]
    fn named_descriptors_preserve_unnamed_history_and_refuse_invalid_or_private_names() {
        let historical = descriptor(None).row();
        assert!(historical.get("name").is_none());
        assert!(Descriptor::decode(&historical)
            .unwrap()
            .unwrap()
            .name
            .is_none());
        let named = descriptor(Some("reviewer-2")).row();
        assert_eq!(
            Descriptor::decode(&named).unwrap().unwrap().name.as_deref(),
            Some("reviewer-2")
        );
        for invalid_name in [
            json!("lead"),
            json!("Reviewer"),
            json!("2-reviewer"),
            json!("with/path"),
            json!(""),
            json!("a".repeat(33)),
            Value::Null,
        ] {
            let mut row = historical.clone();
            row["name"] = invalid_name;
            assert!(Descriptor::decode(&row).is_err(), "{row}");
        }
        let mut private = named;
        private["mode"] = json!("one-shot");
        assert!(Descriptor::decode(&private).is_err());
        assert!(is_agent_name(&"a".repeat(32)));
    }

    #[test]
    fn named_paths_keep_the_root_address_and_propagate_unnamed_ancestors() {
        assert_eq!(agent_address(Some(""), "root-id"), "lead");
        assert_eq!(
            join_agent_path(Some(""), Some("reviewer")).as_deref(),
            Some("reviewer")
        );
        assert_eq!(
            join_agent_path(Some("reviewer"), Some("checker")).as_deref(),
            Some("reviewer/checker")
        );
        assert!(join_agent_path(None, Some("checker")).is_none());
        assert!(join_agent_path(Some("reviewer"), None).is_none());
        assert_eq!(agent_address(None, "historical-id"), "historical-id");
    }

    #[test]
    fn reservations_count_committed_and_live_siblings_and_release_failed_startup() {
        let runtime = Runtime::default();
        let committed = HashSet::from(["agent-1".into(), "researcher".into()]);
        let first = runtime
            .reserve_name("parent", "first", &committed, None)
            .unwrap();
        let second = runtime
            .reserve_name("parent", "second", &committed, None)
            .unwrap();
        assert_eq!(first.name(), "agent-2");
        assert_eq!(second.name(), "agent-3");
        assert!(matches!(
            runtime.reserve_name("parent", "duplicate", &committed, Some("agent-2")),
            Err(NameError::Duplicate)
        ));
        assert!(matches!(
            runtime.reserve_name("parent", "duplicate", &committed, Some("researcher")),
            Err(NameError::Duplicate)
        ));
        assert!(matches!(
            runtime.reserve_name("parent", "invalid", &committed, Some("lead")),
            Err(NameError::Invalid)
        ));
        drop(first);
        let retry = runtime
            .reserve_name("parent", "retry", &committed, None)
            .unwrap();
        assert_eq!(retry.name(), "agent-2");
        let independent = runtime
            .reserve_name(
                "other-parent",
                "independent",
                &HashSet::new(),
                Some("agent-2"),
            )
            .unwrap();
        assert_eq!(independent.name(), "agent-2");
    }

    #[test]
    fn establishing_a_name_transfers_ownership_and_stale_release_preserves_a_new_reservation() {
        let runtime = Runtime::default();
        let first = runtime
            .reserve_name("parent", "child", &HashSet::new(), Some("reviewer"))
            .unwrap();
        assert!(runtime
            .establish("child", "parent", descriptor(None), true, 0)
            .is_err());
        runtime
            .establish("child", "parent", descriptor(Some(first.name())), true, 0)
            .unwrap();
        drop(first);
        assert!(matches!(
            runtime.reserve_name("parent", "sibling", &HashSet::new(), Some("reviewer")),
            Err(NameError::Duplicate)
        ));
        runtime.release("child");
        assert!(matches!(
            runtime.reserve_name(
                "parent",
                "sibling",
                &HashSet::from(["reviewer".into()]),
                Some("reviewer")
            ),
            Err(NameError::Duplicate)
        ));
        let stale = runtime
            .reserve_name("parent", "retry", &HashSet::new(), Some("reviewer"))
            .unwrap();
        runtime.release("retry");
        let mut current = runtime
            .reserve_name("parent", "retry", &HashSet::new(), Some("reviewer"))
            .unwrap();
        drop(stale);
        assert!(matches!(
            runtime.reserve_name("parent", "blocked", &HashSet::new(), Some("reviewer")),
            Err(NameError::Duplicate)
        ));
        current.release();
        current.release();
        assert!(runtime
            .reserve_name("parent", "released", &HashSet::new(), Some("reviewer"))
            .is_ok());
    }

    #[test]
    fn name_admission_closes_with_its_owner_and_tree_root_uses_existing_capacity() {
        let runtime = Runtime::default();
        assert!(runtime.reserve_capacity("child", "root", None).is_ok());
        assert_eq!(runtime.tree_root("child").as_deref(), Some("root"));
        runtime.release_capacity("child");
        assert!(runtime.tree_root("child").is_none());
        let held = runtime
            .reserve_name("parent", "child", &HashSet::new(), None)
            .unwrap();
        runtime.retire(&HashSet::from(["parent".into()]));
        assert!(matches!(
            runtime.reserve_name("parent", "later", &HashSet::new(), None),
            Err(NameError::Draining)
        ));
        drop(held);
        let held = runtime
            .reserve_name("independent", "next", &HashSet::new(), None)
            .unwrap();
        runtime.close();
        assert!(matches!(
            runtime.reserve_name("independent", "closed", &HashSet::new(), None),
            Err(NameError::Draining)
        ));
        drop(held);
    }
}

#[cfg(test)]
#[path = "rust_host_subagent_schema_tests.rs"]
mod schema_tests;

#[cfg(test)]
mod tests {
    use super::*;
    fn descriptor() -> Descriptor {
        Descriptor {
            version: 2,
            mode: Mode::Continuable,
            provider: "spawn".into(),
            name: None,
            label: Some("Child work".into()),
            agent_provider: None,
            agent_model: None,
            persona: None,
            tool_filter: None,
        }
    }
    #[test]
    fn descriptors_are_strict_and_owned_by_the_child_suffix() {
        let record = descriptor().row();
        assert!(Descriptor::decode(&record).unwrap().is_some());
        let mut extra = record.clone();
        extra["extra"] = json!(true);
        assert!(Descriptor::decode(&extra).is_err());
        let mut future = record;
        future["version"] = json!(3);
        assert!(Descriptor::decode(&future).unwrap().is_none());
    }
    #[test]
    fn runtime_reservation_keeps_exact_parent_and_closes_selected_admission() {
        let runtime = Runtime::default();
        runtime
            .establish("child", "parent", descriptor(), true, 0)
            .unwrap();
        assert!(runtime
            .establish("child", "other", descriptor(), false, 0)
            .is_err());
        runtime.retire(&HashSet::from(["parent".into()]));
        assert!(runtime
            .establish("sibling", "parent", descriptor(), true, 0)
            .is_err());
        runtime
            .establish("independent", "another-parent", descriptor(), true, 0)
            .unwrap();
        runtime.close();
        assert!(runtime
            .establish("later", "another-parent", descriptor(), true, 0)
            .is_err());
    }
    #[test]
    fn native_configuration_defaults_to_continuable_spawn_and_foreground_fork() {
        let config = Config::parse(
            &json!({}),
            &json!({}),
            &json!({}),
            &json!({}),
            &json!({}),
            &json!({}),
        )
        .unwrap();
        assert_eq!(config.spawn.background, Mode::Continuable);
        assert_eq!(config.fork.background, Mode::OneShot);
        assert_eq!(Tool::Spawn.name(&config), "subagent");
        assert!(!Tool::Report.available(None));
        assert!(Tool::Report.available(Some(Mode::Continuable)));
        assert!(Config::parse(
            &json!({}),
            &json!({}),
            &json!({}),
            &json!({"maxDepth":-1}),
            &json!({}),
            &json!({})
        )
        .is_err());
        assert!(Config::parse(
            &json!({}),
            &json!({}),
            &json!({}),
            &json!({"persona":"unsupported"}),
            &json!({}),
            &json!({})
        )
        .is_err());
    }

    #[test]
    fn settlement_keeps_the_exact_notice_until_acknowledged_and_excludes_other_admission() {
        let runtime = Runtime::default();
        runtime
            .establish("child", "parent", descriptor(), false, 0)
            .unwrap();
        runtime.announce("child");
        let first = runtime
            .claim_settlement(
                "child",
                json!({"id":"stable-outcome","content":"actual result"}),
            )
            .unwrap();
        assert!(runtime.resident("child").is_some());
        assert!(runtime.begin_delivery("child").is_err());
        assert!(runtime.claim_settlement("child", Value::Null).is_none());
        runtime.release_settlement("child", &first.epoch);
        let retry = runtime
            .claim_settlement("child", json!({"id":"different-id"}))
            .unwrap();
        assert_eq!(retry.pending_notice, first.pending_notice);
        assert!(!runtime.ack_settlement("child", "wrong-activation"));
        assert!(runtime.ack_settlement("child", &retry.epoch));
        assert!(runtime.resident("child").is_none());
    }

    #[test]
    fn pending_capacity_is_atomic_tree_shared_and_released_by_resident_acknowledgement() {
        let runtime = std::sync::Arc::new(Runtime::default());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads = (0..8)
            .map(|number| {
                let runtime = runtime.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    let id = format!("child-{number}");
                    runtime
                        .reserve_capacity(&id, "root", Some(1))
                        .ok()
                        .map(|()| id)
                })
            })
            .collect::<Vec<_>>();
        let accepted = threads
            .into_iter()
            .filter_map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(accepted.len(), 1);
        assert!(runtime
            .reserve_capacity("independent", "other-root", Some(1))
            .is_ok());
        let child = &accepted[0];
        runtime
            .establish(child, "parent", descriptor(), false, 0)
            .unwrap();
        runtime.announce(child);
        assert!(matches!(
            runtime.reserve_capacity("nested", "root", Some(1)),
            Err(AdmissionError::Capacity)
        ));
        let claim = runtime.claim_settlement(child, Value::Null).unwrap();
        assert!(runtime.ack_settlement(child, &claim.epoch));
        assert!(runtime.reserve_capacity("nested", "root", Some(1)).is_ok());
        runtime.release_capacity("nested");
        assert!(runtime
            .reserve_capacity("replacement", "root", Some(1))
            .is_ok());
    }
    #[test]
    fn deployment_limits_and_provider_bindings_validate_without_inventing_service_defaults() {
        assert!(!Limits::parse(&json!({})).unwrap().capped());
        for value in [
            json!({"maxActivePerTree":0}),
            json!({"maxChildrenPerTree":-1}),
            json!({"maxActivePerTree":null}),
            json!({"maxChildrenPerTree":1.5}),
            json!({"unknown":1}),
        ] {
            assert!(Limits::parse(&value).is_err());
        }
        let config = Config::parse(
            &json!({"maxActivePerTree":4,"maxChildrenPerTree":8}),
            &json!({"providerName":"fork"}),
            &json!({"providerName":"spawn"}),
            &json!({}),
            &json!({}),
            &json!({}),
        )
        .unwrap();
        assert!(config.providers.resolve(&config.spawn.provider) == Some(ProviderKind::Fork));
        assert!(config.providers.resolve(&config.fork.provider) == Some(ProviderKind::Spawn));
        assert!(Config::parse(
            &json!({}),
            &json!({"providerName":"same"}),
            &json!({"providerName":"same"}),
            &json!({"provider":"same"}),
            &json!({"provider":"same"}),
            &json!({})
        )
        .is_err());
        for name in ["", " leading", "control\n", &"x".repeat(129)] {
            assert!(provider_name(&json!({"providerName":name}), "spawn").is_err());
        }
        assert_eq!(
            admission_count(&[json!({"type":"subagent/admission","data":{"parentId":"parent"}})])
                .unwrap(),
            1
        );
        assert!(admission_count(&[
            json!({"type":"subagent/admission","data":{"parentId":"parent","extra":true}})
        ])
        .is_err());
        for mutation in [
            json!({"ignorable":true}),
            json!({"ignorable":false}),
            json!({"ignorable":null}),
            json!({"surfaceOp":{}}),
        ] {
            let mut event = json!({"type":"subagent/admission","data":{"parentId":"parent"}});
            event
                .as_object_mut()
                .unwrap()
                .extend(mutation.as_object().unwrap().clone());
            assert!(validate_admission_event(&event).is_err());
            assert!(admission_count(&[event]).is_err());
        }
        assert!(validate_admission_event(&json!({"type":"other","ignorable":true})).is_ok());
    }
}
