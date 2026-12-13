//! Read-only inventory of a legacy Cordis profile and its native migration work.

use cap_std::{ambient_authority, fs::Dir};
use clap::{builder::PathBufValueParser, Arg, ArgAction, Command};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env,
    ffi::OsString,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use super::migration_yaml::{invalid, patches, Node};

const PATCH: &str = "cordis.patch.yml";
const MAX_INPUT: u64 = 1024 * 1024;
const BASE: &str = "@hydraharness/harness-base";
const WEB: &str = "@hydraharness/harness-web-app";
const HEADLESS: &str = "@hydraharness/harness-headless";

pub(super) fn run(args: Vec<OsString>) -> Result<(), Box<dyn std::error::Error>> {
    let command = Command::new("hydra-host-rust migrate")
        .about("Inspect native migration inputs without changing profile data")
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .required_unless_present("inspect-data")
                .conflicts_with("inspect-data"),
        )
        .arg(
            Arg::new("inspect-data")
                .long("inspect-data")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("max-log-bytes")
                .long("max-log-bytes")
                .value_parser(clap::value_parser!(u64))
                .requires("inspect-data"),
        )
        .arg(
            Arg::new("max-entries")
                .long("max-entries")
                .value_parser(clap::value_parser!(usize))
                .requires("inspect-data"),
        )
        .arg(Arg::new("profile").long("profile").default_value("web"))
        .arg(
            Arg::new("home")
                .long("home")
                .value_parser(PathBufValueParser::new()),
        )
        .arg(
            Arg::new("installation")
                .long("installation")
                .value_name("CLI-PACKAGE-DIR")
                .value_parser(PathBufValueParser::new())
                .required_unless_present("inspect-data"),
        )
        .arg(
            Arg::new("patch")
                .long("patch")
                .value_parser(PathBufValueParser::new())
                .action(ArgAction::Append),
        )
        .arg(
            Arg::new("agent")
                .long("agent")
                .value_name("ID=FILE")
                .help("Analyze an explicitly named Agent entry-list file without mounting it")
                .action(ArgAction::Append),
        );
    let options = match command.try_get_matches_from(
        std::iter::once(OsString::from("hydra-host-rust migrate")).chain(args),
    ) {
        Ok(options) => options,
        Err(error)
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            error.print()?;
            return Ok(());
        }
        Err(_) => {
            return Err(invalid("invalid native migration arguments; run migrate --help").into())
        }
    };
    let home = options
        .get_one::<PathBuf>("home")
        .cloned()
        .or_else(|| {
            env::var_os("HYDRA_HOME")
                .filter(|value| !value.to_string_lossy().trim().is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| env::home_dir().map(|home| home.join(".hydra")))
        .ok_or_else(|| invalid("could not resolve the Hydra home"))?;
    if options.get_flag("inspect-data") {
        if ["installation", "profile", "patch", "agent"]
            .into_iter()
            .any(|name| options.value_source(name) == Some(clap::parser::ValueSource::CommandLine))
        {
            return Err(
                invalid("data inspection accepts only its home and inspection budgets").into(),
            );
        }
        let mut limits = super::profile_inspect::Limits::defaults();
        if let Some(value) = options.get_one::<u64>("max-log-bytes") {
            limits.max_log_bytes = *value;
        }
        if let Some(value) = options.get_one::<usize>("max-entries") {
            limits.max_entries = *value;
        }
        let report = if options.contains_id("max-log-bytes") || options.contains_id("max-entries") {
            super::profile_inspect::inspect_with_limits(&home, &limits)?
        } else {
            super::profile_inspect::inspect(&home)?
        };
        let mut stdout = io::stdout().lock();
        serde_json::to_writer_pretty(&mut stdout, &report)?;
        writeln!(&mut stdout)?;
        return Ok(());
    }
    let installation = options
        .get_one::<PathBuf>("installation")
        .expect("required by Clap");
    let name = options
        .get_one::<String>("profile")
        .expect("defaulted by Clap");
    let overlays: Vec<_> = options
        .get_many::<PathBuf>("patch")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let mut agents = BTreeMap::new();
    for (index, input) in options
        .get_many::<String>("agent")
        .into_iter()
        .flatten()
        .enumerate()
    {
        let (id, file) = input
            .split_once('=')
            .ok_or_else(|| invalid("Agent input requires ID=FILE"))?;
        if !super::agent_presets::valid_id(id) || file.is_empty() || agents.contains_key(id) {
            return Err(invalid(
                "Agent inputs require distinct valid preset IDs and nonempty file paths",
            )
            .into());
        }
        let file = std::fs::File::open(file).map_err(|_| invalid("cannot open Agent input"))?;
        let content = bounded(file).map_err(|_| invalid("cannot read Agent input"))?;
        let graph = from_entries("agent", &format!("agent-input:{}", index + 1), &content)?;
        agents.insert(id.to_owned(), graph);
    }
    let report = inspect(&home, installation, name, &overlays, &agents)?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &report)?;
    writeln!(&mut stdout)?;
    Ok(())
}

