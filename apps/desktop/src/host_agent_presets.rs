//! Native Agent presets and the shared session record of their selection.

use serde_json::{json, Value};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use yaml_rust2::{Yaml, YamlLoader};

#[path = "host_agent_preset_storage.rs"]
mod storage;

use super::{
    code::Mode,
    composition::{AgentPlan, Diagnostic},
    composition_runtime::Environment,
    session_log::Header,
};

pub(super) const NAMESPACE: &str = "agent-presets";
pub(super) const SELECTED: &str = "agent-preset/selected";

#[derive(Clone, Copy)]
pub(super) struct Preset {
    pub id: &'static str,
    pub mode: Mode,
    name: &'static str,
    description: &'static str,
}

const STANDARD: Preset = Preset {
    id: "standard",
    mode: Mode::Native,
    name: "Standard Mode",
    description: "Use the Rust Host's available tools directly.",
};

const CHAT: Preset = Preset {
    id: "chat",
    mode: Mode::Native,
    name: "Chat",
    description: "Talk with the assistant and use configured Web search and page reading.",
};

const CODE: Preset = Preset {
    id: "code",
    mode: Mode::Code,
    name: "PTC Mode",
    description: "Combine the Rust Host's available tools in a JavaScript or TypeScript program.",
};

const CORDIS: Preset = Preset {
    id: "cordis",
    mode: Mode::Native,
    name: "Cordis",
    description: "Inspect the running harness and work with its Agent tools.",
};

const MINIMAL: Preset = Preset {
    id: "minimal",
    mode: Mode::Native,
    name: "Minimal Mode",
    description: "Use one persistent shell and inspect images from the workspace.",
};

pub(super) const ALL: [Preset; 5] = [STANDARD, CHAT, CODE, MINIMAL, CORDIS];

/// An agent retains this selected composition while its authored directory changes or disappears.
#[derive(Clone)]
pub(super) struct Resolved {
    pub id: String,
    pub revision: String,
    pub content: Arc<str>,
    pub builtin: bool,
    pub plan: Arc<AgentPlan>,
}

impl Resolved {
    fn compile(
        id: &str,
        content: Arc<str>,
        builtin: bool,
        environment: &Environment,
    ) -> Result<Self, Error> {
        use sha2::{Digest, Sha256};
        let plan = environment
            .compile(id, &content)
            .map_err(|diagnostics| composition_error(id, &diagnostics))?;
        Ok(Self {
            id: id.into(),
            revision: Sha256::digest(content.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            content,
            builtin,
            plan,
        })
    }

    /// Recompile pinned authored bytes, or the current generated builtin, against the current Host.
    pub fn refresh(&self, environment: &Environment) -> Result<Self, Error> {
        let content = if self.builtin {
            Arc::from(
                environment
                    .builtin_preset_document(&self.id)
                    .ok_or_else(|| {
                        Error::new("agent-preset-invalid", &self.id, "agent-plan-unavailable")
                    })?,
            )
        } else {
            Arc::clone(&self.content)
        };
        Self::compile(&self.id, content, self.builtin, environment)
    }
}

fn composition_error(id: &str, diagnostics: &[Diagnostic]) -> Error {
    Error::new(
        "agent-preset-invalid",
        id,
        diagnostics
            .first()
            .map_or("agent-composition-unavailable", |diagnostic| {
                diagnostic.code
            }),
    )
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: String,
    pub details: Value,
}

impl Error {
    fn new(code: &'static str, id: &str, message: &str) -> Self {
        Self {
            code,
            message: message.into(),
            details: json!({"agentPreset":id,"reason":message}),
        }
    }
    pub fn response(&self) -> Value {
        json!({"ok":false,"error":{"code":self.code,"message":self.message,"details":self.details}})
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Default)]
struct Metadata {
    name: Option<String>,
    description: Option<String>,
    order: Option<f64>,
}

struct Entry {
    id: String,
    directory: Option<PathBuf>,
    metadata: Metadata,
    content: Option<String>,
    mode: Option<Mode>,
    broken: Option<String>,
}

/// The Host supplies the profile and registered workspace; browser payloads supply ids only.
pub(super) struct Catalog {
    profile: PathBuf,
    workspace: Option<PathBuf>,
    trusted: bool,
    entries: Vec<Entry>,
    environment: Option<Arc<Environment>>,
}

impl Catalog {
    pub fn open(profile: &Path, workspace: Option<&Path>, trusted: bool) -> Result<Self, Error> {
        let mut catalog = Self {
            profile: profile.into(),
            workspace: workspace.map(Path::to_path_buf),
            trusted,
            entries: Vec::new(),
            environment: None,
        };
        let mut seen = HashSet::new();
        if trusted {
            if let Some(root) = &catalog.workspace {
                for entry in storage::scan(root, true)? {
                    seen.insert(entry.id.clone());
                    catalog.entries.push(entry);
                }
            }
        }
        let personal = storage::scan(profile, false)?;
        for preset in ALL {
            if matches!(preset.id, "minimal" | "chat")
                && personal.iter().any(|entry| entry.id == preset.id)
            {
                continue;
            }
            if seen.insert(preset.id.to_owned()) {
                catalog.entries.push(Entry {
                    id: preset.id.into(),
                    directory: None,
                    metadata: Metadata {
                        name: Some(preset.name.into()),
                        description: Some(preset.description.into()),
                        order: None,
                    },
                    content: None,
                    mode: Some(preset.mode),
                    broken: None,
                });
            }
        }
        for entry in personal {
            if seen.insert(entry.id.clone()) {
                catalog.entries.push(entry);
            }
        }
        Ok(catalog)
    }

