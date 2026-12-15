//! Read immutable imported bundles and publish their profile lifecycle state.

#[path = "host_imported_hooks.rs"]
mod hook_content;
#[path = "host_imported_install.rs"]
mod install;
#[path = "host_imported_mcp.rs"]
mod mcp_content;

use hydra_desktop::files::WorkspaceFiles;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use super::{documents, hooks, imported_content, mcp, skills};

const MAX_DOCUMENT: usize = 256 * 1024;
const MAX_REGISTRY: usize = 1024 * 1024;
const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_BUNDLE: usize = 64 * 1024 * 1024;
const PORTABLE_SCHEMA: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";

#[derive(Clone, Copy)]
pub(super) enum Operation {
    List,
    Info,
    Enable,
    Disable,
    Server,
    Approval,
    Trust,
    Untrust,
}

pub(super) struct Runtime {
    profile: PathBuf,
    initial: BTreeMap<String, bool>,
}

pub(super) struct Catalog {
    registry: Value,
    pub entries: Vec<Entry>,
}

pub(super) struct Entry {
    identity: String,
    record: Value,
    manifest: Value,
    root: PathBuf,
    data: PathBuf,
    revision: String,
    supported: bool,
    servers: Vec<Definition>,
    content: imported_content::Content,
    hooks: hook_content::Content,
}

#[derive(Clone)]
pub(super) struct HookBundle {
    pub identity: String,
    pub revision: String,
    pub digest: String,
    pub plugin_root: PathBuf,
    pub data_path: PathBuf,
    pub definitions: Vec<hooks::Hook>,
}

#[derive(Clone)]
pub(super) struct Command {
    pub identity: String,
    pub revision: String,
    pub definition: imported_content::Command,
}

struct Definition {
    name: String,
    row: Value,
    unsupported: Option<&'static str>,
    enabled: bool,
    policy: mcp::PluginPolicy,
}

impl Runtime {
    pub fn open(profile: &Path) -> io::Result<Self> {
        let files = WorkspaceFiles::open(profile.to_path_buf())?;
        let registry = registry(&files)?;
        let initial = records(&registry)?
            .iter()
            .map(|(identity, record)| {
                locations(&files, identity, record)?;
                Ok((identity.clone(), enabled(record)?))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            profile: profile.into(),
            initial,
        })
    }

    pub fn read(&self) -> io::Result<Catalog> {
        Catalog::read(&self.profile)
    }

    /// Read only enabled trusted hook owners, keeping ordinary plugin reads out of dispatch.
    pub fn active_hooks(&self) -> io::Result<Vec<HookBundle>> {
        let files = WorkspaceFiles::open(self.profile.clone())?;
        let registry = registry(&files)?;
        let mut entries = Vec::new();
        for (identity, record) in records(&registry)? {
            if enabled(record)? && record["hookTrustDigest"].is_string() {
                if let Ok(entry) = Entry::read(&files, identity, record) {
                    entries.push(entry);
                }
            }
        }
        Ok(Catalog { registry, entries }.hooks())
    }

    /// Recheck only a selected hook owner after cheap registry revocation checks.
    pub fn active_hook_bundle(
        &self,
        identity: &str,
        revision: &str,
        digest: &str,
    ) -> io::Result<bool> {
        let files = WorkspaceFiles::open(self.profile.clone())?;
        let registry = registry(&files)?;
        let Some(record) = records(&registry)?.get(identity) else {
            return Ok(false);
        };
        if !enabled(record)? || record["hookTrustDigest"].as_str() != Some(digest) {
            return Ok(false);
        }
        let entry = match Entry::read(&files, identity, record) {
            Ok(entry) => entry,
            Err(_) => return Ok(false), // An unreadable or changed bundle cannot execute hooks.
        };
        Ok(entry.supported
            && entry.revision == revision
            && entry.hooks.digest.as_deref() == Some(digest))
    }

    pub fn info(&self, args: &Value) -> io::Result<String> {
        let catalog = self.read()?;
        let name = args["identityOrName"].as_str().ok_or_else(invalid)?;
        Ok(catalog.select(name.trim())?.identity.clone())
    }