#[derive(Default, Deserialize)]
struct Package {
    #[serde(default)]
    hydra: Hydra,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
}

#[derive(Default, Deserialize)]
struct Hydra {
    profile: Option<Profile>,
    bundle: Option<Bundle>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    #[serde(default)]
    bundles: Vec<String>,
    #[serde(default)]
    plugin_enablement: BTreeMap<String, bool>,
}

#[derive(Deserialize)]
struct Bundle {
    patch: PathBuf,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    format_version: u32,
    profile: String,
    ready_for_cutover: bool,
    layers: Vec<Layer>,
    profile_dependencies: Vec<String>,
    plugins: Vec<Plugin>,
    findings: Vec<Finding>,
    web_rpc_methods: WebRpcMethods,
    known_session_event_types: usize,
    composition: CompositionReport,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CompositionReport {
    fully_analyzed: bool,
    analysis_scope: &'static str,
    agent_inputs: &'static str,
    agent_graph_count: usize,
    browser_transport: &'static str,
    sealed_client_artifact: &'static str,
    available_provider_count: usize,
    plan_compiled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<CompositionSummary>,
    diagnostics: Vec<super::composition::Diagnostic>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CompositionSummary {
    host_provider_count: usize,
    agent_count: usize,
    static_tool_count: usize,
    deferred_consumer_count: usize,
    client_module_count: usize,
    entry_count: usize,
    layer_update_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WebRpcMethods {
    preview: Vec<&'static str>,
    pending: Vec<&'static str>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Layer {
    pub source: String,
    pub patch_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Plugin {
    id: Option<String>,
    package: Option<String>,
    scope: Vec<String>,
    source: String,
    required: bool,
    activation: &'static str,
    migration: &'static str,
    expressions: Vec<Expression>,
}

#[derive(Serialize)]
struct Expression {
    field: String,
    translation: &'static str,
}

#[derive(Clone, Serialize)]
pub(super) struct Finding {
    pub source: String,
    pub row: usize,
    pub code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// A layer-resolved graph; only entries reachable from `roots` form the composition.
/// Values may contain private configuration and are never serialized for inventory output.
#[derive(Clone)]
pub(super) struct ResolvedGraph {
    pub profile: String,
    pub dependencies: Vec<String>,
    pub layers: Vec<Layer>,
    pub entries: Vec<ResolvedEntry>,
    pub roots: Vec<usize>,
    pub findings: Vec<Finding>,
}

#[derive(Clone)]
pub(super) struct SourceLocation {
    pub source: String,
    pub row: usize,
}

#[derive(Default)]
struct Graph {
    rows: Vec<ResolvedEntry>,
    roots: Vec<usize>,
    index: HashMap<String, usize>,
    layers: Vec<Layer>,
    findings: Vec<Finding>,
}

/// Stable keys and child indices address `ResolvedGraph::entries`, including retired rows.
#[derive(Clone, Default)]
pub(super) struct ResolvedEntry {
    pub key: usize,
    pub id: Option<String>,
    pub package: Option<String>,
    pub disabled: Node,
    /// Last whole configuration value; group children are authoritative through `children`.
    pub config: Node,
    pub group: bool,
    pub required: bool,
    pub source: String,
    pub row: usize,
    pub updates: Vec<SourceLocation>,
    pub children: Vec<usize>,
    pub inject: Node,
    pub isolate: Node,
    pub intercept: Node,
    pub metadata: BTreeMap<String, Node>,
    options: BTreeMap<String, Node>,
}

/// Resolve bundle, profile, home, enablement and invocation overlays without evaluating code.
pub(super) fn resolve(
    home: &Path,
    installation: &Path,
    name: &str,
    overlays: &[PathBuf],
) -> io::Result<ResolvedGraph> {
    profile_name(name)?;
    let home = Dir::open_ambient_dir(home, ambient_authority())
        .map_err(|_| invalid("cannot open the Hydra home"))?;
    let installation = Dir::open_ambient_dir(installation, ambient_authority())
        .map_err(|_| invalid("cannot open the legacy installation"))?;
    let profile_dir = Path::new("profiles").join(name);
    let manifest = optional(&home, &profile_dir.join("package.json"))?
        .map(|content| json::<Package>(&content, "profile manifest"))
        .transpose()?;
    let manifest = match manifest {
        Some(manifest) => manifest,
        None if matches!(name, "web" | "headless") => Package::default(),
        None => return Err(invalid("custom profile is missing its package manifest")),
    };
    let mut profile = manifest.hydra.profile.unwrap_or_else(|| Profile {
        bundles: match name {
            "web" => vec![BASE.into(), WEB.into()],
            "headless" => vec![BASE.into(), HEADLESS.into()],
            _ => vec![],
        },
        plugin_enablement: BTreeMap::new(),
    });
    if name == "headless" && profile.bundles == [BASE, WEB, HEADLESS] {
        profile.bundles.remove(1);
    }
    let mut graph = Graph::default();
    for bundle in profile.bundles {
        if !package_name(&bundle) {
            return Err(invalid("profile has an invalid bundle package name"));
        }
        let source = format!("bundle:{bundle}");
        let path = Path::new("node_modules").join(&bundle);
        let installed = open_dir(&installation, &path)?;
        let directory = match installed {
            Some(directory) => Some(directory),
            None => open_dir(&home, &profile_dir.join(&path))?,
        };
        let Some(directory) = directory else {
            graph.issue(&source, 0, "bundle-not-found", None);
            continue;
        };
        let package: Package = json(&read(&directory, Path::new("package.json"))?, &source)?;
        let patch = package
            .hydra
            .bundle
            .ok_or_else(|| invalid(format!("{source} has no bundle manifest")))?
            .patch;
        if patch.as_os_str().is_empty()
            || !patch
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(invalid(format!(
                "{source} patch must resolve inside its package"
            )));
        }
        graph.apply(&source, &read(&directory, &patch)?)?;
    }
    for (source, file) in [
        ("profile", profile_dir.join(PATCH)),
        ("home", PathBuf::from(PATCH)),
    ] {
        if let Some(content) = optional(&home, &file)? {
            graph.apply(source, &content)?;
        }
    }
    if !profile.plugin_enablement.is_empty() {
        graph.reindex();
        let source = "profile-enablement";
        graph.layers.push(Layer {
            source: source.into(),
            patch_count: profile.plugin_enablement.len(),
        });
        for (index, (id, enabled)) in profile.plugin_enablement.into_iter().enumerate() {
            match graph.index.get(&id) {
                Some(&target) => {
                    graph.rows[target].disabled = Node::Bool(!enabled);
                    graph.rows[target].updates.push(SourceLocation {
                        source: source.into(),
                        row: index + 1,
                    });
                }
                None => graph.issue(source, index + 1, "target-not-found", Some(&id)),
            }
        }
    }
    for (index, path) in overlays.iter().enumerate() {
        let source = format!("overlay:{}", index + 1);
        let file =
            std::fs::File::open(path).map_err(|_| invalid(format!("cannot open {source}")))?;
        graph.apply(
            &source,
            &bounded(file).map_err(|_| invalid(format!("cannot read {source}")))?,
        )?;
    }
    Ok(graph.finish(
        name,
        manifest
            .dependencies
            .into_keys()
            .filter(|name| package_name(name))
            .collect(),
    ))
}

/// Resolve in-memory layers through the same patch semantics as filesystem inventory.
#[cfg(test)]
pub(super) fn from_patches(profile: &str, layers: &[(&str, &str)]) -> io::Result<ResolvedGraph> {
    profile_name(profile)?;
    let mut graph = Graph::default();
    for (source, content) in layers {
        if content.len() as u64 > MAX_INPUT {
            return Err(invalid("migration input exceeds the size limit"));
        }
        graph.apply(source, content)?;
    }
    Ok(graph.finish(profile, Vec::new()))
}

/// Read an Agent's direct entry list without inventing a realm or patch target.
pub(super) fn from_entries(
    profile: &str,
    source: &str,
    content: &str,
) -> io::Result<ResolvedGraph> {
    profile_name(profile)?;
    if content.len() as u64 > MAX_INPUT {
        return Err(invalid("migration input exceeds the size limit"));
    }
    let entries = patches(content)?;
    let mut graph = Graph::default();
    graph.layers.push(Layer {
        source: source.into(),
        patch_count: 1,
    });
    graph.roots = graph.insert(entries, source, true)?;
    graph.validate_depth()?;
    Ok(graph.finish(profile, Vec::new()))
}

fn inspect(
    home: &Path,
    installation: &Path,
    name: &str,
    overlays: &[PathBuf],
    agents: &BTreeMap<String, ResolvedGraph>,
) -> io::Result<Report> {
    let graph = resolve(home, installation, name, overlays)?;
    let mut plugins = Vec::new();
    graph.inventory(&graph.roots, &mut Vec::new(), "enabled", &mut plugins);
    let (preview, pending) = super::vocabulary::WEB_RPC_METHODS
        .iter()
        .copied()
        .partition(|name| super::RpcMethod::resolve(name).is_some());
    let composition = composition_report(&graph, agents);
    Ok(Report {
        format_version: 1,
        profile: graph.profile,
        // The report is a migration inventory. The preview cannot activate imported profiles.
        ready_for_cutover: false,
        layers: graph.layers,
        profile_dependencies: graph.dependencies,
        plugins,
        findings: graph.findings,
        web_rpc_methods: WebRpcMethods { preview, pending },
        known_session_event_types: super::vocabulary::SESSION_EVENT_TYPES.len(),
        composition,
    })
}

fn composition_report(
    graph: &ResolvedGraph,
    agents: &BTreeMap<String, ResolvedGraph>,
) -> CompositionReport {
    use super::{composition, native_plugins::Id, profile::Selection};
    let platform = if cfg!(windows) {
        Some(composition::Platform::Windows)
    } else if cfg!(target_os = "linux") {
        Some(composition::Platform::Linux)
    } else if cfg!(target_os = "macos") {
        Some(composition::Platform::Macos)
    } else {
        None
    };
    // The registry names linked native providers; dry-run has no live Desktop Browser transport.
    let available: BTreeSet<_> = Id::ALL
        .into_iter()
        .filter(|id| *id != Id::Browser)
        .collect();
    let (plan, diagnostics) = match platform {
        Some(platform) => {
            let deployment = composition::Deployment {
                default_model: Selection::new("__unselected__", "__unselected__"),
                platform,
                sealed_client_modules: BTreeSet::new(),
                available_providers: available.clone(),
            };
            let analysis = composition::analyze(graph, agents, &deployment);
            (analysis.plan, analysis.diagnostics)
        }
        None => (
            None,
            vec![composition::Diagnostic {
                code: "platform-not-supported",
                scope: "deployment".into(),
                entry_key: None,
                source: None,
                row: None,
            }],
        ),
    };
    let summary = plan.as_ref().map(|plan| CompositionSummary {
        host_provider_count: plan.host.providers.len(),
        agent_count: plan.agents.len(),
        static_tool_count: plan.agents.values().map(|agent| agent.tools.len()).sum(),
        deferred_consumer_count: plan
            .agents
            .values()
            .map(|agent| agent.deferred_providers.len())
            .sum(),
        client_module_count: plan.client.modules.len(),
        entry_count: plan.provenance.len(),
        layer_update_count: plan
            .provenance
            .iter()
            .map(|entry| entry.updates.len())
            .sum(),
    });
    CompositionReport {
        // Dry-run cannot certify the installed Agent catalog or an unverified frontend artifact.
        fully_analyzed: false,
        analysis_scope: if agents.is_empty() {
            "host-only"
        } else {
            "host-and-explicit-agent-inputs"
        },
        agent_inputs: if agents.is_empty() {
            "not-supplied"
        } else {
            "explicit-files"
        },
        agent_graph_count: agents.len(),
        browser_transport: "unavailable",
        sealed_client_artifact: "not-supplied",
        available_provider_count: if platform.is_some() {
            available.len()
        } else {
            0
        },
        plan_compiled: plan.is_some(),
        summary,
        diagnostics,
    }
}

impl Graph {
    fn finish(mut self, profile: &str, dependencies: Vec<String>) -> ResolvedGraph {
        for key in (0..self.rows.len()).rev() {
            self.refresh_group_config(key);
        }
        ResolvedGraph {
            profile: profile.into(),
            dependencies,
            layers: self.layers,
            entries: self.rows,
            roots: self.roots,
            findings: self.findings,
        }
    }

    fn entry_node(&self, key: usize) -> Node {
        let entry = &self.rows[key];
        let mut options = entry.options.clone();
        if entry.group && (matches!(entry.config, Node::List(_)) || !entry.children.is_empty()) {
            options.insert(
                "config".into(),
                Node::List(
                    entry
                        .children
                        .iter()
                        .map(|&child| self.entry_node(child))
                        .collect(),
                ),
            );
        }
        Node::Map(options)
    }

    fn refresh_group_config(&mut self, key: usize) {
        if self.rows[key].group
            && (matches!(self.rows[key].config, Node::List(_))
                || !self.rows[key].children.is_empty())
        {
            let children = self.rows[key]
                .children
                .iter()
                .map(|&child| self.entry_node(child))
                .collect();
            let config = Node::List(children);
            self.rows[key].config = config.clone();
            self.rows[key].options.insert("config".into(), config);
        }
    }

    fn reindex(&mut self) {
        fn visit(rows: &[ResolvedEntry], children: &[usize], index: &mut HashMap<String, usize>) {
            for &position in children {
                let entry = &rows[position];
                if let Some(id) = &entry.id {
                    index.insert(id.clone(), position);
                }
                if entry.group {
                    visit(rows, &entry.children, index);
                }
            }
        }
        self.index.clear();
        visit(&self.rows, &self.roots, &mut self.index);
    }

    fn apply(&mut self, source: &str, content: &str) -> io::Result<()> {
        self.reindex();
        let rows = patches(content).map_err(|error| invalid(format!("{source}: {error}")))?;
        self.layers.push(Layer {
            source: source.into(),
            patch_count: rows.len(),
        });
        for (row, patch) in rows.into_iter().enumerate() {
            let Node::Map(mut patch) = patch else {
                return Err(invalid(format!(
                    "{source} patch {} must be a mapping",
                    row + 1
                )));
            };
            let id = entry_id(&mut patch, "id")?;
            let name = entry_id(&mut patch, "name")?;
            if let Some(insert) = patch.remove("insert") {
                let Node::List(children) = insert else {
                    return Err(invalid(format!(
                        "{source} patch {} insert must be an array",
                        row + 1
                    )));
                };
                let target = id.as_ref().and_then(|id| self.index.get(id)).copied();
                match target {
                    Some(target) if self.rows[target].group => {
                        if !matches!(self.rows[target].config, Node::List(_)) {
                            self.rows[target].config = Node::List(Vec::new());
                        }
                        let inserted = self.insert(children, source, true)?;
                        self.rows[target].children.extend(inserted);
                    }
                    Some(_) => self.issue(source, row + 1, "target-not-a-group", id.as_deref()),
                    None if id.is_some() => {
                        self.issue(source, row + 1, "target-not-found", id.as_deref())
                    }
                    None => {
                        let inserted = self.insert(children, source, true)?;
                        self.roots.extend(inserted);
                    }
                }
                continue;
            }
            let Some(target) = id.as_ref().and_then(|id| self.index.get(id)).copied() else {
                self.issue(
                    source,
                    row + 1,
                    if id.is_some() {
                        "target-not-found"
                    } else {
                        "missing-patch-id"
                    },
                    id.as_deref(),
                );
                continue;
            };
            if name
                .as_ref()
                .is_some_and(|name| self.rows[target].package.as_ref() != Some(name))
            {
                self.issue(source, row + 1, "package-mismatch", id.as_deref());
                continue;
            }
            let config_changed = patch.contains_key("config");
            self.refresh_group_config(target);
            let entry = &mut self.rows[target];
            let was_group = entry.group;
            entry.override_fields(&mut patch)?;
            entry.updates.push(SourceLocation {
                source: source.into(),
                row: row + 1,
            });
            if config_changed || entry.group != was_group {
                // Cordis never indexes children introduced by an ordinary config replacement.
                let children = self.take_group_children(target);
                let children = self.insert(children, source, false)?;
                self.rows[target].children = children;
            }
        }
        self.validate_depth()
    }

    fn validate_depth(&self) -> io::Result<()> {
        let mut pending: Vec<_> = self.roots.iter().map(|&key| (key, 0)).collect();
        while let Some((key, depth)) = pending.pop() {
            if depth > super::migration_yaml::MAX_DEPTH {
                return Err(invalid("resolved composition nesting limit exceeded"));
            }
            if self.rows[key].group {
                pending.extend(
                    self.rows[key]
                        .children
                        .iter()
                        .map(|&child| (child, depth + 1)),
                );
            }
        }
        Ok(())
    }

    fn insert(&mut self, items: Vec<Node>, source: &str, indexed: bool) -> io::Result<Vec<usize>> {
        let mut children = Vec::new();
        for (row, item) in items.into_iter().enumerate() {
            let Node::Map(mut values) = item else {
                return Err(invalid(format!(
                    "{source} inserted entry must be a mapping"
                )));
            };
            let mut entry = ResolvedEntry {
                options: values.clone(),
                key: self.rows.len(),
                id: entry_id(&mut values, "id")?,
                package: entry_id(&mut values, "name")?,
                source: source.into(),
                row: row + 1,
                ..ResolvedEntry::default()
            };
            entry.override_fields(&mut values)?;
            let position = self.rows.len();
            if indexed {
                if let Some(id) = &entry.id {
                    if self.index.insert(id.clone(), position).is_some() {
                        self.issue(source, 0, "duplicate-entry-id", Some(id));
                    }
                }
            }
            self.rows.push(entry);
            let nested = self.take_group_children(position);
            let nested = self.insert(nested, source, indexed)?;
            self.rows[position].children = nested;
            children.push(position);
        }
        Ok(children)
    }

    fn take_group_children(&mut self, index: usize) -> Vec<Node> {
        let entry = &self.rows[index];
        if entry.group {
            if let Node::List(children) = &entry.config {
                return children.clone();
            }
        }
        Vec::new()
    }

    fn issue(&mut self, source: &str, row: usize, code: &'static str, id: Option<&str>) {
        self.findings.push(Finding {
            source: source.into(),
            row,
            code,
            id: id.filter(|id| identifier(id)).map(str::to_owned),
        });
    }
}

impl ResolvedGraph {
    fn inventory(
        &self,
        rows: &[usize],
        scope: &mut Vec<String>,
        ancestor: &'static str,
        out: &mut Vec<Plugin>,
    ) {
        for &row in rows {
            let entry = &self.entries[row];
            let enabled = match (&entry.disabled, ancestor) {
                (_, "disabled") | (Node::Bool(true), _) => "disabled",
                (Node::Expression(_), _) | (_, "conditional") => "conditional",
                _ => "enabled",
            };
            let mut expressions = Vec::new();
            collect_expressions(&entry.disabled, "disabled", &mut expressions);
            collect_expressions(&entry.config, "config", &mut expressions);
            out.push(Plugin {
                id: entry
                    .id
                    .as_deref()
                    .filter(|id| identifier(id))
                    .map(str::to_owned),
                package: entry.package.as_deref().map(|name| {
                    if package_reference(name) {
                        name.into()
                    } else {
                        "<local plugin>".into()
                    }
                }),
                scope: scope.clone(),
                source: entry.source.clone(),
                required: entry.required,
                activation: enabled,
                migration: match entry.package.as_deref() {
                    _ if entry.group => "composition",
                    Some(
                        "@hydraharness/harness-session-persistence-jsonl"
                        | "@hydraharness/harness-tool-todo"
                        | "@hydraharness/harness-host-apiproxy"
                        | "@hydraharness/harness-tool-session-version"
                        | "@hydraharness/harness-obsidian-knowledge"
                        | "@hydraharness/harness-tool-media",
                    ) => "native-preview",
                    _ => "port-required",
                },
                expressions,
            });
            if entry.group && !entry.children.is_empty() {
                scope.push(
                    entry
                        .id
                        .as_deref()
                        .filter(|id| identifier(id))
                        .unwrap_or("<anonymous>")
                        .into(),
                );
                self.inventory(&entry.children, scope, enabled, out);
                scope.pop();
            }
        }
    }
}

impl ResolvedEntry {
    fn override_fields(&mut self, fields: &mut BTreeMap<String, Node>) -> io::Result<()> {
        self.options.extend(fields.clone());
        if let Some(config) = fields.remove("config") {
            self.config = config;
        }
        if let Some(disabled) = fields.remove("disabled") {
            if !matches!(disabled, Node::Null | Node::Bool(_) | Node::Expression(_)) {
                return Err(invalid(
                    "entry disabled must be a boolean or !!js expression",
                ));
            }
            self.disabled = disabled;
        }
        for (key, target) in [
            ("group", &mut self.group),
            ("pluginRequired", &mut self.required),
        ] {
            if let Some(value) = fields.remove(key) {
                *target = match value {
                    Node::Bool(value) => value,
                    Node::Null => false,
                    _ => return Err(invalid(format!("entry {key} must be a boolean"))),
                };
            }
        }
        for (key, target) in [
            ("inject", &mut self.inject),
            ("isolate", &mut self.isolate),
            ("intercept", &mut self.intercept),
        ] {
            if let Some(value) = fields.remove(key) {
                validate_metadata(key, &value)?;
                *target = value;
            }
        }
        self.metadata.append(fields);
        Ok(())
    }
}

fn validate_metadata(key: &str, value: &Node) -> io::Result<()> {
    let valid = match (key, value) {
        (_, Node::Null) => true,
        ("inject", Node::List(names)) => names.iter().all(|name| matches!(name, Node::Text(_))),
        ("inject" | "intercept", Node::Map(_)) => true,
        ("isolate", Node::Map(labels)) => labels
            .values()
            .all(|label| matches!(label, Node::Bool(true) | Node::Text(_))),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(invalid(format!("invalid entry {key} metadata")))
    }
}

fn collect_expressions(node: &Node, field: &str, out: &mut Vec<Expression>) {
    match node {
        Node::Expression(value) => out.push(Expression {
            field: field.into(),
            translation: expression_kind(value.trim()),
        }),
        Node::Map(fields) => {
            for (key, value) in fields {
                // An arbitrary map key may contain a path or a user-provided value.
                let key = if identifier(key) { key } else { "<key>" };
                collect_expressions(value, &format!("{field}.{key}"), out);
            }
        }
        Node::List(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_expressions(item, &format!("{field}[{index}]"), out);
            }
        }
        _ => {}
    }
}

fn expression_kind(value: &str) -> &'static str {
    if value == "process.cwd()" {
        "working-directory"
    } else if value
        .strip_prefix("hydraHomePath(")
        .and_then(|value| value.strip_suffix(')'))
        .and_then(quoted)
        .is_some_and(identifier)
    {
        "hydra-home-path"
    } else if value
        .strip_prefix("process.platform ")
        .and_then(|value| {
            value
                .strip_prefix("=== ")
                .or_else(|| value.strip_prefix("!== "))
        })
        .and_then(quoted)
        .is_some_and(identifier)
    {
        "platform-predicate"
    } else if value
        .strip_prefix("process.env.")
        .is_some_and(env_expression)
    {
        "environment-reference"
    } else {
        "manual-conversion"
    }
}

fn env_expression(value: &str) -> bool {
    let (key, tail) = value.split_once(' ').unwrap_or((value, ""));
    if key.is_empty()
        || !key
            .bytes()
            .all(|part| part.is_ascii_alphanumeric() || part == b'_')
    {
        return false;
    }
    tail.is_empty()
        || ["=== ", "!== ", "?? ", "|| "]
            .iter()
            .find_map(|prefix| tail.strip_prefix(prefix))
            .is_some_and(|value| value == "undefined" || quoted(value).is_some())
}

fn quoted(value: &str) -> Option<&str> {
    let quote = value.chars().next().filter(|ch| matches!(ch, '\'' | '"'))?;
    value
        .strip_prefix(quote)?
        .strip_suffix(quote)
        .filter(|value| !value.contains([quote, '\\', '\n']))
}

fn entry_id(values: &mut BTreeMap<String, Node>, key: &str) -> io::Result<Option<String>> {
    match values.remove(key) {
        Some(Node::Text(value)) if !value.is_empty() => Ok(Some(value)),
        Some(Node::Null) | None => Ok(None),
        _ => Err(invalid(format!("entry {key} must be a non-empty string"))),
    }
}

fn profile_name(name: &str) -> io::Result<()> {
    if !identifier(name)
        || !Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || name.eq_ignore_ascii_case("node_modules")
    {
        return Err(invalid("invalid profile name"));
    }
    Ok(())
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch))
}