    /// Bind the exact Host composition and classify presets through its compiler.
    pub fn with_environment(mut self, environment: Arc<Environment>) -> Self {
        for entry in &mut self.entries {
            if entry.directory.is_none() {
                entry.content = environment
                    .builtin_preset_document(&entry.id)
                    .map(str::to_owned);
            }
            let Some(content) = &entry.content else {
                continue;
            };
            match environment.compile(&entry.id, content) {
                Ok(plan) => {
                    entry.mode = Some(plan.presentation);
                    entry.broken = None;
                }
                Err(diagnostics) => {
                    entry.mode = None;
                    entry.broken = Some(composition_error(&entry.id, &diagnostics).message);
                }
            }
        }
        self.environment = Some(environment);
        self
    }

    pub fn list(&self, default: &str, has_document: bool) -> Value {
        json!({"presets":self.entries.iter().map(|entry| {
            let mut value=json!({"id":entry.id,"trust":if entry.directory.is_some(){"user"}else{"system"},"isDefault":entry.id==default});
            if let Some(name)=&entry.metadata.name { value["name"]=json!(name); }
            if let Some(description)=&entry.metadata.description { value["description"]=json!(description); }
            if let Some(broken)=&entry.broken { value["broken"]=json!(broken); }
            value
        }).collect::<Vec<_>>(),"authorable":self.workspace.is_none()||self.trusted,"hasDocument":has_document})
    }

    pub fn available(&self) -> Vec<String> {
        self.entries.iter().map(|entry| entry.id.clone()).collect()
    }

