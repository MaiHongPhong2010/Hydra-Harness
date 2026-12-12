//! Persist user-managed MCP definitions and project them without credentials.

use hydra_desktop_rust::files::WorkspaceFiles;
use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, io, time::Duration};

use super::{
    documents, mcp, mcp_connectors,
    profile::{self, Settings},
    workspace_config::{Layer, Target},
};

#[derive(Clone, Copy)]
pub(super) enum Operation {
    List,
    Define,
    Enable,
    Remove,
}

pub(super) enum Edit {
    Define(Definition),
    Enable { name: String, enabled: bool },
    Remove(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Definition {
    mode: DefinitionMode,
    name: String,
    transport: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    cwd: Option<String>,
    url: Option<String>,
    env: Option<BTreeMap<String, String>>,
    headers: Option<BTreeMap<String, String>>,
    #[serde(skip)]
    oauth: Option<Value>,
    tool_call_timeout_ms: Option<u64>,
    enabled: Option<bool>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum DefinitionMode {
    Create,
    Replace,
}

pub(super) fn parse(operation: Operation, args: &Value) -> io::Result<(Target, Option<Edit>)> {
    // Typert keys the HTTP arguments by the service method's parameter names.
    let args = match args {
        Value::Object(values) if values.len() == 1 => {
            values.get("request").ok_or_else(mcp::invalid_settings)?
        }
        Value::Object(values) if values.is_empty() => &Value::Null,
        Value::Null => &Value::Null,
        _ => return Err(mcp::invalid_settings()),
    };
    let target: Target = match args {
        Value::Null if matches!(operation, Operation::List) => Target::default(),
        Value::String(_) if matches!(operation, Operation::Remove) => Target::default(),
        Value::Object(_) => Target::parse(args)?,
        _ => return Err(mcp::invalid_settings()),
    };
    let name = || {
        args.as_str()
            .or_else(|| args["name"].as_str())
            .filter(|name| mcp::valid_name(name))
            .map(str::to_owned)
            .ok_or_else(mcp::invalid_settings)
    };
    let edit = match operation {
        Operation::List => None,
        Operation::Define => {
            let mut definition: Definition =
                serde_json::from_value(args.clone()).map_err(|_| mcp::invalid_settings())?;
            definition.oauth = args.get("oauth").cloned();
            if definition.transport != "streamable-http"
                && definition.oauth.as_ref().is_some_and(|value| !value.is_null())
            {
                return Err(mcp::invalid_settings());
            }
            Some(Edit::Define(definition))
        }
        Operation::Enable => Some(Edit::Enable {
            name: name()?,
            enabled: args["enabled"]
                .as_bool()
                .ok_or_else(mcp::invalid_settings)?,
        }),
        Operation::Remove => Some(Edit::Remove(name()?)),
    };
    Ok((target, edit))
}

impl Edit {
    pub fn apply(self, mut rows: Vec<Value>, scope: &mcp::Scope, connectors: &mcp_connectors::Config) -> io::Result<Vec<Value>> {
        let edit_name = match &self {
            Self::Define(record) => record.name.trim(),
            Self::Enable { name, .. } | Self::Remove(name) => name,
        };
        if !mcp::valid_name(edit_name) {
            return Err(mcp::invalid_settings());
        }
        let index = rows.iter().position(|row| row["name"] == edit_name);
        match self {
            Self::Define(record) => {
                let previous = index.map(|index| &rows[index]);
                if record.mode == DefinitionMode::Create && previous.is_some() {
                    return Err(documents::invalid("MCP server name already exists"));
                }
                if record.mode == DefinitionMode::Replace && previous.is_none() {
                    return Err(documents::invalid("MCP server is not configured"));
                }
                if scope.is_some() && record.oauth.as_ref().is_some_and(|value| {
                    !value.is_null() && previous.and_then(|row| row.get("oauth")) != Some(value)
                }) {
                    return Err(documents::invalid("Configure MCP OAuth in profile settings"));
                }
                let next = record.fold(previous.unwrap_or(&Value::Null));
                mcp::definition(&next, scope)?;
                if let Some(index) = index {
                    rows[index] = next;
                } else {
                    rows.push(next);
                }
            }
            Self::Enable { enabled, .. } => {
                let row = rows
                    .get_mut(
                        index.ok_or_else(|| documents::invalid("MCP server is not configured"))?,
                    )
                    .expect("MCP server index");
                if enabled {
                    mcp::definition(row, scope)?;
                }
                row["enabled"] = json!(enabled);
            }
            Self::Remove(_) => {
                rows.remove(
                    index.ok_or_else(|| documents::invalid("MCP server is not configured"))?,
                );
            }
        }
        if rows.len() > 50 {
            return Err(documents::invalid("MCP server limit is 50"));
        }
        if !mcp::unique_oauth_keys(&rows) {
            return Err(documents::invalid("MCP OAuth credential keys must be unique"));
        }
        connectors.check_rows(&rows)?;
        Ok(rows)
    }
}

impl Definition {
    fn fold(self, previous: &Value) -> Value {
        let stdio = self.transport == "stdio";
        let headers_supplied = self.headers.is_some();
        let env = self.env.map_or_else(
            || previous.get("env").cloned().unwrap_or_else(|| json!({})),
            |values| json!(values),
        );
        let headers = self.headers.map_or_else(
            || {
                previous
                    .get("headers")
                    .cloned()
                    .unwrap_or_else(|| json!({}))
            },
            |values| json!(values),
        );
        let url = if stdio {
            ""
        } else {
            self.url
                .as_deref()
                .or_else(|| previous["url"].as_str())
                .unwrap_or_default()
                .trim()
        };
        let mut next = json!({"name":self.name.trim(),"transport":self.transport,
            "command":if stdio { self.command.as_deref().unwrap_or_default().trim() } else { "" },
            "args":if stdio { self.args.unwrap_or_default() } else { Vec::new() },
            "cwd":if stdio { self.cwd.as_deref().unwrap_or_default().trim() } else { "" },
            "env":env,"url":url,"headers":headers,
            "enabled":self.enabled.or_else(|| previous["enabled"].as_bool()).unwrap_or(false),
            "toolCallTimeoutMs":self.tool_call_timeout_ms.or_else(|| previous["toolCallTimeoutMs"].as_u64()).unwrap_or(60_000)});
        if !stdio {
            let switch_to_oauth = self.oauth.as_ref().is_some_and(|value| !value.is_null());
            if switch_to_oauth && !headers_supplied {
                next["headers"].as_object_mut().unwrap().retain(|name, _| !name.eq_ignore_ascii_case("authorization"));
            }
            if let Some(oauth) = self.oauth.or_else(|| previous.get("oauth").cloned()).filter(|value| !value.is_null()) {
                next["oauth"] = oauth;
            }
            if !switch_to_oauth {
                if let Some(reference) = previous.get("bearerTokenEnvVar").or_else(|| previous.get("bearer_token_env_var")) {
                    next["bearerTokenEnvVar"] = reference.clone();
                }
            }
        }
        next
    }
}

pub(super) fn effective(settings: &Settings, scope: &mcp::Scope, connectors: &mcp_connectors::Config) -> io::Result<Vec<mcp::Server>> {
    let mut rows = settings.mcp_rows()?;
    if let Some(root) = scope {
        if settings.workspace_trust(root)? != Some(true) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "MCP workspace trust changed",
            ));
        }
        let workspace = WorkspaceFiles::open(root.into())?;
        for layer in [Layer::Shared, Layer::Local] {
            if let Some(rows_at_layer) = layer_rows(&workspace, layer)? {
                rows = rows_at_layer;
            }
        }
    }
    connectors.check_rows(&rows)?;
    mcp::servers(&rows, scope)
}