fn package_name(value: &str) -> bool {
    if let Some(value) = value.strip_prefix('@') {
        return value
            .split_once('/')
            .is_some_and(|(scope, name)| identifier(scope) && identifier(name));
    }
    identifier(value)
}

fn package_reference(value: &str) -> bool {
    if let Some(value) = value.strip_prefix("cordis:") {
        return identifier(value);
    }
    let scopes = usize::from(value.starts_with('@'));
    let mut segments = value.trim_start_matches('@').split('/');
    let valid = segments
        .by_ref()
        .take(scopes + 1)
        .filter(|part| identifier(part))
        .count()
        == scopes + 1;
    valid && segments.all(identifier) && value.len() <= 256
}

fn open_dir(root: &Dir, path: &Path) -> io::Result<Option<Dir>> {
    match root.open_dir(path) {
        Ok(dir) => Ok(Some(dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(invalid("cannot open bundle directory")),
    }
}

fn read(root: &Dir, path: &Path) -> io::Result<String> {
    optional(root, path)?.ok_or_else(|| invalid("required migration input is missing"))
}

fn optional(root: &Dir, path: &Path) -> io::Result<Option<String>> {
    match root.open(path) {
        Ok(file) => bounded(file).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(invalid("cannot open migration input")),
    }
}

fn bounded(file: impl Read) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.take(MAX_INPUT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(invalid("migration input exceeds the size limit"));
    }
    let content = String::from_utf8(bytes).map_err(|_| invalid("migration input must be UTF-8"))?;
    Ok(content
        .strip_prefix('\u{feff}')
        .map(str::to_owned)
        .unwrap_or(content))
}

fn json<T: serde::de::DeserializeOwned>(content: &str, source: &str) -> io::Result<T> {
    serde_json::from_str(content)
        .map_err(|error| invalid(format!("invalid {source} JSON at line {}", error.line())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_consumer_inventory_does_not_promote_unimplemented_modules() {
        let graph = from_entries(
            "web",
            "fixture",
            "- {id: versions, name: '@hydraharness/harness-tool-session-version'}\n- {id: knowledge, name: '@hydraharness/harness-obsidian-knowledge'}\n- {id: media, name: '@hydraharness/harness-tool-media'}\n- {id: unknown, name: '@fixture/unimplemented'}\n",
        )
        .unwrap();
        let mut inventory = Vec::new();
        graph.inventory(&graph.roots, &mut Vec::new(), "enabled", &mut inventory);
        assert_eq!(inventory.len(), 4);
        for plugin in &inventory[..3] {
            assert_eq!(plugin.migration, "native-preview");
        }
        assert_eq!(inventory[3].migration, "port-required");
    }

    fn root<'a>(graph: &'a ResolvedGraph, id: &str) -> &'a ResolvedEntry {
        graph
            .roots
            .iter()
            .map(|&key| &graph.entries[key])
            .find(|entry| entry.id.as_deref() == Some(id))
            .unwrap()
    }

    #[test]
    fn resolves_complete_configs_and_preserves_metadata_and_private_expressions() {
        let graph = from_patches("web", &[("bundle", r#"
- insert:
  - id: service
    name: '@fixture/service'
    inject: [settings, credentials]
    isolate: {settings: true, credentials: shared}
    intercept: {settings: {max: 3}}
    customMetadata: {private: !!js process.env.private_marker}
    config: {removed: 1, retained: 2}
"#), ("overlay", "- id: service\n  config: {timeoutMs: 45000, ratio: 1.25, secret: !!js process.env.secret_marker}\n")]).unwrap();
        assert!(graph.findings.is_empty());
        let service = root(&graph, "service");
        assert_eq!(service.key, 0);
        assert_eq!(service.source, "bundle");
        assert_eq!(service.row, 1);
        assert_eq!(service.updates[0].source, "overlay");
        assert_eq!(service.updates[0].row, 1);
        let Node::Map(config) = &service.config else {
            panic!("missing configuration")
        };
        assert!(!config.contains_key("removed") && !config.contains_key("retained"));
        assert!(matches!(
            config.get("timeoutMs"),
            Some(Node::Integer(45000))
        ));
        assert!(matches!(config.get("ratio"), Some(Node::Real(value)) if value == "1.25"));
        assert!(
            matches!(config.get("secret"), Some(Node::Expression(value)) if value == "process.env.secret_marker")
        );
        assert!(matches!(&service.inject, Node::List(names) if names.len() == 2));
        assert!(
            matches!(&service.isolate, Node::Map(labels) if matches!(labels.get("settings"), Some(Node::Bool(true))) && matches!(labels.get("credentials"), Some(Node::Text(label)) if label == "shared"))
        );
        assert!(matches!(&service.intercept, Node::Map(values) if values.contains_key("settings")));
        assert!(service.metadata.contains_key("customMetadata"));
        let mut inventory = Vec::new();
        graph.inventory(&graph.roots, &mut Vec::new(), "enabled", &mut inventory);
        let rendered = serde_json::to_string(&inventory).unwrap();
        assert!(!rendered.contains("secret_marker") && !rendered.contains("private_marker"));
    }

    #[test]
    fn reindexes_replaced_children_for_the_next_layer_and_retires_removed_targets() {
        let graph = from_patches("web", &[("bundle", "- insert:\n  - id: group\n    group: true\n    config:\n      - {id: old, name: '@fixture/old'}\n"),
            ("replace", "- id: group\n  config:\n    - {id: fresh, name: '@fixture/fresh', config: {count: 1}}\n- id: fresh\n  disabled: true\n"),
            ("next", "- id: fresh\n  config: {count: 2}\n- id: old\n  disabled: true\n")]).unwrap();
        let group = root(&graph, "group");
        assert_eq!(group.children.len(), 1);
        let fresh = &graph.entries[group.children[0]];
        assert_eq!(fresh.id.as_deref(), Some("fresh"));
        assert!(matches!(fresh.disabled, Node::Null));
        assert!(
            matches!(&fresh.config, Node::Map(values) if matches!(values.get("count"), Some(Node::Integer(2))))
        );
        assert_eq!(graph.findings.len(), 2);
        assert_eq!(graph.findings[0].source, "replace");
        assert_eq!(graph.findings[0].id.as_deref(), Some("fresh"));
        assert_eq!(graph.findings[1].source, "next");
        assert_eq!(graph.findings[1].id.as_deref(), Some("old"));
    }

    #[test]
    fn an_inserted_child_is_immediately_patchable_and_updates_keep_its_identity() {
        let graph = from_patches("headless", &[("bundle", "- insert:\n  - {id: group, group: true, config: []}\n- id: group\n  insert:\n    - {id: nested, name: '@fixture/nested', inject: {clock: {optional: true}}}\n- id: nested\n  disabled: true\n"),
            ("overlay", "- id: group\n  isolate: {clock: true}\n- id: nested\n  disabled: false\n")]).unwrap();
        assert!(graph.findings.is_empty());
        let group = root(&graph, "group");
        let nested = &graph.entries[group.children[0]];
        assert_eq!(nested.key, 1);
        assert_eq!(nested.id.as_deref(), Some("nested"));
        assert!(matches!(nested.disabled, Node::Bool(false)));
        assert_eq!(nested.updates.len(), 2);
        assert!(matches!(&nested.inject, Node::Map(services) if services.contains_key("clock")));
    }

    #[test]
    fn malformed_loader_metadata_errors_do_not_disclose_values() {
        for metadata in [
            "inject: [private_marker, 42]",
            "isolate: {private_marker: false}",
            "intercept: private_marker",
        ] {
            let input = format!(
                "- insert:\n  - id: service\n    name: '@fixture/service'\n    {metadata}\n"
            );
            let error = match from_patches("web", &[("fixture", &input)]) {
                Ok(_) => panic!("invalid metadata accepted"),
                Err(error) => error,
            };
            assert!(!error.to_string().contains("private_marker"));
        }
    }

    #[test]
    fn group_options_retain_child_edits_when_grouping_changes() {
        let graph = from_patches("web", &[("bundle", "- insert:\n  - id: group\n    group: true\n    config:\n      - {id: child, name: '@fixture/child', config: {count: 1}}\n- id: child\n  config: {count: 2}\n- id: group\n  group: false\n"),
            ("overlay", "- id: group\n  group: true\n")]).unwrap();
        assert!(graph.findings.is_empty());
        let group = root(&graph, "group");
        let child = &graph.entries[group.children[0]];
        assert!(
            matches!(&child.config, Node::Map(values) if matches!(values.get("count"), Some(Node::Integer(2))))
        );
        let Node::List(children) = &group.config else {
            panic!("group configuration missing")
        };
        assert!(
            matches!(&children[0], Node::Map(values) if matches!(values.get("config"), Some(Node::Map(config)) if matches!(config.get("count"), Some(Node::Integer(2)))))
        );
    }

    #[test]
    fn composition_depth_is_bounded_across_individually_shallow_layers() {
        let mut graph = Graph::default();
        graph
            .apply(
                "bundle",
                "- insert:\n  - {id: root, group: true, config: []}\n",
            )
            .unwrap();
        let mut parent = "root".to_owned();
        for depth in 0..super::super::migration_yaml::MAX_DEPTH {
            let child = format!("nested-{depth}");
            graph.apply("overlay", &format!("- id: {parent}\n  insert:\n    - {{id: {child}, group: true, config: []}}\n")).unwrap();
            parent = child;
        }
        let error = graph
            .apply(
                "overlay",
                &format!(
                    "- id: {parent}\n  insert:\n    - {{id: excess, group: true, config: []}}\n"
                ),
            )
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "resolved composition nesting limit exceeded"
        );
    }
}