    pub fn edit(
        &self,
        operation: Operation,
        args: &Value,
    ) -> io::Result<(Option<String>, Vec<String>)> {
        let files = WorkspaceFiles::open(self.profile.clone())?;
        let directory = files.open_private_directory(&files.root.join("plugins"), true)?;
        let _lock = documents::lock(&directory, "registry.json", Duration::from_secs(2))?;
        let mut catalog = Catalog::read(&self.profile)?;
        let request = match operation {
            Operation::Server | Operation::Approval => &args["request"],
            _ => &args["identityOrName"],
        };
        let identity = match operation {
            Operation::Server | Operation::Approval => request["identity"].as_str(),
            _ => request.as_str(),
        }
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid)?;
        let entry = catalog.select(identity)?;
        let identity = entry.identity.clone();
        let server_name = request["server"]
            .as_str()
            .and_then(|name| entry.servers.iter().find(|server| server.name == name))
            .and_then(|server| server.row["name"].as_str())
            .map(str::to_owned);
        if matches!(operation, Operation::Info) {
            return Ok((Some(identity), Vec::new()));
        }
        if matches!(operation, Operation::Enable) && !entry.supported {
            return Err(documents::invalid(
                "this bundle requires imported capabilities not yet available in the Rust Host",
            ));
        }
        let server = if matches!(operation, Operation::Server | Operation::Approval) {
            let server = request["server"].as_str().ok_or_else(invalid)?;
            let definition = entry
                .servers
                .iter()
                .find(|definition| definition.name == server)
                .ok_or_else(invalid)?;
            if matches!(operation, Operation::Server) && request["enabled"] == true {
                if let Some(detail) = definition.unsupported {
                    return Err(documents::invalid(detail));
                }
            }
            Some(server.to_owned())
        } else {
            None
        };
        let prime = match operation {
            Operation::Enable => entry
                .servers
                .iter()
                .filter(|server| server.enabled && server.unsupported.is_none())
                .filter_map(|server| server.row["name"].as_str().map(str::to_owned))
                .collect(),
            Operation::Server if request["enabled"] == true && entry.record["enabled"] == true => {
                server_name.iter().cloned().collect()
            }
            _ => Vec::new(),
        };
        let hook_digest = entry.hooks.digest.clone();
        let record = &mut catalog.registry["plugins"][&identity];
        match operation {
            Operation::Enable => record["enabled"] = json!(true),
            Operation::Disable => record["enabled"] = json!(false),
            Operation::Trust => {
                let digest = hook_digest.as_ref().ok_or_else(|| {
                    documents::invalid("this plugin has no runnable hooks to trust")
                })?;
                if args.get("review").is_some_and(|review| {
                    review["version"] != record["activeVersion"]
                        || review["digest"].as_str() != Some(digest.as_str())
                }) {
                    return Err(documents::invalid("plugin hooks changed during review"));
                }
                record["hookTrustDigest"] = json!(digest);
            }
            Operation::Untrust => {
                record
                    .as_object_mut()
                    .ok_or_else(invalid)?
                    .remove("hookTrustDigest");
            }
            Operation::Server => {
                let enabled = request["enabled"].as_bool().ok_or_else(invalid)?;
                if enabled && !entry_supported(&catalog.entries, &identity) {
                    return Err(documents::invalid("this bundle requires imported capabilities not yet available in the Rust Host"));
                }
                record["mcp"][server.as_ref().unwrap()]["enabled"] = json!(enabled);
            }
            Operation::Approval => {
                let tool = request["tool"]
                    .as_str()
                    .filter(|tool| !tool.is_empty() && tool.len() <= 1024)
                    .ok_or_else(invalid)?;
                let approval: mcp::ToolApproval =
                    serde_json::from_value(request["approval"].clone()).map_err(|_| invalid())?;
                let public = policy_name(server_name.as_ref().ok_or_else(invalid)?, tool);
                if let Some(policies) =
                    record["mcp"][server.as_ref().unwrap()]["toolApproval"].as_object_mut()
                {
                    policies
                        .retain(|key, _| policy_name(server_name.as_ref().unwrap(), key) != public);
                }
                record["mcp"][server.as_ref().unwrap()]["toolApproval"][tool] = json!(approval);
            }
            Operation::List | Operation::Info => return Err(invalid()),
        }
        let mut bytes = serde_json::to_vec_pretty(&catalog.registry)?;
        bytes.push(b'\n');
        documents::publish(&directory, "registry.json", &bytes)?;
        Ok((None, prime))
    }

    pub async fn snapshot(
        &self,
        catalog: &Catalog,
        runtime: &mcp::Runtime,
        selected: Option<&str>,
        available: bool,
    ) -> io::Result<Value> {
        let mut views = Vec::new();
        for entry in &catalog.entries {
            let enabled = enabled(&entry.record)?;
            let mut servers = Vec::new();
            for definition in &entry.servers {
                servers.push(
                    definition
                        .view(entry, runtime, available && enabled && definition.enabled)
                        .await?,
                );
            }
            let mut view = json!({"identity":entry.identity,"name":entry.record["name"],"version":entry.record["activeVersion"],
                "source":entry.record["source"],"pluginRoot":entry.root,"dataPath":entry.data,"enabled":enabled,
                "initialEnabled":self.initial.get(&entry.identity).copied().unwrap_or(false),
                "lifecycle":if !enabled { "disabled" } else if entry.supported && (available || !entry.content.skills.is_empty() || !entry.content.commands.is_empty() || entry.hooks.trusted(&entry.record)) { "loaded" } else { "enabled" },
                "hookTrustState":if entry.hooks.digest.is_none() { "not-applicable" } else if entry.hooks.trusted(&entry.record) { "trusted" } else { "pending" },
                "skills":entry.content.skills.iter().map(skills::Imported::name).collect::<Vec<_>>(),"hooks":entry.hooks.labels,"mcpServers":servers,"installationStatus":"installed"});
            if let Some(digest) = &entry.hooks.digest {
                view["hookDefinitionDigest"] = json!(digest);
            }
            if let Some(metadata) = &entry.content.agent_metadata {
                view["agentMetadata"] = metadata.clone();
            }
            for field in ["description", "application"] {
                if let Some(value) = entry.manifest.get(field) {
                    view[field] = value.clone();
                }
            }
            if selected == Some(entry.identity.as_str()) {
                return Ok(view);
            }
            views.push(view);
        }
        if selected.is_some() {
            return Err(invalid());
        }
        Ok(json!({"plugins":views}))
    }
}