    fn entry(&self, id: &str) -> Result<&Entry, Error> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| Error {
                code: "agent-preset-not-found",
                message: "The requested Agent preset was not found.".into(),
                details: json!({"agentPreset":id,"available":self.available()}),
            })
    }

    pub fn resolve(&self, id: &str) -> Result<Resolved, Error> {
        let entry = self.entry(id)?;
        let environment = self.environment.as_deref().ok_or_else(|| {
            Error::new(
                "agent-preset-invalid",
                id,
                "agent-composition-environment-required",
            )
        })?;
        let content = entry
            .content
            .as_deref()
            .filter(|_| entry.mode.is_some())
            .ok_or_else(|| {
                Error::new(
                    "agent-preset-invalid",
                    id,
                    entry
                        .broken
                        .as_deref()
                        .unwrap_or("The Agent preset cannot be composed."),
                )
            })?;
        Resolved::compile(
            id,
            Arc::from(content),
            entry.directory.is_none(),
            environment,
        )
    }

    /// The read-only viewer keeps unsupported compositions intact instead of dropping unknown rows.
    pub fn read(&self, id: &str) -> Result<Value, Error> {
        let entry = self.entry(id)?;
        let content = entry
            .content
            .as_ref()
            .ok_or_else(|| storage::unavailable(id))?;
        let mut value = json!({"agentPreset":id,"trust":if entry.directory.is_some(){"user"}else{"system"},"content":content,
            "canEditCopy":self.owner().is_ok() && self.environment.is_some()});
        if let Some(name) = &entry.metadata.name {
            value["name"] = json!(name);
        }
        if let Some(description) = &entry.metadata.description {
            value["description"] = json!(description);
        }
        Ok(value)
    }

    pub fn copy(&self, from: &str, id: &str, name: Option<&str>) -> Result<(), Error> {
        storage::copy(self, from, id, name, None)
    }
    /// Validate edited composition bytes and copy the source's complete owned tree to a new id.
    pub fn copy_edited(
        &self,
        from: &str,
        id: &str,
        name: Option<&str>,
        composition: &str,
    ) -> Result<(), Error> {
        storage::copy(self, from, id, name, Some(composition))
    }
    pub fn authoring_directory(&self, id: &str) -> Result<PathBuf, Error> {
        storage::authoring_directory(self, id)
    }
    /// The caller checks inherited defaults and clears only the selected settings layer after success.
    pub fn remove(&self, id: &str) -> Result<(), Error> {
        storage::remove(self, id)
    }

    fn refresh(&self) -> Result<Self, Error> {
        let catalog = Self::open(&self.profile, self.workspace.as_deref(), self.trusted)?;
        Ok(match &self.environment {
            Some(environment) => catalog.with_environment(Arc::clone(environment)),
            None => catalog,
        })
    }
    fn owner(&self) -> Result<(&Path, bool), Error> {
        match &self.workspace {
            Some(root) if self.trusted => Ok((root, true)),
            Some(_) => Err(Error::new(
                "agent-preset-read-only",
                "",
                "Trust this workspace before authoring its presets.",
            )),
            None => Ok((&self.profile, false)),
        }
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && id.as_bytes()[0] != b'-'
}

fn parsed(text: &str) -> Option<Yaml> {
    let docs = YamlLoader::load_from_str(text).ok()?;
    match docs.as_slice() {
        [value] => Some(value.clone()),
        _ => None,
    }
}
fn field<'a>(map: &'a yaml_rust2::yaml::Hash, key: &str) -> Option<&'a Yaml> {
    map.get(&Yaml::String(key.into()))
}
fn metadata(text: &str) -> Metadata {
    let Some(Yaml::Hash(map)) = parsed(text) else {
        return Metadata::default();
    };
    let text = |key| {
        field(&map, key)
            .and_then(Yaml::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let order = field(&map, "order")
        .and_then(|value| match value {
            Yaml::Integer(n) => Some(*n as f64),
            Yaml::Real(n) => n.parse::<f64>().ok(),
            _ => None,
        })
        .filter(|n| n.is_finite());
    Metadata {
        name: text("name"),
        description: text("description"),
        order,
    }
}

pub(super) fn find(id: &str) -> Option<Preset> {
    ALL.into_iter().find(|preset| preset.id == id)
}

pub(super) fn fallback(mode: Mode) -> &'static str {
    match mode {
        Mode::Code => CODE.id,
        Mode::Native | Mode::Both => STANDARD.id,
    }
}

pub(super) fn effective<'a>(
    header: &'a Header,
    events: &'a [Value],
) -> io::Result<Option<&'a str>> {
    match events.iter().rev().find(|event| event["type"] == SELECTED) {
        Some(event) => event["data"]["agentPreset"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(Some)
            .ok_or_else(|| io::Error::other("invalid agent preset in session log")),
        None => Ok(header.agent_preset.as_deref()),
    }
}
