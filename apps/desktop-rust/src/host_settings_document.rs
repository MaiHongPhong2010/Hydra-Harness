//! Materialize only the settings document addressed by a registered identity.

use hydra_desktop_rust::files::WorkspaceFiles;
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use super::{
    documents, profile, workspace,
    workspace_config::{Layer, Target},
};

pub(super) fn prepare(profile: &Path, target: &Target) -> io::Result<Option<PathBuf>> {
    let root = if let Some(id) = &target.workspace_id {
        let registry = workspace::Owned::open(profile)?;
        let Some(workspace) = registry.select(id) else {
            return Ok(None);
        };
        PathBuf::from(workspace.path())
    } else {
        profile.to_path_buf()
    };
    let files = WorkspaceFiles::open(root)?;
    let (directory, path, name) = if target.workspace_id.is_some() {
        let layer = target.layer.unwrap_or(Layer::Local);
        (
            files.open_private_directory(&files.root.join(".hydra"), true)?,
            layer.path(&files),
            layer.file(),
        )
    } else {
        (
            files.open_private_directory(&files.root, false)?,
            files.root.join(profile::FILE),
            profile::FILE,
        )
    };
    let _lock = documents::lock(&directory, name, Duration::from_secs(2))?;
    if files.snapshot(&path, 1024 * 1024)?.is_none() {
        files.create_text(&path, "")?;
    }
    Ok(Some(path))
}