fn entry_supported(entries: &[Entry], identity: &str) -> bool {
    entries
        .iter()
        .any(|entry| entry.identity == identity && entry.supported)
}

impl Catalog {
    pub fn read(profile: &Path) -> io::Result<Self> {
        let files = WorkspaceFiles::open(profile.to_path_buf())?;
        let registry = registry(&files)?;
        let mut entries = Vec::new();
        for (identity, record) in records(&registry)? {
            entries.push(
                Entry::read(&files, identity, record)
                    .or_else(|_| Entry::unavailable(&files, identity, record))?,
            );
        }
        Ok(Self { registry, entries })
    }

    fn select(&self, identity: &str) -> io::Result<&Entry> {
        if let Some(entry) = self.entries.iter().find(|entry| entry.identity == identity) {
            return Ok(entry);
        }
        let mut matches = self
            .entries
            .iter()
            .filter(|entry| entry.record["name"] == identity);
        let selected = matches.next().ok_or_else(invalid)?;
        if matches.next().is_some() {
            return Err(invalid());
        }
        Ok(selected)
    }

    pub fn servers(&self) -> io::Result<Vec<mcp::Server>> {
        let mut servers = Vec::new();
        for entry in self.entries.iter().filter(|entry| entry.supported) {
            if !enabled(&entry.record)? {
                continue;
            }
            for definition in entry
                .servers
                .iter()
                .filter(|definition| definition.enabled && definition.unsupported.is_none())
            {
                servers.push(entry.server(definition)?);
            }
        }
        Ok(servers)
    }

    pub fn skills(&self) -> Vec<skills::Bundle> {
        self.entries
            .iter()
            .filter(|entry| entry.supported && enabled(&entry.record).is_ok_and(|enabled| enabled))
            .map(|entry| skills::Bundle {
                identity: entry.identity.clone(),
                revision: entry.revision.clone(),
                entries: entry.content.skills.clone(),
            })
            .collect()
    }

