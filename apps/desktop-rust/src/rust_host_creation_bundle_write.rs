//! Materialize a verified bundle snapshot inside the caller's empty private stage.
//!
//! Only destination capabilities are used. Links are created after regular nodes
//! and retain their relative target text. The caller owns failed-stage cleanup,
//! recapture, verification and promotion; a partial stage is never an installation.

use super::creation_bundle_artifact::{Artifact, Node};
use cap_std::fs::{Dir, DirBuilder, OpenOptions};
use std::io::{self, Write};

#[cfg(unix)]
use cap_std::fs::{DirBuilderExt, OpenOptionsExt, Permissions, PermissionsExt};

/// Write verified nodes exclusively, preserving bytes, executable state and links.
/// The artifact supplies portable relative names and every parent directory node.
pub(super) fn write(root: &Dir, artifact: &Artifact) -> io::Result<()> {
    if root.entries()?.next().transpose()?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "generated bundle stage must be empty",
        ));
    }
    let directory_options = {
        #[cfg(unix)]
        {
            let mut options = DirBuilder::new();
            options.mode(0o700);
            options
        }
        #[cfg(not(unix))]
        {
            DirBuilder::new()
        }
    };
    // Prefix order in the verified BTreeMap places directories before descendants.
    for (name, node) in &artifact.nodes {
        if matches!(node, Node::Directory) {
            root.create_dir_with(name, &directory_options)?;
            #[cfg(unix)]
            root.set_permissions(name, Permissions::from_mode(0o700))?;
        }
    }
    for (name, node) in &artifact.nodes {
        if let Node::File { bytes, executable } = node {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(if *executable { 0o700 } else { 0o600 });
            let mut file = root.open_with(name, &options)?;
            file.write_all(bytes)?;
            #[cfg(unix)]
            file.set_permissions(Permissions::from_mode(if *executable {
                0o700
            } else {
                0o600
            }))?;
            #[cfg(not(unix))]
            let _ = executable;
            file.sync_all()?;
        }
    }
    for (name, node) in &artifact.nodes {
        if let Node::Link { target, directory } = node {
            #[cfg(windows)]
            {
                let target = target.replace('/', "\\");
                if *directory {
                    root.symlink_dir(target, name)?;
                } else {
                    root.symlink_file(target, name)?;
                }
            }
            #[cfg(not(windows))]
            {
                let _ = directory;
                root.symlink_contents(target, name)?;
            }
        }
    }
    #[cfg(unix)]
    {
        for (name, node) in artifact.nodes.iter().rev() {
            if matches!(node, Node::Directory) {
                root.open_dir(name)?.open(".")?.sync_all()?;
            }
        }
        root.open(".")?.sync_all()?;
    }
    Ok(())
}
