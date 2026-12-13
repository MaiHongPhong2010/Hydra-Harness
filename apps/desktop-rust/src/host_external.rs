//! Manifest admission for managed, OS-confined stdio MCP bundles.

use super::{
    external_policy::Policies,
    mcp,
    plugin_bundles::{self, Kind, Metadata},
    sandbox,
};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Component, Path},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    plugin: Metadata,
    capabilities: Capabilities,
    permissions: Permissions,
    limits: Limits,
    #[serde(default)]
    args: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capabilities {
    tools: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    filesystem: String,
    network: Vec<String>,
    credentials: Vec<String>,
    process: bool,
    #[serde(default)]
    windows_capabilities: Vec<sandbox::WindowsCapability>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    memory_mb: usize,
    timeout_ms: u64,
}

pub(super) fn scan(profile: &Path) -> io::Result<Vec<mcp::Server>> {
    let policies = Policies::read(profile)?;
    let root = profile.join("plugins/external");
    let mut locations = match WorkspaceFiles::open(root) {
        Ok(files) => files
            .list(&files.root)?
            .into_iter()
            .filter(|entry| entry.directory)
            .map(|entry| (entry.path, None))
            .collect::<Vec<_>>(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    locations.extend(
        plugin_bundles::installed(profile, Kind::Mcp)?
            .into_iter()
            .map(|installation| (installation.directory(), Some(installation))),
    );
    if locations.len() > 32 {
        return Err(invalid("too many external plugin bundles"));
    }
    let mut servers = Vec::new();
    let mut names = std::collections::HashSet::new();
    for (root, installation) in locations {
        let Some((manifest, digest)) = read_bundle(&root, installation.is_some())? else {
            continue;
        };
        let plugin = manifest.plugin;
        if !names.insert(plugin.id.clone())
            || installation
                .as_ref()
                .is_some_and(|source| source.id != plugin.id || source.revision != digest)
        {
            return Err(invalid(
                "external plugin has a duplicate ID or an unexpected installed revision",
            ));
        }
        let identity = format!("{}@{}", plugin.id, plugin.version);
        let data_key = hex(&Sha256::digest(plugin.id.as_bytes()));
        let data = profile.join("plugins/data/external").join(data_key);
        let profile_files = WorkspaceFiles::open(profile.to_owned())?;
        for directory in [
            profile.join("plugins/data"),
            profile.join("plugins/data/external"),
            data.clone(),
        ] {
            profile_files.open_private_directory(&directory, true)?;
        }
        let spec = sandbox::Spec {
            identity: identity.clone(),
            directory: root,
            data,
            artifact: plugin.artifact,
            bundle_sha256: digest.clone(),
            args: manifest.args,
            memory_mb: manifest.limits.memory_mb,
            windows_capabilities: manifest.permissions.windows_capabilities,
            bundle_lease: installation.map(|source| source.lease_path()),
        };
        servers.push(mcp::external(
            format!("external_{}", plugin.id),
            identity,
            digest.clone(),
            spec,
            manifest.limits.timeout_ms,
            policies.for_bundle(&plugin.id, &digest),
        ));
    }
    Ok(servers)
}

pub(super) fn validate_bundle(root: &Path) -> io::Result<()> {
    read_bundle(root, true)?;
    Ok(())
}

fn read_bundle(root: &Path, active: bool) -> io::Result<Option<(Manifest, String)>> {
    let bundle = WorkspaceFiles::open(root.to_owned())?;
    let document = bundle
        .snapshot(&root.join("plugin.toml"), 64 * 1024)?
        .ok_or_else(|| invalid("external plugin manifest is missing"))?;
    let manifest: Manifest =
        toml::from_str(std::str::from_utf8(&document.bytes).map_err(io::Error::other)?)
            .map_err(|_| invalid("invalid external plugin manifest"))?;
    if !active && !manifest.plugin.enabled {
        return Ok(None);
    }
    let plugin = &manifest.plugin;
    if !cfg!(windows)
        || plugin.runtime != "mcp"
        || plugin.api_version != "1"
        || plugin.id.len() > 22
        || !mcp::valid_name(&plugin.id)
        || !manifest.capabilities.tools
        || manifest.permissions.filesystem != "private"
        || !manifest.permissions.network.is_empty()
        || !manifest.permissions.credentials.is_empty()
        || manifest.permissions.process
        || manifest.permissions.windows_capabilities.len() > 1
        || !(16..=1024).contains(&manifest.limits.memory_mb)
        || !(100..=120_000).contains(&manifest.limits.timeout_ms)
        || manifest.args.len() > 64
        || manifest
            .args
            .iter()
            .any(|arg| arg.contains('\0') || arg.len() > 4096)
        || !relative(&plugin.artifact)
    {
        return Err(invalid("external plugin requirements cannot be confined"));
    }
    let artifact = bundle
        .snapshot(&root.join(&plugin.artifact), 32 * 1024 * 1024)?
        .ok_or_else(|| invalid("external plugin executable is missing"))?;
    if hex(&Sha256::digest(&artifact.bytes)) != plugin.sha256 {
        return Err(invalid("external plugin executable digest does not match"));
    }
    Ok(Some((manifest, tree_digest(root)?)))
}

pub(super) fn tree_digest(root: &Path) -> io::Result<String> {
    let files = WorkspaceFiles::open(root.to_owned())?;
    let mut paths = vec![root.to_owned()];
    let mut bytes = 0_usize;
    let mut count = 0;
    let mut digest = Sha256::new();
    while let Some(directory) = paths.pop() {
        for (path, is_directory) in plugin_bundles::entries(&files, &directory, 4096 - count)? {
            count += 1;
            if count > 4096 {
                return Err(invalid("external plugin bundle has too many entries"));
            }
            let name = path
                .strip_prefix(root)
                .map_err(io::Error::other)?
                .to_str()
                .ok_or_else(|| invalid("external plugin path is not UTF-8"))?
                .replace('\\', "/");
            digest.update(if is_directory { b"d" } else { b"f" });
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name.as_bytes());
            if is_directory {
                paths.push(path);
            } else {
                let snapshot = files
                    .snapshot(&path, 32 * 1024 * 1024)?
                    .ok_or_else(|| invalid("external plugin bundle changed"))?;
                bytes += snapshot.bytes.len();
                if bytes > 128 * 1024 * 1024 {
                    return Err(invalid("external plugin bundle is too large"));
                }
                digest.update((snapshot.bytes.len() as u64).to_le_bytes());
                digest.update(&snapshot.bytes);
            }
        }
    }
    Ok(hex(&digest.finalize()))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn relative(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
