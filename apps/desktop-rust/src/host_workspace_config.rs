//! Resolve and edit workspace overrides in the registered project's settings documents.

use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{io, path::PathBuf, time::Duration};

use super::{
    agent_presets,
    documents::{self, invalid},
    policy::Preset,
    profile::{parse_yaml, render, Edit, Namespace, Settings, WriteError},
};

const DOCUMENTS: [Layer; 2] = [Layer::Shared, Layer::Local];
const NAMESPACES: [&str; 4] = ["permission", "agent-presets", "mcp-servers", "hooks"];
const EDITABLE: [(Namespace, &str); 2] = [
    (Namespace::Permission, "defaultPreset"),
    (Namespace::AgentPresets, "default"),
];

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Layer {
    Shared,
    #[default]
    Local,
}

impl Layer {
    pub fn name(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Local => "local",
        }
    }

    pub fn file(self) -> &'static str {
        match self {
            Self::Shared => "settings.yaml",
            Self::Local => "settings.local.yaml",
        }
    }

    pub fn path(self, workspace: &WorkspaceFiles) -> PathBuf {
        workspace.root.join(".hydra").join(self.file())
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Target {
    pub workspace_id: Option<String>,
    pub layer: Option<Layer>,
}

impl Target {
    pub fn parse(request: &Value) -> io::Result<Self> {
        let target: Self = serde_json::from_value(request.clone())
            .map_err(|_| invalid("invalid settings target"))?;
        if target.workspace_id.as_deref() == Some("")
            || (target.workspace_id.is_none() && target.layer.is_some())
        {
            return Err(invalid(
                "a settings layer requires a registered workspace ID",
            ));
        }
        Ok(target)
    }
}

pub(super) fn describe(
    settings: &Settings,
    id: &str,
    root: &str,
    layer: Layer,
) -> io::Result<Value> {
    let workspace = WorkspaceFiles::open(root.into())?;
    let current = document(&workspace, layer)?;
    let base = inherited(&workspace, layer)?;
    let snapshot = settings.snapshot();
    let namespaces = EDITABLE
        .into_iter()
        .map(|(ns, field)| {
            Ok(view(
                settings,
                id,
                layer,
                ns,
                field,
                section(&current, ns)?,
                section(&base, ns)?,
                settings.descriptor(&snapshot, ns),
            ))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let trusted = settings.workspace_trust(root)? == Some(true);
    Ok(
        json!({"workspaceId":id,"layer":layer.name(),"trusted":trusted,"writable":true,"hasDocument":hydra_desktop_rust::system_open::can_open_text_file(),"namespaces":namespaces}),
    )
}

pub(super) fn write(
    settings: &Settings,
    id: &str,
    root: &str,
    layer: Layer,
    ns: Namespace,
    edit: Edit,
    expected: Option<f64>,
) -> Result<(Value, bool), WriteError> {
    let field = EDITABLE
        .into_iter()
        .find_map(|(known, field)| (known == ns).then_some(field))
        .ok_or_else(|| invalid("settings namespace is not writable in a workspace"))?;
    let workspace = WorkspaceFiles::open(root.into())?;
    let directory = workspace.open_private_directory(&workspace.root.join(".hydra"), true)?;
    let _lock = documents::lock(&directory, layer.file(), Duration::from_secs(2))?;
    let path = layer.path(&workspace);
    let file = match workspace.read_confined(&path) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let text = file.as_ref().map_or("", |file| file.content.as_str());
    let mut current = mapping(text)?;
    let prior = section(&current, ns)?;
    let revision = settings.workspace_revision(id, layer, ns, prior);
    if let Some(expected) = expected.filter(|value| *value != revision as f64) {
        return Err(WriteError::Conflict {
            expected,
            actual: revision,
        });
    }
    let overrides = selected(prior, field);
    let next = edit.apply(overrides)?;
    if next.keys().any(|key| key != field) || next.get(field).is_some_and(|value| !valid(ns, value))
    {
        return Err(invalid("invalid workspace settings override").into());
    }
    let mut changed_section = prior.clone();
    changed_section.remove(field);
    changed_section.extend(next);
    let changed = changed_section != *prior;
    let inherited = inherited(&workspace, layer)?;
    let base = section(&inherited, ns)?;
    let snapshot = settings.snapshot();
    if changed {
        let rendered = render(text, ns.name(), prior, &changed_section)?;
        current[ns.name()] = json!(changed_section);
        if mapping(&rendered)? != current {
            return Err(invalid("workspace settings edit failed round-trip validation").into());
        }
        if let Some(file) = file {
            workspace.save_confined(&path, &rendered, &file.version)?;
        } else {
            workspace.create_text(&path, &rendered)?;
        }
    }
    Ok((
        view(
            settings,
            id,
            layer,
            ns,
            field,
            &changed_section,
            base,
            settings.descriptor(&snapshot, ns),
        ),
        changed,
    ))
}

fn inherited(workspace: &WorkspaceFiles, layer: Layer) -> io::Result<Value> {
    match layer {
        Layer::Shared => Ok(Value::Null),
        Layer::Local => document(workspace, Layer::Shared),
    }
}

fn view(
    settings: &Settings,
    id: &str,
    layer: Layer,
    ns: Namespace,
    field: &str,
    stored: &Map<String, Value>,
    inherited: &Map<String, Value>,
    mut global: Value,
) -> Value {
    let mut user = selected(stored, field);
    user.retain(|_, value| valid(ns, value));
    let base = inherited
        .get(field)
        .filter(|value| valid(ns, value))
        .unwrap_or(&global["value"][field])
        .clone();
    let value = user.get(field).unwrap_or(&base);
    global["workspaceId"] = json!(id);
    global["layer"] = json!(layer.name());
    global["base"] = json!({field:base});
    global["value"] = json!({field:value});
    global["user"] = json!(user);
    global["revision"] = json!(settings.workspace_revision(id, layer, ns, stored));
    global
}

fn valid(ns: Namespace, value: &Value) -> bool {
    value.as_str().is_some_and(|id| match ns {
        Namespace::Permission => Preset::parse(id).is_some(),
        Namespace::AgentPresets => agent_presets::valid_id(id),
        _ => false,
    })
}

fn selected(raw: &Map<String, Value>, field: &str) -> Map<String, Value> {
    raw.get(field).map_or_else(Map::new, |value| {
        Map::from_iter([(field.to_owned(), value.clone())])
    })
}

fn section(doc: &Value, ns: Namespace) -> io::Result<&Map<String, Value>> {
    static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
    match doc.get(ns.name()) {
        None | Some(Value::Null) => Ok(&EMPTY),
        Some(Value::Object(section)) => Ok(section),
        _ => Err(invalid("workspace settings section must contain a mapping")),
    }
}

pub(super) fn permission(
    settings: &Settings,
    root: &str,
    mut default: Preset,
) -> io::Result<Preset> {
    if settings.workspace_trust(root)? != Some(true) {
        return Ok(default);
    }
    let workspace = WorkspaceFiles::open(root.into())?;
    for path in DOCUMENTS {
        if let Some(value) = document(&workspace, path)?
            .get("permission")
            .and_then(|ns| ns.get("defaultPreset"))
        {
            default = value.as_str().and_then(Preset::parse).ok_or_else(|| {
                invalid("workspace permission default is not a registered preset")
            })?;
        }
    }
    Ok(default)
}

pub(super) fn agent_preset(
    settings: &Settings,
    root: &str,
    mut default: Option<String>,
) -> io::Result<Option<String>> {
    if settings.workspace_trust(root)? != Some(true) {
        return Ok(default);
    }
    let workspace = WorkspaceFiles::open(root.into())?;
    for path in DOCUMENTS {
        if let Some(value) = document(&workspace, path)?
            .get(agent_presets::NAMESPACE)
            .and_then(|namespace| namespace.get("default"))
        {
            let id = value
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| {
                    invalid("workspace agent preset default must be a nonempty string")
                })?;
            default = Some(id.to_owned());
        }
    }
    Ok(default)
}

pub(super) fn has_project_config(root: &str) -> io::Result<bool> {
    let workspace = WorkspaceFiles::open(root.into())?;
    for path in DOCUMENTS {
        let value = document(&workspace, path)?;
        if NAMESPACES.iter().any(|ns| {
            value[*ns]
                .as_object()
                .is_some_and(|fields| !fields.is_empty())
        }) {
            return Ok(true);
        }
    }
    let directory = workspace.root.join(".hydra/agent-presets");
    match workspace.list(&directory) {
        Ok(entries) => {
            for entry in entries.into_iter().filter(|entry| entry.directory) {
                match workspace.read_confined(&entry.path.join("agent.cordis.yml")) {
                    Ok(_) => return Ok(true),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(false)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn document(workspace: &WorkspaceFiles, layer: Layer) -> io::Result<Value> {
    match workspace.read_confined(&layer.path(workspace)) {
        Ok(text) => mapping(&text.content),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(error),
    }
}

fn mapping(text: &str) -> io::Result<Value> {
    match parse_yaml(text)? {
        value @ (Value::Null | Value::Object(_)) => Ok(value),
        _ => Err(invalid("workspace settings must contain a mapping")),
    }
}
