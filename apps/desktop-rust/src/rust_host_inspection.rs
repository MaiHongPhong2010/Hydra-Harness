//! Process-local Cordis definition inventory and the complete mirrored Client inspect directory.
//!
//! Native built-ins and installed MCP/WASM bundles have their own registries. They are not
//! session-owned Cordis definitions. No native cordis_define provider is composed yet, so this
//! registry starts vacant; publishing a definition here neither executes it nor invents a run.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::Mutex,
    time::Duration,
};
use tokio::sync::{broadcast, oneshot, watch};
use uuid::Uuid;

pub const ENDPOINTS: &[&str] = &[
    "dynamicCordisRunner/undefineFromPanel",
    "dynamicCordisRunner/runHostHalf",
    "dynamicCordisRunner/getClientCode",
    "dynamicCordisRunner/resolveRequestRun",
    "dynamicCordisRunner/settleUserRun",
    "dynamicCordisRunner/stopFromPanel",
    "dynamicCordisRunner/syncInspectManifest",
    "dynamicCordisRunner/resolveInspectQuery",
    "dynamicCordisRunner/inventory",
    "dynamicCordisRunner/reportRenderFailure",
    "dynamicCordisRunner/reportClientGuardFailure",
    "dynamicCordisRunner/invoke",
];

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Package {
    pub package_id: String,
    pub name: String,
    pub purpose: String,
    pub has_host_half: bool,
    pub has_client_half: bool,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Run {
    pub plugin_run_id: String,
    pub package_id: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    AwaitingApproval,
    StartingHost,
    ClientPending,
    Running,
    Waiting,
    Rejected,
    Failed,
    Cancelled,
    Stopped,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Run,
    Update,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HalfStatus {
    Absent,
    Pending,
    Stopped,
    Running,
    Waiting,
    Failed,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Half {
    pub status: HalfStatus,
    pub waiting_for: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Approval,
    HostLoad,
    HostApply,
    ClientLoad,
    ClientApply,
    ClientRender,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Diagnostic {
    pub phase: Phase,
    pub message: String,
    pub plugin_id: String,
    pub package_id: String,
    pub plugin_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attempt {
    pub plugin_run_id: String,
    pub package_id: String,
    pub mode: Mode,
    pub status: Status,
    pub host: Half,
    pub client: Half,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires_approval: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Diagnostic>,
}

/// Source-free metadata published by a real session-owned definition provider.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedRow {
    pub plugin_id: String,
    pub agent_id: String,
    pub packages: Vec<Package>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_package_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_package_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_run: Option<Run>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_run: Option<Attempt>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Method {
    name: String,
    description: String,
    input_schema: Value,
    output_schema: Value,
}
#[derive(Clone, Deserialize, Serialize)]
struct Provider {
    id: String,
    description: String,
    methods: Vec<Method>,
}

#[derive(Default)]
struct State {
    closed: bool,
    client: Option<Vec<Provider>>,
    rows: Vec<OwnedRow>,
    pending: HashMap<String, Pending>,
}
#[derive(Default)]
pub struct Inspection {
    state: Mutex<State>,
}

struct Pending {
    agent: String,
    output_schema: Value,
    answer: oneshot::Sender<io::Result<Value>>,
    host: broadcast::Sender<Value>,
}

impl Pending {
    fn settle(self, request: &str, result: io::Result<Value>) -> bool {
        let accepted = self.answer.send(result).is_ok();
        let _ = self.host.send(remote_event(
            "cordis/inspect-query-resolved",
            json!({"requestId":request}),
        ));
        accepted
    }
}

struct QueryGuard<'a> {
    inspection: &'a Inspection,
    request: String,
}

impl Drop for QueryGuard<'_> {
    fn drop(&mut self) {
        if let Some(pending) = self
            .inspection
            .state
            .lock()
            .unwrap()
            .pending
            .remove(&self.request)
        {
            pending.settle(
                &self.request,
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Client Cordis inspect query was cancelled.",
                )),
            );
        }
    }
}

fn remote_event(event: &str, argument: Value) -> Value {
    json!({"type":"host/remote-event","event":event,"args":[argument]})
}

fn failure(code: &str, message: impl Into<String>) -> Value {
    json!({"ok":false,"error":{"code":code,"message":message.into(),"details":{}}})
}
fn nonblank(value: &str) -> bool {
    !value.chars().all(|ch|matches!(ch,'\u{0009}'..='\u{000d}'|'\u{0020}'|'\u{00a0}'|'\u{1680}'|'\u{2000}'..='\u{200a}'|'\u{2028}'|'\u{2029}'|'\u{202f}'|'\u{205f}'|'\u{3000}'|'\u{feff}'))
}

impl Inspection {
    /// Handle named Typert arguments, with the same source-free inventory and null sync result.
    pub fn rpc(&self, endpoint: &str, payload: &Value) -> Value {
        let Some(fields) = payload.as_object().filter(|fields| fields.len() == 1) else {
            return failure(
                "bad-request",
                "Remote payload must contain exactly one args object.",
            );
        };
        let Some(args) = fields.get("args").and_then(Value::as_object) else {
            return failure(
                "bad-request",
                "Remote payload must contain exactly one args object.",
            );
        };
        match endpoint {
            "dynamicCordisRunner/resolveInspectQuery" => {
                if args.len() != 3 {
                    return failure(
                        "bad-request",
                        "Inspect resolution requires agentId, requestId and resolution.",
                    );
                }
                let Some(agent) = args
                    .get("agentId")
                    .and_then(Value::as_str)
                    .filter(|agent| nonblank(agent))
                else {
                    return failure(
                        "bad-request",
                        "Inspect resolution requires a non-empty agentId.",
                    );
                };
                let Some(request) = args
                    .get("requestId")
                    .and_then(Value::as_str)
                    .filter(|request| nonblank(request))
                else {
                    return failure(
                        "bad-request",
                        "Inspect resolution requires a non-empty requestId.",
                    );
                };
                let Some(resolution) = args.get("resolution").and_then(Value::as_object) else {
                    return failure("bad-request", "Invalid Client inspect resolution.");
                };
                let valid = match resolution.get("ok").and_then(Value::as_bool) {
                    Some(true) => resolution.contains_key("data"),
                    Some(false) => {
                        resolution
                            .get("reason")
                            .and_then(Value::as_str)
                            .is_some_and(|reason| {
                                [
                                    "provider-missing",
                                    "method-missing",
                                    "invalid-input",
                                    "provider-error",
                                    "cancelled",
                                ]
                                .contains(&reason)
                            })
                            && resolution.get("message").is_some_and(Value::is_string)
                    }
                    None => false,
                };
                if !valid {
                    return failure("bad-request", "Invalid Client inspect resolution.");
                }
                let mut state = self.state.lock().unwrap();
                let accepted = state.pending.get(request).is_some_and(|pending| {
                    pending.agent == agent
                        && resolution["ok"] == true
                        && super::workflow_structured::matches_schema(
                            &pending.output_schema,
                            &resolution["data"],
                        )
                });
                if !accepted {
                    return json!({"ok":true,"value":{"accepted":false}});
                }
                let pending = state.pending.remove(request).unwrap();
                let accepted = pending.settle(request, Ok(resolution["data"].clone()));
                json!({"ok":true,"value":{"accepted":accepted}})
            }
            "dynamicCordisRunner/inventory" => {
                if !args.is_empty() {
                    return failure("bad-request", "Cordis inventory accepts no arguments.");
                }
                let state = self.state.lock().unwrap();
                if state.closed {
                    return failure("service-unavailable", "Cordis inspection is shutting down.");
                }
                json!({"ok":true,"value":state.rows})
            }
            "dynamicCordisRunner/syncInspectManifest" => {
                if args.len() != 1 || !args.contains_key("providers") {
                    return failure(
                        "bad-request",
                        "Inspect synchronization requires exactly the providers argument.",
                    );
                }
                let providers = match validate_manifest(&args["providers"]) {
                    Ok(providers) => providers,
                    Err(error) => return failure("internal", error.to_string()),
                };
                let mut state = self.state.lock().unwrap();
                if state.closed {
                    return failure("service-unavailable", "Cordis inspection is shutting down.");
                }
                state.client = Some(providers);
                json!({"ok":true,"value":null})
            }
            _ => failure(
                "method-unavailable",
                "The native Host has not composed this dynamic Cordis execution method.",
            ),
        }
    }

    /// Query one declared Client method for the exact requesting session.
    /// The caller supplies its tool deadline and cancellation signal. Pending requests are
    /// removed when answered, timed out, cancelled, dropped or shut down.
    pub async fn query(
        &self,
        agent_id: &str,
        provider: &str,
        method: &str,
        input: Option<Value>,
        timeout: Duration,
        cancel: &watch::Receiver<bool>,
        host: &broadcast::Sender<Value>,
    ) -> io::Result<Value> {
        if !nonblank(agent_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Client Cordis inspect query requires a session.",
            ));
        }
        let request = Uuid::new_v4().to_string();
        let response = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Cordis inspection is shutting down.",
                ));
            }
            let provider = state
                .client
                .as_ref()
                .and_then(|providers| providers.iter().find(|candidate| candidate.id == provider))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("Client Cordis inspect provider \"{provider}\" is not registered"),
                    )
                })?;
            let method = provider
                .methods
                .iter()
                .find(|candidate| candidate.name == method)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!(
                            "Cordis inspect provider \"{}\" has no method \"{method}\"",
                            provider.id
                        ),
                    )
                })?;
            if !super::workflow_structured::matches_schema(
                &method.input_schema,
                input
                    .as_ref()
                    .filter(|input| !input.is_null())
                    .unwrap_or(&json!({})),
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "Client Cordis inspect {}.{} rejected input",
                        provider.id, method.name
                    ),
                ));
            }
            if *cancel.borrow() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Client Cordis inspect query was cancelled.",
                ));
            }
            let mut payload = json!({"requestId":request,"agentId":agent_id,"provider":provider.id,"method":method.name});
            if let Some(input) = input {
                payload["input"] = input;
            }
            let output_schema = method.output_schema.clone();
            let (answer, response) = oneshot::channel();
            state.pending.insert(
                request.clone(),
                Pending {
                    agent: agent_id.to_owned(),
                    output_schema,
                    answer,
                    host: host.clone(),
                },
            );
            if host
                .send(remote_event("cordis/inspect-query", payload))
                .is_err()
            {
                state.pending.remove(&request);
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "No Client is connected to answer Cordis inspect queries.",
                ));
            }
            response
        };
        let _pending = QueryGuard {
            inspection: self,
            request,
        };
        let mut cancel = cancel.clone();
        tokio::select! {
            biased;
            _ = cancel.wait_for(|cancelled| *cancelled) => Err(io::Error::new(io::ErrorKind::Interrupted, "Client Cordis inspect query was cancelled.")),
            response = response => response.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::NotConnected, "Cordis inspection is shutting down."))),
            _ = tokio::time::sleep(timeout) => Err(io::Error::new(io::ErrorKind::TimedOut, "Client Cordis inspect query timed out.")),
        }
    }

    /// A missing snapshot differs from a connected Client explicitly publishing no providers.
    pub fn client_manifest(&self) -> Option<Value> {
        self.state
            .lock()
            .unwrap()
            .client
            .as_ref()
            .map(|providers| json!(providers))
    }

    /// Replace one existing owner's row while retaining plugin and package definition order.
    #[allow(dead_code)] // The native cordis_define provider will publish here; no wire method fabricates definitions.
    pub fn publish_owned(&self, owner: &str, row: OwnedRow) -> io::Result<()> {
        validate_owned(owner, &row)?;
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::Error::other("Cordis inspection is shutting down."));
        }
        if state
            .rows
            .iter()
            .filter(|prior| prior.plugin_id != row.plugin_id)
            .any(|prior| {
                prior.packages.iter().any(|package| {
                    row.packages
                        .iter()
                        .any(|candidate| candidate.package_id == package.package_id)
                })
            })
        {
            return Err(io::Error::other(
                "A Cordis package identity already belongs to another plugin.",
            ));
        }
        if let Some(index) = state
            .rows
            .iter()
            .position(|prior| prior.plugin_id == row.plugin_id)
        {
            let prior = &state.rows[index];
            if prior.agent_id != owner {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Cordis definition belongs to another session.",
                ));
            }
            if prior.packages.len() > row.packages.len()
                || prior
                    .packages
                    .iter()
                    .zip(&row.packages)
                    .any(|(prior, next)| json!(prior) != json!(next))
            {
                return Err(io::Error::other("Defined Cordis package versions are immutable and retain their definition order."));
            }
            state.rows[index] = row;
        } else {
            state.rows.push(row);
        }
        Ok(())
    }

    /// Removing a session-owned definition never removes another session's rows.
    #[allow(dead_code)] // Used by a future native dynamic lifecycle provider, not by the inventory reader.
    pub fn remove_owned(&self, owner: &str, plugin: &str) -> io::Result<bool> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::Error::other("Cordis inspection is shutting down."));
        }
        let Some(index) = state.rows.iter().position(|row| row.plugin_id == plugin) else {
            return Ok(false);
        };
        if state.rows[index].agent_id != owner {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cordis definition belongs to another session.",
            ));
        }
        state.rows.remove(index);
        Ok(true)
    }

    /// Close admission and settle every pending query before clearing owned snapshots.
    pub fn shutdown(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.client = None;
        state.rows.clear();
        for (request, pending) in state.pending.drain() {
            pending.settle(
                &request,
                Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Cordis inspection is shutting down.",
                )),
            );
        }
    }
}