    /// Project trusted enabled hooks from the already validated catalog.
    pub fn hooks(&self) -> Vec<HookBundle> {
        self.entries
            .iter()
            .filter(|entry| {
                entry.supported
                    && enabled(&entry.record).is_ok_and(|enabled| enabled)
                    && entry.hooks.trusted(&entry.record)
            })
            .map(|entry| HookBundle {
                identity: entry.identity.clone(),
                revision: entry.revision.clone(),
                digest: entry.hooks.digest.clone().unwrap(),
                plugin_root: entry.root.clone(),
                data_path: entry.data.clone(),
                definitions: entry.hooks.definitions.clone(),
            })
            .collect()
    }

    pub fn active(&self, identity: &str, revision: &str) -> bool {
        self.entries.iter().any(|entry| {
            entry.identity == identity
                && entry.revision == revision
                && entry.supported
                && enabled(&entry.record).is_ok_and(|enabled| enabled)
        })
    }

    pub fn commands(&self) -> BTreeMap<String, Command> {
        let mut commands = BTreeMap::new();
        for entry in self
            .entries
            .iter()
            .filter(|entry| entry.supported && enabled(&entry.record).is_ok_and(|enabled| enabled))
        {
            for definition in &entry.content.commands {
                if definition.name == "permission" {
                    continue;
                }
                commands
                    .entry(definition.name.clone())
                    .or_insert_with(|| Command {
                        identity: entry.identity.clone(),
                        revision: entry.revision.clone(),
                        definition: definition.clone(),
                    });
            }
        }
        commands
    }
}

impl Entry {
    fn read(files: &WorkspaceFiles, identity: &str, record: &Value) -> io::Result<Self> {
        let (root, data) = locations(files, identity, record)?;
        Self::read_at(files, identity, record, root, data)
    }

    fn read_at(
        files: &WorkspaceFiles,
        identity: &str,
        record: &Value,
        root: PathBuf,
        data: PathBuf,
    ) -> io::Result<Self> {
        let name = record["name"].as_str().unwrap();
        let version = record["activeVersion"].as_str().unwrap();
        files.open_private_directory(&root, false)?;
        let revision = tree_digest(files, &root)?;
        if record["versions"][version]
            .get("sha256")
            .is_some_and(|value| value.as_str() != Some(revision.as_str()))
        {
            return Err(invalid());
        }
        let (mut manifest, portable, claude) = manifest(files, &root)?;
        let manifest_version = manifest["version"].as_str().unwrap_or(if portable {
            "1.0.0"
        } else if claude {
            "unknown"
        } else {
            ""
        });
        if manifest["name"] != name
            || manifest_version != version
            || manifest
                .get("version")
                .is_some_and(|value| !value.is_string())
        {
            return Err(invalid());
        }
        if !portable && !claude && semver::Version::parse(version).is_err() {
            return Err(invalid());
        }
        for field in ["description", "application"] {
            if manifest.get(field).is_some_and(|value| !value.is_string()) {
                return Err(invalid());
            }
        }
        if portable && manifest.get("mcp_servers").is_none() && manifest.get("mcpServers").is_none()
        {
            manifest["mcpServers"] = json!("./mcp.json");
        }
        let mut declarations = Vec::new();
        match mcp_content::field(&manifest, &["mcpServers", "mcp_servers"])? {
            Some(value @ Value::Object(_)) => declarations.push(value.clone()),
            Some(value) => {
                for path in paths(value)? {
                    let path = inside(&root, &path)?;
                    match read_json(files, &path, MAX_DOCUMENT)? {
                        Some(value) => declarations.push(value),
                        None if portable && path == root.join("mcp.json") => {}
                        None => return Err(invalid()),
                    }
                }
            }
            None => {
                if let Some(value) = read_json(files, &root.join(".mcp.json"), MAX_DOCUMENT)? {
                    declarations.push(value);
                }
            }
        }
        let hooks = hook_content::discover(files, &root, &manifest, claude)?;
        let content = imported_content::discover(files, &root, &manifest, portable, claude)?;
        let mut servers = BTreeMap::new();
        for declaration in declarations {
            let map = mcp_content::field(&declaration, &["mcp_servers", "mcpServers"])?
                .unwrap_or(&declaration)
                .as_object()
                .ok_or_else(invalid)?;
            if servers.len() + map.len() > 50 {
                return Err(invalid());
            }
            for (raw, config) in map {
                if raw.is_empty() || raw.len() > 1024 || servers.contains_key(raw) {
                    return Err(invalid());
                }
                let mcp_content::Normalized { row, unsupported } =
                    mcp_content::normalize(files, &root, &data, identity, raw, config)?;
                let state = record["mcp"].get(raw).cloned().unwrap_or_else(
                    || json!({"enabled":false,"defaultToolsApprovalMode":"ask","toolApproval":{}}),
                );
                let policy: mcp::PluginPolicy =
                    serde_json::from_value(state.clone()).map_err(|_| invalid())?;
                if policy.tool_approval.len() > 512
                    || policy
                        .tool_approval
                        .keys()
                        .any(|name| name.is_empty() || name.len() > 1024)
                {
                    return Err(invalid());
                }
                mcp::imported(&row, identity, &revision, policy.clone())?;
                servers.insert(
                    raw.clone(),
                    Definition {
                        name: raw.clone(),
                        row,
                        unsupported,
                        enabled: enabled(&state)?,
                        policy,
                    },
                );
            }
        }
        Ok(Self {
            identity: identity.into(),
            record: record.clone(),
            manifest,
            data,
            root,
            revision,
            supported: true,
            servers: servers.into_values().collect(),
            content,
            hooks,
        })
    }

