//! Admit installed tool and policy components through the import-free Wasmtime runtime.

use super::plugin_bundles::{self, Installation, Kind, Metadata};
use hydra_desktop_rust::files::WorkspaceFiles;
use semver::Version;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use wasmtime::{
    component::{Component, Instance, Linker},
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap,
};

const MAX_PLUGINS: usize = 32;
const MAX_TOOLS_PER_PLUGIN: usize = 16;
const MAX_HOOKS_PER_PLUGIN: usize = 8;
const MAX_TOOLS_PER_HOOK: usize = 32;
const MAX_DENIAL_BYTES: usize = 1024;
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_COMPONENT_BYTES: usize = 2 * 1024 * 1024;
const MAX_CALL_BYTES: usize = 32 * 1024;
const MAX_SCHEMA_BYTES: usize = 32 * 1024;
const MAX_FUEL: u64 = 20_000_000;
const FUEL_YIELD_INTERVAL: u64 = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tool {
    pub name: String,
    pub schema: Arc<Value>,
    raw_name: String,
    plugin: Arc<Plugin>,
}

impl Tool {
    pub fn approval_reason(&self) -> String {
        format!(
            "Allow one call to WASM plugin {} {} with SHA-256 {}?",
            self.plugin.id, self.plugin.version, self.plugin.sha256
        )
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    pub tools: BTreeMap<String, Tool>,
    pub hooks: Vec<Hook>,
    pub unavailable: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Hook {
    name: String,
    tools: Vec<String>,
    plugin: Arc<Plugin>,
}

impl Hook {
    pub fn matches(&self, tool: &str) -> bool {
        self.tools.iter().any(|name| name == tool)
    }

    pub fn identity(&self) -> Value {
        json!({"pluginId":self.plugin.id,"version":self.plugin.version.to_string(),
            "sha256":self.plugin.sha256,"hook":self.name})
    }

    fn current(&self) -> bool {
        if let Some(installation) = &self.plugin.installation {
            return read_installed(installation).is_ok_and(|entries| entries.hooks.contains(self));
        }
        let Ok(files) = WorkspaceFiles::open(self.plugin.directory.clone()) else {
            return false;
        };
        read_manifest(&files, &files.root).is_some_and(|entries| entries.hooks.contains(self))
    }
}

#[derive(Default)]
struct Contributions {
    tools: Vec<Tool>,
    hooks: Vec<Hook>,
}

#[derive(Debug, PartialEq)]
struct Plugin {
    id: String,
    version: Version,
    directory: PathBuf,
    artifact: String,
    sha256: String,
    limits: Limits,
    installation: Option<Installation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    plugin: Metadata,
    capabilities: Capabilities,
    #[serde(default)]
    permissions: Permissions,
    limits: Limits,
    #[serde(default)]
    tools: Vec<ToolSpec>,
    #[serde(default)]
    hooks: Vec<HookSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capabilities {
    #[serde(default)]
    tools: bool,
    #[serde(default)]
    hooks: bool,
    #[serde(default)]
    resources: bool,
    #[serde(default)]
    models: bool,
    #[serde(default)]
    ui: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    filesystem: Option<String>,
    #[serde(default)]
    network: Vec<String>,
    #[serde(default)]
    credentials: Vec<String>,
    #[serde(default)]
    process: bool,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Limits {
    memory_mb: usize,
    timeout_ms: u64,
    #[serde(default = "default_fuel")]
    fuel: u64,
}

fn default_fuel() -> u64 {
    MAX_FUEL
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolSpec {
    name: String,
    description: String,
    input_schema: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HookSpec {
    name: String,
    point: HookPoint,
    tools: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum HookPoint {
    BeforeTool,
}

#[derive(Clone)]
pub(super) struct Runtime {
    jobs: Arc<Semaphore>,
    compiled: Arc<Mutex<Cache>>,
}

#[derive(Default)]
struct Cache {
    engine: Option<Engine>,
    last: Option<(String, Component)>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            jobs: Arc::new(Semaphore::new(1)),
            compiled: Arc::default(),
        }
    }
}

impl Catalog {
    pub fn scan(profile: &Path) -> Self {
        let mut catalog = Self::default();
        let root = profile.join("plugins");
        match WorkspaceFiles::open(root) {
            Ok(files) => {
                if scan_root(&files, &mut catalog).is_err() {
                    catalog.unavailable += 1;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => catalog.unavailable += 1,
        }
        let installed = (|| -> std::io::Result<()> {
            let mut ids: std::collections::HashSet<_> = catalog
                .tools
                .values()
                .map(|tool| tool.plugin.id.clone())
                .chain(catalog.hooks.iter().map(|hook| hook.plugin.id.clone()))
                .collect();
            for installation in plugin_bundles::installed(profile, Kind::Wasm)? {
                if !ids.insert(installation.id.clone()) {
                    return Err(std::io::Error::other("duplicate WASM plugin ID"));
                }
                let entries = read_installed(&installation)?;
                catalog.tools.extend(
                    entries
                        .tools
                        .into_iter()
                        .map(|tool| (tool.name.clone(), tool)),
                );
                catalog.hooks.extend(entries.hooks);
            }
            Ok(())
        })();
        if installed.is_err() {
            catalog.tools.clear();
            catalog.hooks.clear();
            catalog.unavailable += 1;
        }
        catalog.hooks.sort_unstable_by(|left, right| {
            (&left.plugin.id, &left.name).cmp(&(&right.plugin.id, &right.name))
        });
        catalog
    }

    pub fn has_entries(&self) -> bool {
        !self.tools.is_empty() || self.unavailable != 0
    }

    pub fn contains(&self, tool: &Tool) -> bool {
        self.tools.get(&tool.name) == Some(tool)
    }
}

fn scan_root(files: &WorkspaceFiles, catalog: &mut Catalog) -> io::Result<()> {
    let directory = files.open_private_directory(&files.root, false)?;
    let mut count = 0;
    for entry in directory.entries()? {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || matches!(
                entry.file_name().to_str(),
                Some("cache" | "data" | "external")
            )
        {
            continue;
        }
        if count == MAX_PLUGINS {
            catalog.unavailable += 1;
            break;
        }
        count += 1;
        let directory = files.root.join(entry.file_name());
        match read_manifest(files, &directory) {
            Some(entries) => {
                catalog.tools.extend(
                    entries
                        .tools
                        .into_iter()
                        .map(|tool| (tool.name.clone(), tool)),
                );
                catalog.hooks.extend(entries.hooks);
            }
            None => catalog.unavailable += 1,
        }
    }
    Ok(())
}

fn read_manifest(files: &WorkspaceFiles, directory: &Path) -> Option<Contributions> {
    let record = files
        .snapshot(&directory.join("plugin.toml"), MAX_MANIFEST_BYTES)
        .ok()??;
    manifest(directory, std::str::from_utf8(&record.bytes).ok()?).ok()
}

fn manifest(directory: &Path, raw: &str) -> Result<Contributions, ()> {
    let manifest: Manifest = toml::from_str(raw).map_err(|_| ())?;
    if !manifest.plugin.enabled {
        return Ok(Contributions::default());
    }
    if directory.file_name().and_then(|name| name.to_str()) != Some(manifest.plugin.id.as_str()) {
        return Err(());
    }
    contributions(directory, manifest, None)
}

fn read_installed(installation: &Installation) -> io::Result<Contributions> {
    if !installation.current() {
        return Err(io::Error::other("WASM installation is no longer enabled"));
    }
    let _lease = plugin_bundles::lease(&installation.lease_path(), true)?;
    plugin_bundles::check_installation(installation)?;
    let root = installation.directory();
    let files = WorkspaceFiles::open(root.clone())?;
    let record = files
        .snapshot(&root.join("plugin.toml"), MAX_MANIFEST_BYTES)?
        .ok_or_else(|| io::Error::other("installed WASM manifest is missing"))?;
    let manifest = toml::from_str(std::str::from_utf8(&record.bytes).map_err(io::Error::other)?)
        .map_err(|_| io::Error::other("invalid installed WASM manifest"))?;
    contributions(&root, manifest, Some(installation.clone()))
        .map_err(|_| io::Error::other("invalid installed WASM capabilities"))
}

fn contributions(
    directory: &Path,
    manifest: Manifest,
    installation: Option<Installation>,
) -> Result<Contributions, ()> {
    let metadata = manifest.plugin;
    let permissions = manifest.permissions;
    let capability = manifest.capabilities;
    let limits = manifest.limits;
    if metadata.runtime != "wasm"
        || metadata.api_version != "1"
        || metadata.version.to_string().len() > 128
        || !valid_id(&metadata.id)
        || !valid_artifact(&metadata.artifact)
        || metadata.sha256.len() != 64
        || !metadata
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || !(capability.tools || capability.hooks)
        || capability.tools == manifest.tools.is_empty()
        || capability.hooks == manifest.hooks.is_empty()
        || capability.resources
        || capability.models
        || capability.ui
        || permissions
            .filesystem
            .as_deref()
            .is_some_and(|value| value != "none")
        || !permissions.network.is_empty()
        || !permissions.credentials.is_empty()
        || permissions.process
        || !(1..=64).contains(&limits.memory_mb)
        || !(1..=5000).contains(&limits.timeout_ms)
        || !(1..=MAX_FUEL).contains(&limits.fuel)
        || manifest.tools.len() > MAX_TOOLS_PER_PLUGIN
        || manifest.hooks.len() > MAX_HOOKS_PER_PLUGIN
    {
        return Err(());
    }
    let plugin = Arc::new(Plugin {
        id: metadata.id,
        version: metadata.version,
        directory: directory.to_path_buf(),
        artifact: metadata.artifact,
        sha256: metadata.sha256,
        limits,
        installation,
    });
    let mut tools: Vec<Tool> = Vec::new();
    for spec in manifest.tools {
        if !valid_tool_name(&spec.name)
            || spec.description.trim().is_empty()
            || spec.description.len() > 1024
            || spec.input_schema["type"] != "object"
            || spec.input_schema.to_string().len() > MAX_SCHEMA_BYTES
            || tools.iter().any(|tool| tool.raw_name == spec.name)
        {
            return Err(());
        }
        let name = format!("wasm__{}__{}", plugin.id.replace('.', "_"), spec.name);
        tools.push(Tool {
            schema: Arc::new(
                json!({"name":name,"description":spec.description,"parameters":spec.input_schema}),
            ),
            name,
            raw_name: spec.name,
            plugin: Arc::clone(&plugin),
        });
    }
    let mut hooks = Vec::<Hook>::new();
    for spec in manifest.hooks {
        let HookSpec {
            name,
            point: HookPoint::BeforeTool,
            tools,
        } = spec;
        if !valid_tool_name(&name)
            || hooks.iter().any(|hook| hook.name == name)
            || !(1..=MAX_TOOLS_PER_HOOK).contains(&tools.len())
            || tools.iter().enumerate().any(|(index, name)| {
                name.is_empty()
                    || name.len() > 256
                    || !name.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
                    || tools[..index].contains(name)
            })
        {
            return Err(());
        }
        hooks.push(Hook {
            name,
            tools,
            plugin: Arc::clone(&plugin),
        });
    }
    Ok(Contributions { tools, hooks })
}

pub(super) fn validate_bundle(root: &Path) -> io::Result<()> {
    let files = WorkspaceFiles::open(root.to_owned())?;
    let record = files
        .snapshot(&root.join("plugin.toml"), MAX_MANIFEST_BYTES)?
        .ok_or_else(|| io::Error::other("WASM manifest is missing"))?;
    let manifest = toml::from_str(std::str::from_utf8(&record.bytes).map_err(io::Error::other)?)
        .map_err(|_| io::Error::other("invalid WASM manifest"))?;
    let entries = contributions(root, manifest, None)
        .map_err(|_| io::Error::other("invalid WASM capabilities"))?;
    let plugin = entries
        .tools
        .first()
        .map(|tool| &tool.plugin)
        .or_else(|| entries.hooks.first().map(|hook| &hook.plugin))
        .ok_or_else(|| io::Error::other("WASM bundle has no contributions"))?;
    let permit = Arc::new(Semaphore::new(1))
        .try_acquire_owned()
        .expect("one validation job");
    let (engine, component, _permit) =
        compile(plugin, &Mutex::new(Cache::default()), permit).map_err(io::Error::other)?;
    use wasmtime::component::types::{ComponentItem, Type};
    for (name, required, arity, hook) in [
        ("invoke", !entries.tools.is_empty(), 2, false),
        ("before-tool", !entries.hooks.is_empty(), 3, true),
    ] {
        if !required {
            continue;
        }
        let ty = component.component_type();
        let Some(export) = ty.get_export(&engine, name) else {
            return Err(io::Error::other(
                "WASM bundle is missing a declared entry point",
            ));
        };
        let ComponentItem::ComponentFunc(function) = export.ty else {
            return Err(io::Error::other(
                "WASM entry point must be a component function",
            ));
        };
        let parameters: Vec<_> = function.params().collect();
        let results: Vec<_> = function.results().collect();
        let valid_result = match results.as_slice() {
            [Type::Result(result)] => {
                matches!(result.err(), Some(Type::String))
                    && match result.ok() {
                        Some(Type::Option(option)) if hook => matches!(option.ty(), Type::String),
                        Some(Type::String) if !hook => true,
                        _ => false,
                    }
            }
            _ => false,
        };
        if parameters.len() != arity
            || parameters.iter().any(|(_, ty)| !matches!(ty, Type::String))
            || !valid_result
        {
            return Err(io::Error::other(
                "WASM entry point does not implement its declared Hydra interface",
            ));
        }
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    id.len() <= 32
        && id.split('.').all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

fn valid_tool_name(name: &str) -> bool {
    name.len() <= 24
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

fn valid_artifact(artifact: &str) -> bool {
    artifact.strip_suffix(".wasm").is_some_and(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

pub(super) fn check_input(arguments: &str) -> Result<(), &'static str> {
    if arguments.len() > MAX_CALL_BYTES
        || !serde_json::from_str::<Value>(arguments).is_ok_and(|value| value.is_object())
    {
        return Err("WASM tool arguments must be a JSON object within the input limit");
    }
    Ok(())
}

impl Runtime {
    pub async fn call(
        &self,
        tool: &Tool,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(String, bool), &'static str> {
        let mut cancel = cancel.clone();
        let operation = async {
            let (engine, component, _permit) = self.prepare(&tool.plugin, None).await?;
            execute(&engine, &component, tool, arguments).await
        };
        tokio::select! {
            biased;
            _ = cancel.wait_for(|cancelled| *cancelled) => Err("WASM tool canceled"),
            result = tokio::time::timeout(Duration::from_millis(tool.plugin.limits.timeout_ms), operation) => {
                result.map_err(|_| "WASM tool timed out")?
            }
        }
    }

    /// Check the admitted manifest and apply its policy to one proposed tool call.
    pub async fn before_tool(
        &self,
        hook: &Hook,
        tool: &str,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Option<String>, &'static str> {
        if check_input(arguments).is_err() {
            return Err("WASM hook requires a bounded JSON tool input");
        }
        let mut cancel = cancel.clone();
        let operation = async {
            let (engine, component, _permit) =
                self.prepare(&hook.plugin, Some(hook.clone())).await?;
            let (mut store, instance) =
                instantiate(&engine, &component, &hook.plugin.limits).await?;
            let before = instance
                .get_typed_func::<(&str, &str, &str), (Result<Option<String>, String>,)>(
                    &mut store,
                    "before-tool",
                )
                .map_err(|_| "WASM component does not export hydra:hook@1.0.0 before-tool")?;
            let (decision,) = before
                .call_async(&mut store, (&hook.name, tool, arguments))
                .await
                .map_err(|_| "WASM hook trapped or exceeded an execution limit")?;
            let reason = decision.map_err(|_| "WASM hook reported an error")?;
            if reason
                .as_ref()
                .is_some_and(|reason| reason.trim().is_empty() || reason.len() > MAX_DENIAL_BYTES)
            {
                return Err("WASM hook returned an invalid denial reason");
            }
            let expected = hook.clone();
            if !tokio::task::spawn_blocking(move || expected.current())
                .await
                .unwrap_or(false)
            {
                return Err("WASM hook changed during the tool call");
            }
            Ok(reason)
        };
        tokio::select! {
            biased;
            _ = cancel.wait_for(|cancelled| *cancelled) => Err("WASM hook canceled"),
            result = tokio::time::timeout(Duration::from_millis(hook.plugin.limits.timeout_ms), operation) => {
                result.map_err(|_| "WASM hook timed out")?
            }
        }
    }

    async fn prepare(
        &self,
        plugin: &Arc<Plugin>,
        hook: Option<Hook>,
    ) -> Result<(Engine, Component, OwnedSemaphorePermit), &'static str> {
        let permit = Arc::clone(&self.jobs)
            .acquire_owned()
            .await
            .map_err(|_| "WASM runtime stopped")?;
        let plugin = Arc::clone(plugin);
        let cache = Arc::clone(&self.compiled);
        tokio::task::spawn_blocking(move || {
            if hook.is_some_and(|hook| !hook.current()) {
                return Err("WASM hook changed during the tool call");
            }
            compile(&plugin, &cache, permit)
        })
        .await
        .map_err(|_| "WASM compilation did not finish")?
    }
}

fn compile(
    plugin: &Plugin,
    cache: &Mutex<Cache>,
    permit: OwnedSemaphorePermit,
) -> Result<(Engine, Component, OwnedSemaphorePermit), &'static str> {
    let _lease = plugin
        .installation
        .as_ref()
        .map(|source| plugin_bundles::lease(&source.lease_path(), true))
        .transpose()
        .map_err(|_| "WASM installed bundle is unavailable")?;
    let files = WorkspaceFiles::open(plugin.directory.clone())
        .map_err(|_| "WASM plugin directory is unavailable")?;
    let artifact = files
        .snapshot(
            &plugin.directory.join(&plugin.artifact),
            MAX_COMPONENT_BYTES,
        )
        .map_err(|_| "WASM component is unreadable or exceeds its size limit")?
        .ok_or("WASM component is unavailable")?;
    let digest: String = Sha256::digest(&artifact.bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != plugin.sha256 {
        return Err("WASM component digest differs from the approved manifest");
    }
    let mut cache = cache
        .lock()
        .map_err(|_| "WASM compiler state is unavailable")?;
    let engine = match &cache.engine {
        Some(engine) => engine.clone(),
        None => {
            let mut config = Config::new();
            config.consume_fuel(true).max_wasm_stack(256 * 1024);
            let engine = Engine::new(&config).map_err(|_| "WASM engine is unavailable")?;
            cache.engine = Some(engine.clone());
            engine
        }
    };
    if let Some((_, component)) = cache.last.as_ref().filter(|(hash, _)| hash == &digest) {
        return Ok((engine, component.clone(), permit));
    }
    let component =
        Component::new(&engine, &artifact.bytes).map_err(|_| "Invalid WASM component")?;
    if component.component_type().imports(&engine).next().is_some() {
        return Err("WASM tools may not import host capabilities");
    }
    cache.last = Some((digest, component.clone()));
    Ok((engine, component, permit))
}

async fn execute(
    engine: &Engine,
    component: &Component,
    tool: &Tool,
    arguments: &str,
) -> Result<(String, bool), &'static str> {
    let (mut store, instance) = instantiate(engine, component, &tool.plugin.limits).await?;
    let invoke = instance
        .get_typed_func::<(&str, &str), (Result<String, String>,)>(&mut store, "invoke")
        .map_err(|_| "WASM component does not export hydra:tool@1.0.0 invoke")?;
    let (result,) = invoke
        .call_async(&mut store, (&tool.raw_name, arguments))
        .await
        .map_err(|error| {
            if error.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) {
                "WASM tool exhausted its fuel"
            } else {
                "WASM tool trapped or exceeded an execution limit"
            }
        })?;
    let (text, error) = match result {
        Ok(text) => (text, false),
        Err(message) => (message, true),
    };
    if text.len() > MAX_CALL_BYTES {
        return Err("WASM tool result exceeds the output limit");
    }
    Ok((text, error))
}

async fn instantiate(
    engine: &Engine,
    component: &Component,
    limits: &Limits,
) -> Result<(Store<StoreLimits>, Instance), &'static str> {
    let mut store = Store::new(
        engine,
        StoreLimitsBuilder::new()
            .memory_size(limits.memory_mb * 1024 * 1024)
            .memories(1)
            .tables(2)
            .table_elements(4096)
            .instances(4)
            .trap_on_grow_failure(true)
            .build(),
    );
    store.limiter(|limits: &mut StoreLimits| limits);
    store
        .set_fuel(limits.fuel)
        .map_err(|_| "WASM fuel could not be configured")?;
    store
        .fuel_async_yield_interval(Some(FUEL_YIELD_INTERVAL))
        .map_err(|_| "WASM scheduling could not be configured")?;
    store.set_hostcall_fuel(4 * MAX_CALL_BYTES);
    store.set_max_component_handles(16);
    let instance = Linker::new(engine)
        .instantiate_async(&mut store, component)
        .await
        .map_err(|_| "WASM tool could not start within its limits")?;
    Ok((store, instance))
}