pub(super) fn workspace_rows(
    settings: &Settings,
    root: &str,
    layer: Layer,
    edit: Option<Edit>,
    connectors: &mcp_connectors::Config,
) -> io::Result<Vec<Value>> {
    let workspace = WorkspaceFiles::open(root.into())?;
    let inherited = || -> io::Result<Vec<Value>> {
        if layer == Layer::Local && settings.workspace_trust(root)? == Some(true) {
            if let Some(shared) = layer_rows(&workspace, Layer::Shared)? {
                return Ok(shared);
            }
        }
        settings.mcp_rows()
    };
    let Some(edit) = edit else {
        return layer_rows(&workspace, layer)?.map_or_else(inherited, Ok);
    };
    let directory = workspace.open_private_directory(&workspace.root.join(".hydra"), true)?;
    let _lock = documents::lock(&directory, layer.file(), Duration::from_secs(2))?;
    let path = layer.path(&workspace);
    let current = match workspace.read_confined(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let text = current.as_ref().map_or("", |file| file.content.as_str());
    let stored = profile::mcp_section(text)?;
    let next = edit.apply(
        stored.clone().map_or_else(inherited, Ok)?,
        &Some(root.into()),
        connectors,
    )?;
    if stored.as_ref() != Some(&next) {
        let rendered = profile::render_mcp(text, stored.as_deref(), &next)?;
        if let Some(current) = current {
            workspace.save_confined(&path, &rendered, &current.version)?;
        } else {
            workspace.create_text(&path, &rendered)?;
        }
    }
    Ok(next)
}

fn layer_rows(workspace: &WorkspaceFiles, layer: Layer) -> io::Result<Option<Vec<Value>>> {
    let path = layer.path(workspace);
    match workspace.read_confined(&path) {
        Ok(text) => profile::mcp_section(&text.content),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) async fn snapshot(
    runtime: &mcp::Runtime,
    rows: Vec<Value>,
    target: Target,
    scope: &mcp::Scope,
) -> Value {
    let mut views = Vec::with_capacity(rows.len());
    for record in rows {
        let enabled = record["enabled"] == true;
        let transport = if record["transport"] == "streamable-http" {
            "streamable-http"
        } else {
            "stdio"
        };
        let tool_timeout = record["toolCallTimeoutMs"].as_u64().unwrap_or(60_000);
        let (status, tools) = match mcp::definition(&record, scope) {
            Ok(server) if enabled => runtime.status(&server).await,
            Ok(_) => ("stopped", Vec::new()),
            Err(_) => ("invalid", Vec::new()),
        };
        let names = |field: &str| {
            record[field]
                .as_object()
                .map(|entries| entries.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let mut view = json!({"name":record["name"].as_str().unwrap_or_default(),"transport":transport,
            "status":status,"enabled":enabled,"toolCallTimeoutMs":tool_timeout,"tools":tools,
            "envNames":names("env"),"headerNames":names("headers")});
        if status == "invalid" {
            view["detail"] = json!("Stored MCP server definition is invalid");
        }
        if transport == "stdio" {
            for field in ["command", "cwd"] {
                if let Some(value) = record[field].as_str().filter(|value| !value.is_empty()) {
                    view[field] = json!(value);
                }
            }
            if let Some(args) = record["args"]
                .as_array()
                .filter(|args| args.iter().all(Value::is_string))
            {
                view["args"] = json!(args);
            }
        } else {
            if let Some(url) = record["url"].as_str().and_then(redacted_url) {
                view["url"] = json!(url.as_str());
            }
            if let Some(options) = record.get("oauth")
                .and_then(|value| serde_json::from_value::<mcp::oauth::Config>(value.clone()).ok())
                .filter(mcp::oauth::Config::valid)
            {
                view["oauth"] = json!(options);
            }
        }
        views.push(view);
    }
    let mut result = json!({"servers":views});
    if let Some(workspace_id) = target.workspace_id {
        result["workspaceId"] = json!(workspace_id);
        result["layer"] = json!(target.layer.unwrap_or_default().name());
    } else {
        result["oauthSupported"] = json!(true);
    }
    result
}

fn redacted_url(value: &str) -> Option<Url> {
    let mut url = Url::parse(value)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())?;
    url.set_password(None).ok()?;
    url.set_username("").ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}