    fn unavailable(files: &WorkspaceFiles, identity: &str, record: &Value) -> io::Result<Self> {
        let (root, data) = locations(files, identity, record)?;
        let servers = record["mcp"]
            .as_object()
            .ok_or_else(invalid)?
            .iter()
            .map(|(name, state)| {
                Ok(Definition {
                    name: name.clone(),
                    row: json!({}),
                    unsupported: Some("The installed plugin is unavailable."),
                    enabled: enabled(state)?,
                    policy: serde_json::from_value(state.clone()).map_err(|_| invalid())?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            identity: identity.into(),
            record: record.clone(),
            manifest: json!({}),
            root,
            data,
            revision: String::new(),
            supported: false,
            servers,
            hooks: hook_content::Content::default(),
            content: imported_content::Content {
                skills: Vec::new(),
                commands: Vec::new(),
                agent_metadata: None,
            },
        })
    }

    fn server(&self, definition: &Definition) -> io::Result<mcp::Server> {
        mcp::imported(
            &definition.row,
            &self.identity,
            &self.revision,
            definition.policy.clone(),
        )
    }
}

fn locations(
    files: &WorkspaceFiles,
    identity: &str,
    record: &Value,
) -> io::Result<(PathBuf, PathBuf)> {
    let name = record["name"]
        .as_str()
        .filter(|name| safe_name(name, 100))
        .ok_or_else(invalid)?;
    let source = record["source"]["sourceId"]
        .as_str()
        .filter(|source| source.len() == 16 && source.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(invalid)?;
    let version = record["activeVersion"]
        .as_str()
        .filter(|version| safe_name(version, 100) && !version.ends_with('.'))
        .ok_or_else(invalid)?;
    if identity != format!("{name}@{source}")
        || !record["versions"].is_object()
        || !record["versions"][version].is_object()
        || !record["mcp"].is_object()
        || !matches!(
            record["source"]["kind"].as_str(),
            Some("local" | "git" | "marketplace-local" | "marketplace-git")
        )
        || record["source"]["source"]
            .as_str()
            .is_none_or(|source| source.is_empty() || source.len() > 2048)
    {
        return Err(invalid());
    }
    enabled(record)?;
    let root = files
        .root
        .join("plugins/cache")
        .join(source)
        .join(name)
        .join(version);
    Ok((
        root,
        files.root.join("plugins/data").join(source).join(name),
    ))
}

fn registry(files: &WorkspaceFiles) -> io::Result<Value> {
    let value = read_json(
        files,
        &files.root.join("plugins/registry.json"),
        MAX_REGISTRY,
    )?
    .unwrap_or_else(|| json!({"version":1,"plugins":{}}));
    if value["version"] != 1 || records(&value)?.len() > 128 {
        return Err(invalid());
    }
    Ok(value)
}

fn records(value: &Value) -> io::Result<&Map<String, Value>> {
    value["plugins"].as_object().ok_or_else(invalid)
}
fn enabled(value: &Value) -> io::Result<bool> {
    value["enabled"].as_bool().ok_or_else(invalid)
}
fn invalid() -> io::Error {
    documents::invalid("invalid imported plugin registry or bundle")
}

fn safe_name(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
        && !matches!(
            value.to_ascii_lowercase().split('.').next().unwrap(),
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "com1"
                | "com2"
                | "com3"
                | "com4"
                | "com5"
                | "com6"
                | "com7"
                | "com8"
                | "com9"
                | "lpt1"
                | "lpt2"
                | "lpt3"
                | "lpt4"
                | "lpt5"
                | "lpt6"
                | "lpt7"
                | "lpt8"
                | "lpt9"
        )
}

pub(super) fn inside(root: &Path, value: &str) -> io::Result<PathBuf> {
    let path = Path::new(value);
    let path = if path.is_absolute() {
        path.strip_prefix(root).map_err(|_| invalid())?
    } else {
        path
    };
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => relative.push(name),
            Component::CurDir => {}
            Component::ParentDir if relative.pop() => {}
            _ => return Err(invalid()),
        }
    }
    Ok(root.join(relative))
}

pub(super) fn paths(value: &Value) -> io::Result<Vec<String>> {
    let values = match value {
        Value::String(_) => vec![value],
        Value::Array(values) => values.iter().collect(),
        _ => return Err(invalid()),
    };
    values
        .into_iter()
        .map(|value| {
            value
                .as_str()
                .filter(|path| !path.is_empty() && path.len() <= 2048)
                .map(str::to_owned)
                .ok_or_else(invalid)
        })
        .collect()
}

fn read_json(files: &WorkspaceFiles, path: &Path, limit: usize) -> io::Result<Option<Value>> {
    match files.snapshot(path, limit) {
        Ok(file) => file
            .map(|file| serde_json::from_slice(&file.bytes).map_err(|_| invalid()))
            .transpose(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn manifest(files: &WorkspaceFiles, root: &Path) -> io::Result<(Value, bool, bool)> {
    if let Some(value) = read_json(files, &root.join("plugin.json"), MAX_DOCUMENT)? {
        if value["$schema"] == PORTABLE_SCHEMA {
            return Ok((value, true, false));
        }
        if value["$schema"]
            .as_str()
            .is_some_and(|value| value.starts_with("https://agent-plugins.org/schemas/"))
        {
            return Err(invalid());
        }
    }
    for (path, claude) in [
        (".codex-plugin/plugin.json", false),
        (".claude-plugin/plugin.json", true),
    ] {
        if let Some(value) = read_json(files, &root.join(path), MAX_DOCUMENT)? {
            return Ok((value, false, claude));
        }
    }
    Err(invalid())
}

fn tree_digest(files: &WorkspaceFiles, root: &Path) -> io::Result<String> {
    let mut digest = Sha256::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    let (mut count, mut total) = (0, 0);
    while let Some((directory, depth)) = pending.pop() {
        if depth > 64 {
            return Err(invalid());
        }
        let handle = files.open_private_directory(&directory, false)?;
        for entry in handle.entries()? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if (!kind.is_dir() && !kind.is_file()) || entry.file_name().to_str().is_none() {
                return Err(invalid());
            }
        }
        for entry in files.list(&directory)? {
            count += 1;
            if count > 4000 {
                return Err(invalid());
            }
            let relative = entry.path.strip_prefix(root).map_err(|_| invalid())?;
            digest.update(relative.to_string_lossy().as_bytes());
            digest.update([0, u8::from(entry.directory)]);
            if entry.directory {
                files.open_private_directory(&entry.path, false)?;
                pending.push((entry.path, depth + 1));
            } else {
                let snapshot = files.snapshot(&entry.path, MAX_FILE)?.ok_or_else(invalid)?;
                total += snapshot.bytes.len();
                if total > MAX_BUNDLE {
                    return Err(invalid());
                }
                digest.update((snapshot.bytes.len() as u64).to_le_bytes());
                digest.update(&snapshot.bytes);
                digest.update([u8::from(snapshot.executable)]);
            }
        }
    }
    Ok(hex(&digest.finalize()))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn policy_name(server: &str, tool: &str) -> String {
    if tool.starts_with(&format!("mcp__{server}__")) {
        tool.to_owned()
    } else {
        mcp::qualified(server, tool)
    }
}