fn validate_owned(owner: &str, row: &OwnedRow) -> io::Result<()> {
    let invalid = || io::Error::other("Invalid session-owned Cordis inventory metadata.");
    if !nonblank(owner)
        || row.agent_id != owner
        || !nonblank(&row.plugin_id)
        || row.packages.is_empty()
    {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    for package in &row.packages {
        if !nonblank(&package.package_id)
            || !nonblank(&package.name)
            || !nonblank(&package.purpose)
            || (!package.has_host_half && !package.has_client_half)
            || !ids.insert(package.package_id.as_str())
        {
            return Err(invalid());
        }
    }
    for package in [&row.current_package_id, &row.next_package_id]
        .into_iter()
        .flatten()
    {
        if !ids.contains(package.as_str()) {
            return Err(invalid());
        }
    }
    if let Some(run) = &row.active_run {
        if !nonblank(&run.plugin_run_id) || !ids.contains(run.package_id.as_str()) {
            return Err(invalid());
        }
    }
    if let Some(run) = &row.latest_run {
        if !nonblank(&run.plugin_run_id) || !ids.contains(run.package_id.as_str()) {
            return Err(invalid());
        }
        if let Some(error) = &run.error {
            if error.plugin_id != row.plugin_id
                || error.package_id != run.package_id
                || error.plugin_run_id != run.plugin_run_id
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}
fn validate_manifest(value: &Value) -> io::Result<Vec<Provider>> {
    let providers: Vec<Provider> = serde_json::from_value(value.clone())
        .map_err(|_| io::Error::other("Invalid Cordis inspect provider manifest."))?;
    let mut ids = HashSet::new();
    for provider in &providers {
        if !nonblank(&provider.id) || !nonblank(&provider.description) || !ids.insert(&provider.id)
        {
            return Err(io::Error::other(
                "Inspect providers require distinct non-empty ids and descriptions.",
            ));
        }
        let mut names = HashSet::new();
        for method in &provider.methods {
            if !nonblank(&method.name)
                || !nonblank(&method.description)
                || !names.insert(&method.name)
            {
                return Err(io::Error::other(
                    "Inspect methods require distinct non-empty names and descriptions.",
                ));
            }
            supported_schema(&method.input_schema)?;
            supported_schema(&method.output_schema)?;
        }
    }
    Ok(providers)
}

/// Enforce the canonical tools/json-schema subset; unsupported keywords never become inert promises.
pub(super) fn supported_schema(root: &Value) -> io::Result<()> {
    let mut pending = vec![root];
    let invalid = || io::Error::other("Unsupported Cordis inspect JSON schema.");
    let scoped = [
        "properties",
        "required",
        "additionalProperties",
        "items",
        "enum",
        "const",
        "minimum",
        "maximum",
    ];
    while let Some(value) = pending.pop() {
        let node = value.as_object().ok_or_else(invalid)?;
        if node.keys().any(|key| {
            ![
                "type",
                "oneOf",
                "properties",
                "required",
                "additionalProperties",
                "items",
                "enum",
                "const",
                "minimum",
                "maximum",
                "description",
                "title",
                "default",
                "examples",
            ]
            .contains(&key.as_str())
        }) {
            return Err(invalid());
        }
        if ["description", "title"]
            .iter()
            .any(|key| node.get(*key).is_some_and(|value| !value.is_string()))
        {
            return Err(invalid());
        }
        if let Some(branches) = node.get("oneOf") {
            if node.contains_key("type") || scoped.iter().any(|key| node.contains_key(*key)) {
                return Err(invalid());
            }
            let branches = branches
                .as_array()
                .filter(|branches| branches.len() >= 2)
                .ok_or_else(invalid)?;
            pending.extend(branches);
            continue;
        }
        let Some(kind) = node.get("type") else {
            if scoped.iter().any(|key| node.contains_key(*key)) {
                return Err(invalid());
            }
            continue;
        };
        let kind = kind.as_str().ok_or_else(invalid)?;
        if ![
            "object", "array", "string", "number", "integer", "boolean", "null",
        ]
        .contains(&kind)
        {
            return Err(invalid());
        }
        for key in scoped {
            if node.contains_key(key)
                && !match key {
                    "properties" | "required" | "additionalProperties" => kind == "object",
                    "items" => kind == "array",
                    "minimum" | "maximum" => kind == "number" || kind == "integer",
                    _ => !["object", "array"].contains(&kind),
                }
            {
                return Err(invalid());
            }
        }
        if let Some(properties) = node.get("properties") {
            pending.extend(properties.as_object().ok_or_else(invalid)?.values());
        }
        if let Some(required) = node.get("required") {
            for key in required.as_array().ok_or_else(invalid)? {
                let key = key.as_str().ok_or_else(invalid)?;
                if !node
                    .get("properties")
                    .and_then(Value::as_object)
                    .is_some_and(|properties| properties.contains_key(key))
                {
                    return Err(invalid());
                }
            }
        }
        if node
            .get("additionalProperties")
            .is_some_and(|value| !value.is_boolean())
        {
            return Err(invalid());
        }
        if let Some(items) = node.get("items") {
            pending.push(items);
        }
        let matches = |value: &Value| match kind {
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value
                .as_f64()
                .is_some_and(|number| number.is_finite() && number.fract() == 0.0),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => false,
        };
        if let Some(allowed) = node.get("enum") {
            let allowed = allowed
                .as_array()
                .filter(|array| !array.is_empty())
                .ok_or_else(invalid)?;
            if allowed.iter().any(|value| !matches(value)) {
                return Err(invalid());
            }
        }
        if let Some(value) = node.get("const") {
            if !matches(value)
                || node
                    .get("enum")
                    .and_then(Value::as_array)
                    .is_some_and(|allowed| {
                        !allowed.iter().any(|candidate| {
                            candidate == value
                                || candidate.as_f64().is_some()
                                    && candidate.as_f64() == value.as_f64()
                        })
                    })
            {
                return Err(invalid());
            }
        }
        if ["minimum", "maximum"]
            .iter()
            .any(|key| node.get(*key).is_some_and(|value| !value.is_number()))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn provider(id: &str) -> Value {
        json!({"id":id,"description":"Actual page inspect provider","methods":[{"name":"read","description":"Read current state","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"outputSchema":{"description":"Any provider-owned JSON"}}]})
    }

    fn client(inspection: &Inspection) {
        let mut manifest = provider("Slots");
        manifest["methods"][0]["outputSchema"] = json!({"type":"integer","minimum":0});
        assert_eq!(
            inspection.rpc(
                "dynamicCordisRunner/syncInspectManifest",
                &json!({"args":{"providers":[manifest]}})
            )["ok"],
            true
        );
    }

    fn resolve(inspection: &Inspection, agent: &str, request: &str, resolution: Value) -> Value {
        inspection.rpc(
            "dynamicCordisRunner/resolveInspectQuery",
            &json!({"args":{"agentId":agent,"requestId":request,"resolution":resolution}}),
        )["value"]
            .clone()
    }

    #[tokio::test]
    async fn client_query_routes_declared_input_and_accepts_the_first_valid_exact_session_answer() {
        let inspection = Inspection::default();
        client(&inspection);
        let (_cancel, signal) = watch::channel(false);
        let (host, mut events) = broadcast::channel(16);
        let query = inspection.query(
            "session-a",
            "Slots",
            "read",
            None,
            Duration::from_secs(30),
            &signal,
            &host,
        );
        tokio::pin!(query);
        let requested = tokio::select! {
            result = &mut query => panic!("query settled before a Client answer: {result:?}"),
            event = events.recv() => event.unwrap(),
        };
        let request = requested["args"][0]["requestId"].as_str().unwrap();
        assert!(Uuid::parse_str(request).is_ok());
        assert_eq!(
            requested,
            remote_event(
                "cordis/inspect-query",
                json!({"requestId":request,"agentId":"session-a","provider":"Slots","method":"read"})
            )
        );
        for (agent, resolution) in [
            ("session-b", json!({"ok":true,"data":1})),
            ("session-a", json!({"ok":true,"data":-1})),
            (
                "session-a",
                json!({"ok":false,"reason":"provider-missing","message":"This page does not own the provider"}),
            ),
        ] {
            assert_eq!(
                resolve(&inspection, agent, request, resolution),
                json!({"accepted":false})
            );
            assert_eq!(inspection.state.lock().unwrap().pending.len(), 1);
            assert!(events.try_recv().is_err());
        }
        assert_eq!(
            resolve(
                &inspection,
                "session-a",
                request,
                json!({"ok":true,"data":2})
            ),
            json!({"accepted":true})
        );
        assert_eq!(
            resolve(
                &inspection,
                "session-a",
                request,
                json!({"ok":true,"data":3})
            ),
            json!({"accepted":false})
        );
        assert_eq!(query.await.unwrap(), json!(2));
        assert_eq!(
            events.recv().await.unwrap(),
            remote_event(
                "cordis/inspect-query-resolved",
                json!({"requestId":request})
            )
        );
        assert!(inspection.state.lock().unwrap().pending.is_empty());
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn client_query_cancellation_timeout_drop_and_shutdown_release_pending_requests() {
        for mode in ["cancel", "timeout", "drop", "shutdown"] {
            let inspection = Inspection::default();
            client(&inspection);
            let (cancel, signal) = watch::channel(false);
            let (host, mut events) = broadcast::channel(16);
            let request;
            {
                let deadline = if mode == "timeout" {
                    Duration::from_millis(1)
                } else {
                    Duration::from_secs(30)
                };
                let query = inspection.query(
                    "session-a",
                    "Slots",
                    "read",
                    Some(Value::Null),
                    deadline,
                    &signal,
                    &host,
                );
                tokio::pin!(query);
                let requested = tokio::select! {
                    result = &mut query => panic!("query settled before its lifecycle action: {result:?}"),
                    event = events.recv() => event.unwrap(),
                };
                assert_eq!(requested["args"][0]["input"], Value::Null);
                request = requested["args"][0]["requestId"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let expected = match mode {
                    "cancel" => {
                        cancel.send(true).unwrap();
                        Some(io::ErrorKind::Interrupted)
                    }
                    "timeout" => Some(io::ErrorKind::TimedOut),
                    "shutdown" => {
                        inspection.shutdown();
                        Some(io::ErrorKind::NotConnected)
                    }
                    "drop" => None,
                    _ => unreachable!(),
                };
                if let Some(expected) = expected {
                    assert_eq!(query.await.unwrap_err().kind(), expected);
                }
            }
            assert!(
                inspection.state.lock().unwrap().pending.is_empty(),
                "{mode}"
            );
            assert_eq!(
                events.recv().await.unwrap(),
                remote_event(
                    "cordis/inspect-query-resolved",
                    json!({"requestId":request})
                ),
                "{mode}"
            );
            assert_eq!(
                resolve(
                    &inspection,
                    "session-a",
                    &request,
                    json!({"ok":true,"data":1})
                ),
                json!({"accepted":false})
            );
            assert!(events.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn client_queries_reject_missing_methods_invalid_input_closed_clients_and_pre_cancelled_calls(
    ) {
        let inspection = Inspection::default();
        let (cancel, signal) = watch::channel(false);
        let (host, mut events) = broadcast::channel(4);
        assert_eq!(
            inspection
                .query(
                    "s",
                    "Slots",
                    "read",
                    None,
                    Duration::from_secs(1),
                    &signal,
                    &host
                )
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        client(&inspection);
        assert_eq!(
            inspection
                .query(
                    "s",
                    "Slots",
                    "missing",
                    None,
                    Duration::from_secs(1),
                    &signal,
                    &host
                )
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            inspection
                .query(
                    "s",
                    "Slots",
                    "read",
                    Some(json!({"unknown":true})),
                    Duration::from_secs(1),
                    &signal,
                    &host
                )
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(events.try_recv().is_err());
        drop(events);
        assert_eq!(
            inspection
                .query(
                    "s",
                    "Slots",
                    "read",
                    None,
                    Duration::from_secs(1),
                    &signal,
                    &host
                )
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected
        );
        cancel.send(true).unwrap();
        assert_eq!(
            inspection
                .query(
                    "s",
                    "Slots",
                    "read",
                    None,
                    Duration::from_secs(1),
                    &signal,
                    &host
                )
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        inspection.shutdown();
        assert_eq!(
            inspection
                .query(
                    "s",
                    "Slots",
                    "read",
                    None,
                    Duration::from_secs(1),
                    &signal,
                    &host
                )
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotConnected
        );
        assert!(inspection.state.lock().unwrap().pending.is_empty());
    }
    fn row(owner: &str, id: &str) -> OwnedRow {
        serde_json::from_value(json!({"pluginId":id,"agentId":owner,"packages":[{"packageId":"pkg-actual","name":"Owned definition","purpose":"Test the real metadata registry","hasHostHalf":true,"hasClientHalf":false}]})).unwrap()
    }
    #[test]
    fn complete_client_manifest_replacement_is_owned_and_rejection_is_atomic() {
        let inspection = Inspection::default();
        assert!(inspection.client_manifest().is_none());
        let mut manifest = json!([provider("Slots"), provider("Theme")]);
        assert_eq!(
            inspection.rpc(
                "dynamicCordisRunner/syncInspectManifest",
                &json!({"args":{"providers":manifest}})
            ),
            json!({"ok":true,"value":null})
        );
        manifest[0]["id"] = json!("mutated caller");
        assert_eq!(inspection.client_manifest().unwrap()[0]["id"], "Slots");
        for invalid in [
            json!([provider("Slots"), provider("Slots")]),
            json!([provider("\u{feff}")]),
            json!([{"id":"broken"}]),
            json!([{ "id":"x","description":"x","methods":[{"name":"x","description":"x","inputSchema":{"type":"object","patternProperties":{}},"outputSchema":{}}]}]),
        ] {
            assert_eq!(
                inspection.rpc(
                    "dynamicCordisRunner/syncInspectManifest",
                    &json!({"args":{"providers":invalid}})
                )["ok"],
                false
            );
            assert_eq!(inspection.client_manifest().unwrap()[0]["id"], "Slots");
        }
        inspection.rpc(
            "dynamicCordisRunner/syncInspectManifest",
            &json!({"args":{"providers":[]}}),
        );
        assert_eq!(inspection.client_manifest(), Some(json!([])));
    }
    #[test]
    fn remote_manifest_objects_strip_unknown_metadata_but_validate_json_schema_keywords() {
        let inspection = Inspection::default();
        let expected = provider("Slots");
        let mut request = expected.clone();
        request["unknownMetadata"] = json!({"ignored":true});
        request["methods"][0]["unknownMetadata"] = json!(true);
        assert_eq!(
            inspection.rpc(
                "dynamicCordisRunner/syncInspectManifest",
                &json!({"args":{"providers":[request]}})
            )["ok"],
            true
        );
        assert_eq!(inspection.client_manifest(), Some(json!([expected])));
        let mut invalid = provider("Slots");
        invalid["methods"][0]["inputSchema"]["unknownKeyword"] = json!(true);
        assert_eq!(
            inspection.rpc(
                "dynamicCordisRunner/syncInspectManifest",
                &json!({"args":{"providers":[invalid]}})
            )["ok"],
            false
        );
    }

    #[test]
    fn dynamic_inventory_reads_actual_rows_and_enforces_session_and_package_ownership() {
        let inspection = Inspection::default();
        assert_eq!(
            inspection.rpc("dynamicCordisRunner/inventory", &json!({"args":{}}))["value"],
            json!([])
        );
        inspection
            .publish_owned("session-a", row("session-a", "real-plugin"))
            .unwrap();
        assert_eq!(
            inspection.rpc("dynamicCordisRunner/inventory", &json!({"args":{}}))["value"][0]
                ["agentId"],
            "session-a"
        );
        assert!(inspection
            .publish_owned("session-b", row("session-b", "real-plugin"))
            .is_err());
        assert!(inspection
            .publish_owned("session-a", row("session-a", "different-plugin"))
            .is_err());
        assert!(inspection.remove_owned("session-b", "real-plugin").is_err());
        let mut changed = row("session-a", "real-plugin");
        changed.packages[0].name = "Changed immutable metadata".into();
        assert!(inspection.publish_owned("session-a", changed).is_err());
        let mut invalid = row("session-a", "other");
        invalid.active_run = Some(Run {
            plugin_run_id: "actual-run".into(),
            package_id: "missing".into(),
        });
        assert!(inspection.publish_owned("session-a", invalid).is_err());
        assert!(inspection.remove_owned("session-a", "real-plugin").unwrap());
        assert!(!inspection.remove_owned("session-a", "real-plugin").unwrap());
    }
    #[test]
    fn malformed_named_arguments_and_uncomposed_execution_fail_explicitly() {
        let inspection = Inspection::default();
        for payload in [
            Value::Null,
            json!([]),
            json!({}),
            json!({"args":[]}),
            json!({"args":{},"extra":true}),
            json!({"args":{"extra":true}}),
        ] {
            assert_eq!(
                inspection.rpc("dynamicCordisRunner/inventory", &payload)["error"]["code"],
                "bad-request"
            );
        }
        assert_eq!(
            inspection.rpc("dynamicCordisRunner/runHostHalf", &json!({"args":{}}))["error"]["code"],
            "method-unavailable"
        );
        inspection.shutdown();
        assert_eq!(
            inspection.rpc("dynamicCordisRunner/inventory", &json!({"args":{}}))["error"]["code"],
            "service-unavailable"
        );
        assert!(inspection.publish_owned("s", row("s", "p")).is_err());
    }
    #[test]
    fn inspect_schemas_enforce_the_full_canonical_subset() {
        for schema in [
            json!({}),
            json!({"description":"Any JSON","default":[1,true,null]}),
            json!({"oneOf":[{"type":"string"},{"type":"null"}]}),
            json!({"type":"object","properties":{"values":{"type":"array","items":{"type":"integer","enum":[1,2],"const":1.0,"minimum":0.5,"maximum":4}}},"required":["values"],"additionalProperties":false}),
        ] {
            supported_schema(&schema).unwrap();
        }
        for schema in [
            Value::Bool(true),
            json!({"type":["string","null"]}),
            json!({"enum":[1]}),
            json!({"type":"array","properties":{}}),
            json!({"type":"object","required":["missing"]}),
            json!({"type":"string","enum":[]}),
            json!({"type":"integer","enum":[1.5]}),
            json!({"type":"number","enum":[1],"const":2}),
            json!({"oneOf":[{}]}),
            json!({"oneOf":[{},{}],"type":"string"}),
            json!({"type":"string","pattern":".*"}),
            json!({"type":"object","additionalProperties":{}}),
        ] {
            assert!(supported_schema(&schema).is_err(), "{schema}");
        }
    }
}
