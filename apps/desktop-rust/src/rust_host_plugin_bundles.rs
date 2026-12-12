//! Install immutable native bundles and publish their profile registry atomically.

use cap_std::fs::{Dir, OpenOptions};
use clap::{builder::PathBufValueParser, Arg, Command};
use hydra_desktop_rust::files::WorkspaceFiles;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs::File,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use super::{creation_bundle_stage, documents, external, wasm};

pub(super) const FILE: &str = "native-plugin-bundles.json";
pub(super) const LOCK_FILE: &str = "native-plugin-bundles.json.lock";
const CACHE: &str = "plugins/data/bundles";
const LEASES: &str = "plugins/data/bundle-leases";
const MAX_CREATION_BUNDLES: usize = 32;
const CREATION_PACKAGE_SCOPE: &str = "@dsh-local/";

pub(super) fn management_lock(files: &WorkspaceFiles) -> io::Result<File> {
    super::profile_format::guard_plugin_management(&files.root)?;
    let directory = files.open_private_directory(&files.root, false)?;
    let path = files.root.join(LOCK_FILE);
    let missing = match files.check_empty_file(&path) {
        Ok(()) => false,
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    if missing {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match directory.open_with(LOCK_FILE, &options) {
            Ok(file) => drop(file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    files.check_empty_file(&path)?;
    let file = directory
        .open_with(LOCK_FILE, OpenOptions::new().read(true).write(true))?
        .into_std();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(error) if Instant::now() >= deadline => {
                return Err(io::Error::other(format!(
                    "native plugin management lock is unavailable: {error}"
                )))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

pub(super) fn run(args: Vec<OsString>) -> io::Result<ExitCode> {
    if args.first().is_some_and(|argument| argument == "external") {
        return super::external_policy::run(args);
    }
    let fingerprint = || {
        Arg::new("bundle-sha256")
            .long("bundle-sha256")
            .required(true)
    };
    let directory = || {
        Arg::new("directory")
            .required(true)
            .value_parser(PathBufValueParser::new())
    };
    let reserved_package = || {
        Arg::new("reserved-package")
            .long("reserved-package")
            .required(true)
    };
    let command = Command::new("hydra plugins")
        .about("Manage native Host plugin settings")
        .no_binary_name(true)
        .subcommand_required(true)
        .subcommand(super::external_policy::external_command())
        .subcommand(
            Command::new("inspect")
                .about("Validate a local native bundle and show its complete fingerprint")
                .arg(directory()),
        )
        .subcommand(
            Command::new("inspect-creation")
                .about("Verify a locally built Creator bundle and show its fingerprint")
                .arg(directory())
                .arg(reserved_package()),
        )
        .subcommand(
            Command::new("stage-creation")
                .about("Retain a reviewed Creator bundle in the private candidate cache")
                .arg(directory())
                .arg(reserved_package())
                .arg(fingerprint()),
        )
        .subcommands(
            [
                (
                    "install-creation",
                    "Select a retained Creator package in the profile",
                ),
                (
                    "undo-creation",
                    "Withdraw a Creator package and retain its files",
                ),
                (
                    "restore-creation",
                    "Select the checked revision of a withdrawn Creator package",
                ),
            ]
            .map(|(name, description)| {
                Command::new(name)
                    .about(description)
                    .arg(reserved_package())
                    .arg(fingerprint())
            }),
        )
        .subcommand(Command::new("list").about("List installed native bundles"))
        .subcommand(
            Command::new("install")
                .about("Stage a checked native bundle and activate its registry entry")
                .arg(directory())
                .arg(fingerprint())
                .arg(Arg::new("replace-sha256").long("replace-sha256")),
        )
        .subcommands(["remove", "enable", "disable"].map(|name| {
            Command::new(name)
                .about("Change an installed bundle at its current fingerprint")
                .arg(Arg::new("id").required(true))
                .arg(fingerprint())
        }))
        .subcommand(
            Command::new("prune")
                .about("Remove unused native bundle caches while retaining leased bundles"),
        );
    let matches = match command.try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) => {
            let failed = error.use_stderr();
            error.print()?;
            return Ok(if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            });
        }
    };
    let (operation, options) = matches
        .subcommand()
        .expect("native plugin operation is required");
    let source = || -> io::Result<PathBuf> {
        let path = options
            .get_one::<PathBuf>("directory")
            .expect("source directory is required");
        Ok(if path.is_absolute() {
            path.clone()
        } else {
            env::current_dir()?.join(path)
        })
    };
    let reserved = || {
        options
            .get_one::<String>("reserved-package")
            .expect("reserved Creator package name")
    };
    let result = if operation == "inspect" {
        inspect(&source()?)?
    } else if operation == "inspect-creation" {
        creation_bundle_stage::inspect(&source()?, reserved())?
    } else {
        let profile = super::cli::profile()?
            .ok_or_else(|| invalid("plugin management requires an absolute HYDRA_HOME"))?;
        match operation {
            "list" => list(&profile)?,
            "stage-creation" => creation_bundle_stage::stage(
                &profile,
                &source()?,
                reserved(),
                options
                    .get_one::<String>("bundle-sha256")
                    .expect("reviewed Creator fingerprint"),
            )?,
            "install-creation" | "undo-creation" | "restore-creation" => select_creation(
                &profile,
                reserved(),
                options
                    .get_one::<String>("bundle-sha256")
                    .expect("reviewed Creator fingerprint"),
                match operation {
                    "install-creation" => CreationChange::Install,
                    "undo-creation" => CreationChange::Undo,
                    _ => CreationChange::Restore,
                },
            )?,
            "install" => install(
                &profile,
                &source()?,
                options
                    .get_one::<String>("bundle-sha256")
                    .expect("reviewed fingerprint"),
                options
                    .get_one::<String>("replace-sha256")
                    .map(String::as_str),
            )?,
            "remove" | "enable" | "disable" => change(
                &profile,
                options.get_one::<String>("id").expect("plugin ID"),
                options
                    .get_one::<String>("bundle-sha256")
                    .expect("installed fingerprint"),
                match operation {
                    "enable" => Some(true),
                    "disable" => Some(false),
                    _ => None,
                },
            )?,
            "prune" => prune(&profile)?,
            _ => return Err(invalid("unsupported native plugin operation")),
        }
    };
    let mut out = io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, &result)?;
    writeln!(out)?;
    Ok(ExitCode::SUCCESS)
}

pub(super) fn entries(
    files: &WorkspaceFiles,
    path: &Path,
    limit: usize,
) -> io::Result<Vec<(PathBuf, bool)>> {
    let directory = files.open_private_directory(path, false)?;
    let mut entries = Vec::new();
    for entry in directory.entries()? {
        let entry = entry?;
        if entries.len() == limit {
            return Err(invalid("native bundle has too many entries"));
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("native bundle path is not UTF-8"))?;
        let kind = entry.file_type()?;
        if kind.is_symlink() || !(kind.is_dir() || kind.is_file()) {
            return Err(invalid("native bundle contains a link or special file"));
        }
        entries.push((path.join(name), kind.is_dir()));
    }
    entries.sort_by(|(left, ld), (right, rd)| {
        rd.cmp(ld).then_with(|| {
            let left = left.file_name().unwrap().to_str().unwrap();
            let right = right.file_name().unwrap().to_str().unwrap();
            left.to_lowercase()
                .cmp(&right.to_lowercase())
                .then_with(|| left.cmp(right))
        })
    });
    Ok(entries)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Mcp,
    Wasm,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Metadata {
    pub id: String,
    pub version: Version,
    pub api_version: String,
    pub runtime: String,
    #[serde(default)]
    pub enabled: bool,
    pub artifact: String,
    pub sha256: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Record {
    pub runtime: Kind,
    pub bundle_sha256: String,
    pub enabled: bool,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreationRecord {
    bundle_sha256: String,
    version: String,
    installed: bool,
}

impl CreationRecord {
    fn view(&self, name: &str) -> Value {
        json!({
            "name":name,
            "bundleSha256":self.bundle_sha256,
            "version":self.version,
            "installed":self.installed,
            "application":"not-applied",
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Registry {
    version: u32,
    cache_limit_mb: usize,
    plugins: BTreeMap<String, Record>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    creation_bundles: BTreeMap<String, CreationRecord>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Installation {
    pub profile: PathBuf,
    pub id: String,
    pub runtime: Kind,
    pub revision: String,
}

impl Installation {
    pub fn directory(&self) -> PathBuf {
        self.profile.join(CACHE).join(&self.revision).join(&self.id)
    }

    pub fn lease_path(&self) -> PathBuf {
        lease_path(&self.profile, &self.revision)
    }

    pub fn current(&self) -> bool {
        Registry::read(&self.profile).is_ok_and(|registry| {
            registry.plugins.get(&self.id).is_some_and(|record| {
                record.enabled
                    && record.runtime == self.runtime
                    && record.bundle_sha256 == self.revision
            })
        })
    }
}

impl Registry {
    fn read(profile: &Path) -> io::Result<Self> {
        let files = WorkspaceFiles::open(profile.to_owned())?;
        let Some(record) = files.snapshot(&profile.join(FILE), 64 * 1024)? else {
            return Ok(Self {
                version: 1,
                cache_limit_mb: 512,
                plugins: BTreeMap::new(),
                creation_bundles: BTreeMap::new(),
            });
        };
        let saved: Self = serde_json::from_slice(&record.bytes)
            .map_err(|_| invalid("invalid native bundle registry"))?;
        if saved.version != 1
            || !(128..=4096).contains(&saved.cache_limit_mb)
            || saved.plugins.len() > 32
            || saved.creation_bundles.len() > MAX_CREATION_BUNDLES
            || saved.creation_bundles.iter().any(|(name, record)| {
                !valid_creation_name(name)
                    || !valid_creation_version(&record.version)
                    || !valid_digest(&record.bundle_sha256)
            })
            || saved
                .plugins
                .iter()
                .any(|(id, record)| !valid_id(id) || !valid_digest(&record.bundle_sha256))
            || saved.plugins.keys().enumerate().any(|(index, id)| {
                saved
                    .plugins
                    .keys()
                    .skip(index + 1)
                    .any(|other| id.eq_ignore_ascii_case(other))
            })
        {
            return Err(invalid("unsupported native bundle registry"));
        }
        Ok(saved)
    }

    fn publish(&self, directory: &Dir) -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        if bytes.len() > 64 * 1024 {
            return Err(invalid("native bundle registry is too large"));
        }
        documents::publish(directory, FILE, &bytes)
    }
}

pub(super) fn installed(profile: &Path, runtime: Kind) -> io::Result<Vec<Installation>> {
    Ok(Registry::read(profile)?
        .plugins
        .into_iter()
        .filter_map(|(id, record)| {
            (record.enabled && record.runtime == runtime).then_some(Installation {
                profile: profile.to_owned(),
                id,
                runtime: record.runtime,
                revision: record.bundle_sha256,
            })
        })
        .collect())
}

pub(super) fn check_installation(installation: &Installation) -> io::Result<()> {
    let root = installation.directory();
    let metadata = metadata(&root)?;
    if metadata.id != installation.id
        || kind(&metadata)? != installation.runtime
        || external::tree_digest(&root)? != installation.revision
    {
        return Err(invalid(
            "installed native bundle differs from its registry revision",
        ));
    }
    Ok(())
}

pub(super) fn lease(path: &Path, shared: bool) -> io::Result<File> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("invalid bundle lease path"))?;
    if !path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".lease"))
        .is_some_and(valid_digest)
    {
        return Err(invalid("invalid bundle lease path"));
    }
    let files = WorkspaceFiles::open(parent.to_owned())?;
    files.check_empty_file(path)?;
    let directory = files.open_private_directory(parent, false)?;
    let file = directory
        .open_with(
            path.file_name().unwrap(),
            OpenOptions::new().read(true).write(true),
        )?
        .into_std();
    let result = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    result.map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "native bundle is in use"))?;
    Ok(file)
}

fn metadata(root: &Path) -> io::Result<Metadata> {
    #[derive(Deserialize)]
    struct Header {
        plugin: Metadata,
    }
    let files = WorkspaceFiles::open(root.to_owned())?;
    let record = files
        .snapshot(&root.join("plugin.toml"), 64 * 1024)?
        .ok_or_else(|| invalid("native plugin manifest is missing"))?;
    let header: Header =
        toml::from_str(std::str::from_utf8(&record.bytes).map_err(io::Error::other)?)
            .map_err(|_| invalid("invalid native plugin manifest"))?;
    if !valid_id(&header.plugin.id) {
        return Err(invalid("invalid native plugin ID"));
    }
    if header.plugin.version.to_string().len() > 128 {
        return Err(invalid("native plugin version is too long"));
    }
    Ok(header.plugin)
}

fn kind(metadata: &Metadata) -> io::Result<Kind> {
    match metadata.runtime.as_str() {
        "mcp" => Ok(Kind::Mcp),
        "wasm" => Ok(Kind::Wasm),
        _ => Err(invalid("unsupported native plugin runtime")),
    }
}

pub(super) fn inspect(source: &Path) -> io::Result<Value> {
    bundle_bytes(source)?;
    let metadata = metadata(source)?;
    match kind(&metadata)? {
        Kind::Mcp => external::validate_bundle(source)?,
        Kind::Wasm => wasm::validate_bundle(source)?,
    }
    Ok(
        json!({"id":metadata.id,"version":metadata.version.to_string(),"runtime":metadata.runtime,
        "bundleSha256":external::tree_digest(source)?}),
    )
}

pub(super) fn list(profile: &Path) -> io::Result<Value> {
    super::profile_format::guard_plugin_management(profile)?;
    let registry = Registry::read(profile)?;
    let entries: Vec<_> = registry
        .plugins
        .into_iter()
        .map(|(id, record)| {
            json!({"id":id,"runtime":record.runtime,
        "bundleSha256":record.bundle_sha256,"enabled":record.enabled})
        })
        .collect();
    let creations: Vec<_> = registry
        .creation_bundles
        .iter()
        .map(|(name, record)| record.view(name))
        .collect();
    Ok(
        json!({"entries":entries,"cacheLimitMb":registry.cache_limit_mb,"creationBundles":creations}),
    )
}

fn valid_creation_name(name: &str) -> bool {
    let Some(local) = name.strip_prefix(CREATION_PACKAGE_SCOPE) else {
        return false;
    };
    name.len() <= 214
        && local
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && local.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
        })
}

fn valid_creation_version(version: &str) -> bool {
    !version.is_empty() && version.len() <= 128 && !version.chars().any(char::is_control)
}

#[derive(Clone, Copy)]
pub(super) enum CreationChange {
    Install,
    Undo,
    Restore,
}

/// Select or withdraw one Creator revision. Undo keeps its reservation and retained files.
/// Install and Restore verify the complete retained tree before changing the profile.
pub(super) fn select_creation(
    profile: &Path,
    name: &str,
    expected: &str,
    operation: CreationChange,
) -> io::Result<Value> {
    if !valid_creation_name(name) || !valid_digest(expected) {
        return Err(invalid("invalid Creator package identity or fingerprint"));
    }
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let _lock = management_lock(&files)?;
    let mut registry = Registry::read(profile)?;
    let previous = registry.creation_bundles.get(name);
    if previous.is_some_and(|record| record.bundle_sha256 != expected) {
        return Err(invalid(
            "Creator package name belongs to another reviewed revision",
        ));
    }
    let next = match operation {
        CreationChange::Undo => {
            let mut record = previous
                .cloned()
                .ok_or_else(|| invalid("Creator package is absent from the profile"))?;
            record.installed = false;
            record
        }
        CreationChange::Install | CreationChange::Restore => {
            match operation {
                CreationChange::Install if previous.is_some_and(|record| !record.installed) => {
                    return Err(invalid("restore the removed Creator package explicitly"))
                }
                CreationChange::Restore if previous.is_none() => {
                    return Err(invalid("Creator package is absent from the profile"))
                }
                _ => {}
            }
            if previous.is_none() && registry.creation_bundles.len() == MAX_CREATION_BUNDLES {
                return Err(invalid("Creator package profile limit is 32"));
            }
            let artifact = creation_bundle_stage::read_candidate(&files, name, expected)?;
            if !valid_creation_version(&artifact.version) {
                return Err(invalid("invalid Creator package version"));
            }
            CreationRecord {
                bundle_sha256: artifact.digest,
                version: artifact.version,
                installed: true,
            }
        }
    };
    let changed = previous != Some(&next);
    let mut result = next.view(name);
    result["changed"] = changed.into();
    if changed {
        registry.creation_bundles.insert(name.into(), next);
        registry.publish(&files.open_private_directory(profile, false)?)?;
    }
    Ok(result)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id != "."
        && id != ".."
        && Path::new(id)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(super) fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn cache_limit_bytes(profile: &Path) -> io::Result<u64> {
    Ok(Registry::read(profile)?.cache_limit_mb as u64 * 1024 * 1024)
}

/// Read the profile's current Creator selections, keyed by package name.
pub(super) fn selected_creations(profile: &Path) -> io::Result<BTreeMap<String, String>> {
    Ok(Registry::read(profile)?
        .creation_bundles
        .into_iter()
        .filter(|(_, record)| record.installed)
        .map(|(name, record)| (name, record.bundle_sha256))
        .collect())
}

pub(super) fn install(
    profile: &Path,
    source: &Path,
    expected: &str,
    replaced: Option<&str>,
) -> io::Result<Value> {
    if !valid_digest(expected) || replaced.is_some_and(|value| !valid_digest(value)) {
        return Err(invalid("invalid native bundle SHA-256"));
    }
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let directory = files.open_private_directory(profile, false)?;
    let _lock = management_lock(&files)?;
    let mut registry = Registry::read(profile)?;
    let description = inspect(source)?;
    if description["bundleSha256"] != expected {
        return Err(invalid("source bundle differs from the reviewed SHA-256"));
    }
    let id = description["id"].as_str().expect("inspected ID");
    let runtime = kind(&metadata(source)?)?;
    if registry
        .plugins
        .keys()
        .any(|other| other != id && other.eq_ignore_ascii_case(id))
    {
        return Err(invalid(
            "native plugin ID differs only by case from an installed plugin",
        ));
    }
    match (registry.plugins.get(id), replaced) {
        (None, None) => {}
        (Some(current), Some(expected))
            if current.bundle_sha256 == expected && current.runtime == runtime => {}
        _ => {
            return Err(invalid(
                "installed bundle changed; supply its current replacement SHA-256",
            ))
        }
    }
    if !registry.plugins.contains_key(id) && registry.plugins.len() == 32 {
        return Err(invalid("native bundle limit is 32"));
    }
    if !registry.plugins.contains_key(id) {
        match runtime {
            Kind::Mcp => {
                if external::scan(profile)?
                    .iter()
                    .any(|server| server.name() == format!("external_{id}"))
                {
                    return Err(invalid(
                        "plugin ID is already supplied by an authored external bundle",
                    ));
                }
            }
            Kind::Wasm => {
                match files.open_private_directory(&profile.join("plugins").join(id), false) {
                    Ok(_) => {
                        return Err(invalid(
                            "plugin ID is already supplied by an authored WASM directory",
                        ))
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    ensure_cache(&files)?;
    let cache = profile.join(CACHE);
    let total = cache_bytes(&files, &cache)?;
    let target = cache.join(expected);
    let exists = match files.open_private_directory(&target, false) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if !exists {
        let size = bundle_bytes(source)? + serde_json::to_vec(&description)?.len();
        if total
            .checked_add(size)
            .is_none_or(|bytes| bytes > registry.cache_limit_mb * 1024 * 1024)
        {
            return Err(invalid(
                "native bundle cache budget exceeded; prune unused bundles or adjust cacheLimitMb",
            ));
        }
        ensure_lease(&files, expected)?;
        let cache_dir = files.open_private_directory(&cache, false)?;
        let staging = format!("stage-{}", uuid::Uuid::new_v4());
        let staged = cache.join(&staging);
        cache_dir.create_dir(&staging)?;
        let staged_files = WorkspaceFiles::open(staged.clone())?;
        let copied = (|| -> io::Result<()> {
            let root = staged.join(id);
            let parent = staged_files.open_private_directory(&staged, false)?;
            let mut witness = parent.open_with(
                "bundle.json",
                OpenOptions::new().write(true).create_new(true),
            )?;
            witness.write_all(&serde_json::to_vec(&description)?)?;
            witness.sync_all()?;
            drop(witness);
            drop(parent);
            staged_files.open_private_directory(&root, true)?;
            copy_bundle(source, &root)?;
            if inspect(&root)? != description {
                return Err(invalid("source bundle changed during installation"));
            }
            drop(staged_files);
            cache_dir
                .rename(&staging, &cache_dir, expected)
                .map_err(|error| {
                    io::Error::other(format!("publish native bundle revision: {error}"))
                })?;
            #[cfg(unix)]
            cache_dir.try_clone()?.into_std_file().sync_all()?;
            Ok(())
        })();
        if let Err(error) = copied {
            let _ = files.delete(&staged);
            return Err(io::Error::other(format!("stage native bundle: {error}")));
        }
    }
    let installation = Installation {
        profile: profile.to_owned(),
        id: id.into(),
        runtime: runtime.clone(),
        revision: expected.into(),
    };
    check_installation(&installation)?;
    check_cache(&target, &description)?;
    ensure_lease(&files, expected)?;
    registry.plugins.insert(
        id.into(),
        Record {
            runtime,
            bundle_sha256: expected.into(),
            enabled: true,
        },
    );
    registry.publish(&directory)?;
    Ok(json!({"installed":description,"enabled":true}))
}

pub(super) fn change(
    profile: &Path,
    id: &str,
    expected: &str,
    enabled: Option<bool>,
) -> io::Result<Value> {
    if !valid_id(id) || !valid_digest(expected) {
        return Err(invalid("invalid native plugin ID or bundle SHA-256"));
    }
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let directory = files.open_private_directory(profile, false)?;
    let _lock = management_lock(&files)?;
    let mut registry = Registry::read(profile)?;
    let record = registry
        .plugins
        .get_mut(id)
        .filter(|record| record.bundle_sha256 == expected)
        .ok_or_else(|| invalid("installed bundle changed or is not registered"))?;
    if let Some(enabled) = enabled {
        if enabled {
            let installation = Installation {
                profile: profile.to_owned(),
                id: id.into(),
                runtime: record.runtime.clone(),
                revision: record.bundle_sha256.clone(),
            };
            check_installation(&installation)?;
            let description = inspect(&installation.directory())?;
            check_cache(installation.directory().parent().unwrap(), &description)?;
        }
        record.enabled = enabled;
    } else {
        if record.runtime == Kind::Mcp {
            super::external_policy::forget(profile, id)?;
        }
        registry.plugins.remove(id);
    }
    registry.publish(&directory)?;
    Ok(json!({"id":id,"enabled":enabled,"removed":enabled.is_none(),"privateDataRetained":true}))
}

pub(super) fn prune(profile: &Path) -> io::Result<Value> {
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let _lock = management_lock(&files)?;
    let registry = Registry::read(profile)?;
    let cache = profile.join(CACHE);
    let entries = match entries(&files, &cache, 8192) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(json!({"removed":0,"retained":0}))
        }
        Err(error) => return Err(error),
    };
    let mut removed = 0;
    let mut retained = 0;
    for (path, is_directory) in entries {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return Err(invalid("invalid cache entry"));
        };
        let staging = name
            .strip_prefix("stage-")
            .is_some_and(|value| uuid::Uuid::parse_str(value).is_ok());
        if !is_directory
            || !(valid_digest(name) || staging)
            || registry
                .plugins
                .values()
                .any(|record| record.bundle_sha256 == name)
        {
            retained += 1;
            continue;
        }
        let root = WorkspaceFiles::open(path.clone())?;
        let witness = root
            .snapshot(&path.join("bundle.json"), 4096)?
            .ok_or_else(|| invalid("bundle cache ownership record is missing"))?;
        let expected: Value = serde_json::from_slice(&witness.bytes)
            .map_err(|_| invalid("invalid bundle cache ownership record"))?;
        let id = expected["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or_else(|| invalid("invalid cached plugin ID"))?;
        let digest = expected["bundleSha256"]
            .as_str()
            .filter(|digest| valid_digest(digest))
            .ok_or_else(|| invalid("invalid cache revision"))?;
        let lease = match lease(&lease_path(profile, digest), false) {
            Ok(lease) => lease,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                retained += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        if !staging && (expected["bundleSha256"] != name || inspect(&path.join(id))? != expected) {
            return Err(invalid("bundle cache differs from its ownership record"));
        }
        check_cache(&path, &expected)?;
        if staging {
            bundle_bytes(&path.join(id))?;
        }
        drop(root);
        files.delete(&path)?;
        drop(lease);
        removed += 1;
    }
    Ok(json!({"removed":removed,"retained":retained}))
}

fn check_cache(root: &Path, description: &Value) -> io::Result<()> {
    let files = WorkspaceFiles::open(root.to_owned())?;
    let witness = files
        .snapshot(&root.join("bundle.json"), 4096)?
        .ok_or_else(|| invalid("bundle cache ownership record is missing"))?;
    if serde_json::from_slice::<Value>(&witness.bytes)
        .map_err(|_| invalid("invalid cache ownership record"))?
        != *description
    {
        return Err(invalid(
            "bundle cache ownership record does not match its revision",
        ));
    }
    let entries = entries(&files, root, 2)?;
    let id = description["id"]
        .as_str()
        .ok_or_else(|| invalid("cached plugin ID is missing"))?;
    if !valid_id(id)
        || !description["bundleSha256"]
            .as_str()
            .is_some_and(valid_digest)
        || !matches!(description["runtime"].as_str(), Some("mcp" | "wasm"))
        || !description["version"]
            .as_str()
            .is_some_and(|version| version.len() <= 128 && Version::parse(version).is_ok())
        || !description
            .as_object()
            .is_some_and(|object| object.len() == 4)
    {
        return Err(invalid("invalid native cache ownership fields"));
    }
    if entries.len() != 2
        || entries.iter().any(|(path, directory)| {
            let name = path.file_name().unwrap().to_str().unwrap();
            if *directory {
                name != id
            } else {
                name != "bundle.json"
            }
        })
    {
        return Err(invalid("bundle cache contains unexpected entries"));
    }
    Ok(())
}

fn ensure_cache(files: &WorkspaceFiles) -> io::Result<()> {
    for part in ["plugins", "plugins/data", CACHE, LEASES] {
        files.open_private_directory(&files.root.join(part), true)?;
    }
    Ok(())
}

fn lease_path(profile: &Path, digest: &str) -> PathBuf {
    profile.join(LEASES).join(format!("{digest}.lease"))
}

fn ensure_lease(files: &WorkspaceFiles, digest: &str) -> io::Result<()> {
    let path = lease_path(&files.root, digest);
    match files.check_empty_file(&path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let directory = files.open_private_directory(&files.root.join(LEASES), false)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    directory
        .open_with(path.file_name().unwrap(), &options)?
        .sync_all()?;
    Ok(())
}

fn bundle_bytes(root: &Path) -> io::Result<usize> {
    let files = WorkspaceFiles::open(root.to_owned())?;
    let mut pending = vec![(root.to_owned(), 0)];
    let mut total = 0;
    let mut count = 0;
    while let Some((path, depth)) = pending.pop() {
        if depth > 64 {
            return Err(invalid("native bundle is too deep"));
        }
        for (path, directory) in entries(&files, &path, 4096 - count)? {
            count += 1;
            if count > 4096 {
                return Err(invalid("native bundle has too many entries"));
            }
            if directory {
                pending.push((path, depth + 1));
            } else {
                let bytes = files
                    .snapshot(&path, 32 * 1024 * 1024)?
                    .ok_or_else(|| invalid("native bundle changed"))?
                    .bytes
                    .len();
                total += bytes;
                if total > 128 * 1024 * 1024 {
                    return Err(invalid("native bundle is too large"));
                }
            }
        }
    }
    Ok(total)
}

fn cache_bytes(files: &WorkspaceFiles, cache: &Path) -> io::Result<usize> {
    let mut total = 0;
    for (path, directory) in entries(files, cache, 8192)? {
        if !directory {
            return Err(invalid("unexpected file in native bundle cache"));
        }
        let root = WorkspaceFiles::open(path.clone())?;
        for (path, directory) in entries(&root, &path, 4)? {
            if directory {
                total += bundle_bytes(&path)?;
            } else {
                total += root
                    .snapshot(&path, 4096)?
                    .ok_or_else(|| invalid("cache entry changed"))?
                    .bytes
                    .len();
            }
        }
    }
    Ok(total)
}

fn copy_bundle(source: &Path, target: &Path) -> io::Result<()> {
    bundle_bytes(source)?;
    let input = WorkspaceFiles::open(source.to_owned())?;
    let output = WorkspaceFiles::open(target.to_owned())?;
    let mut pending = vec![(source.to_owned(), target.to_owned(), 0)];
    let mut count = 0;
    let mut bytes = 0;
    while let Some((source, target, depth)) = pending.pop() {
        if depth > 64 {
            return Err(invalid("native bundle is too deep"));
        }
        let directory = output.open_private_directory(&target, false)?;
        for (path, is_directory) in entries(&input, &source, 4096 - count)? {
            count += 1;
            let name = path.file_name().expect("bundle entry name");
            let destination = target.join(name);
            if is_directory {
                output.open_private_directory(&destination, true)?;
                pending.push((path, destination, depth + 1));
            } else {
                let snapshot = input
                    .snapshot(&path, 32 * 1024 * 1024)?
                    .ok_or_else(|| invalid("source bundle changed"))?;
                bytes += snapshot.bytes.len();
                if bytes > 128 * 1024 * 1024 {
                    return Err(invalid("source bundle grew beyond its size limit"));
                }
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use cap_std::fs::OpenOptionsExt;
                    options.mode(if snapshot.executable { 0o700 } else { 0o600 });
                }
                let mut file = directory.open_with(name, &options)?;
                file.write_all(&snapshot.bytes)?;
                file.sync_all()?;
            }
        }
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    documents::invalid(message)
}
