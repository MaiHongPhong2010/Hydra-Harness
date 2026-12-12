//! Retain a reviewed Creator package under its content fingerprint.

use super::{
    creation_bundle_artifact::{capture, open_directory, Artifact, Node, MAX_DEPTH, MAX_ENTRIES},
    creation_bundle_entries::EntryKind,
    creation_bundle_write, plugin_bundles,
};
use cap_std::fs::Dir;
use hydra_desktop_rust::files::WorkspaceFiles;
use serde_json::{json, Value};
use std::{ffi::OsStr, io, path::Path};

const CACHE: &str = "plugins/data/creation-candidates";
const MAX_CANDIDATES: usize = 32;

/// Return the reserved package identity, resolved entries and exact source digest.
pub(super) fn inspect(source: &Path, reserved: &str) -> io::Result<Value> {
    Ok(description(&source_artifact(source, reserved)?))
}

/// Read a retained candidate without changing the profile or acquiring its writer lock.
/// The expected fingerprint is validated before it is used as a directory name.
pub(super) fn read_candidate(
    files: &WorkspaceFiles,
    reserved: &str,
    expected: &str,
) -> io::Result<Artifact> {
    if !plugin_bundles::valid_digest(expected) {
        return Err(invalid("invalid Creator bundle SHA-256"));
    }
    let cache = files.open_private_directory(&files.root.join(CACHE), false)?;
    let directory = open_directory(&cache, OsStr::new(expected))?;
    verified_artifact(&directory, reserved, expected)
}

/// Revalidate the reviewed bytes and retain them in the owner profile.
/// The receipt points to an unpublished candidate and can be reused for the same digest.
pub(super) fn stage(
    profile: &Path,
    source: &Path,
    reserved: &str,
    expected: &str,
) -> io::Result<Value> {
    if !plugin_bundles::valid_digest(expected) {
        return Err(invalid("invalid Creator bundle SHA-256"));
    }
    let artifact = source_artifact(source, reserved)?;
    check_digest(&artifact, expected)?;
    let details = description(&artifact);
    let cache_path = format!("{CACHE}/{expected}");
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let _lock = plugin_bundles::management_lock(&files)?;
    for part in ["plugins", "plugins/data"] {
        files.open_private_directory(&profile.join(part), true)?;
    }
    let cache = files.open_private_directory(&profile.join(CACHE), true)?;
    match open_directory(&cache, OsStr::new(expected)) {
        Ok(existing) => {
            drop(artifact);
            drop(verified_artifact(&existing, reserved, expected)?);
            return Ok(json!({"artifact":details,"reused":true,"cachePath":cache_path}));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let total = artifact
        .nodes
        .values()
        .map(|node| match node {
            Node::File { bytes, .. } => bytes.len() as u64,
            Node::Link { target, .. } => target.len() as u64,
            Node::Directory => 0,
        })
        .sum::<u64>();
    let available = plugin_bundles::cache_limit_bytes(profile)?
        .checked_sub(total)
        .ok_or_else(cache_budget)?;
    check_cache(&cache, available)?;
    let temporary = cap_tempfile::TempDir::new_in(&cache)?;
    temporary.create_dir("bundle")?;
    {
        let target = open_directory(&temporary, OsStr::new("bundle"))?;
        creation_bundle_write::write(&target, &artifact)?;
        drop(artifact);
        check_digest(&capture(&target, reserved)?, expected)?;
    }
    temporary.rename("bundle", &cache, expected)?;
    #[cfg(unix)]
    cache.open(".")?.sync_all()?;
    temporary.close()?;
    Ok(json!({"artifact":details,"reused":false,"cachePath":cache_path}))
}

fn source_artifact(source: &Path, reserved: &str) -> io::Result<Artifact> {
    let files = WorkspaceFiles::open(source.to_owned())?;
    let source = files.open_private_directory(source, false)?;
    capture(&source, reserved)
}

fn verified_artifact(directory: &Dir, reserved: &str, expected: &str) -> io::Result<Artifact> {
    let artifact = capture(directory, reserved)?;
    check_digest(&artifact, expected)?;
    Ok(artifact)
}

fn check_digest(artifact: &Artifact, expected: &str) -> io::Result<()> {
    if artifact.digest != expected {
        return Err(invalid("Creator bundle differs from the reviewed SHA-256"));
    }
    Ok(())
}

fn description(artifact: &Artifact) -> Value {
    let entries = artifact
        .entries
        .iter()
        .map(|entry| {
            let kind = match entry.kind {
                EntryKind::Runtime => "runtime",
                EntryKind::Client => "client",
            };
            let mut result = json!({"kind":kind,"specifier":entry.specifier,"target":entry.target});
            if let Some(row) = &entry.row_id {
                result["rowId"] = json!(row);
            }
            result
        })
        .collect::<Vec<_>>();
    json!({"name":artifact.name,"version":artifact.version,"bundleSha256":artifact.digest,"entries":entries})
}

fn check_cache(cache: &Dir, mut available: u64) -> io::Result<()> {
    let mut entries_left = MAX_CANDIDATES * (MAX_ENTRIES + 1);
    for (index, entry) in cache.entries()?.enumerate() {
        let entry = entry?;
        if index + 1 == MAX_CANDIDATES {
            return Err(invalid("Creator candidate cache has too many revisions"));
        }
        let directory = open_directory(cache, &entry.file_name())?;
        charge_files(&directory, 0, &mut available, &mut entries_left)?;
    }
    Ok(())
}

fn charge_files(
    directory: &Dir,
    depth: usize,
    available: &mut u64,
    entries_left: &mut usize,
) -> io::Result<()> {
    if depth > MAX_DEPTH + 1 {
        return Err(invalid("Creator candidate cache entry is too deep"));
    }
    for entry in directory.entries()? {
        let entry = entry?;
        *entries_left = entries_left
            .checked_sub(1)
            .ok_or_else(|| invalid("Creator candidate cache has too many entries"))?;
        let name = entry.file_name();
        let metadata = directory.symlink_metadata(&name)?;
        let size = if metadata.is_symlink() {
            directory.read_link_contents(&name)?.as_os_str().len() as u64
        } else if metadata.is_file() {
            metadata.len()
        } else if metadata.is_dir() {
            charge_files(
                &open_directory(directory, &name)?,
                depth + 1,
                available,
                entries_left,
            )?;
            0
        } else {
            return Err(invalid("unexpected file type in Creator candidate cache"));
        };
        *available = available.checked_sub(size).ok_or_else(cache_budget)?;
    }
    Ok(())
}

fn cache_budget() -> io::Error {
    invalid("Creator candidate cache budget exceeded")
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
