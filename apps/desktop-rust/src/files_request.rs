//! Files requests shared by the native Desktop and the confined Linux worker.
use crate::files::WorkspaceFiles;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{io, path::PathBuf};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    File,
    Directory,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Request {
    Root {},
    List { path: PathBuf },
    Search { query: String },
    Read { path: PathBuf },
    Create { parent_path: PathBuf, name: String, entry_kind: EntryKind },
    Rename { path: PathBuf, new_name: String },
    Move { path: PathBuf, destination_directory: PathBuf },
    Delete { path: PathBuf },
    Save { path: PathBuf, content: String, expected_version: String },
    Format { path: PathBuf, content: String },
    OpenSystem { path: PathBuf },
    Reveal { path: PathBuf },
}

impl Request {
    #[cfg(any(feature = "desktop", feature = "files-worker-client"))]
    pub fn mutates(&self) -> bool {
        matches!(self, Self::Create { .. } | Self::Rename { .. } | Self::Move { .. } | Self::Delete { .. } | Self::Save { .. })
    }

    pub fn execute(self, files: &WorkspaceFiles) -> io::Result<Value> {
        let result = match self {
            Self::Root {} => serde_json::to_value(&files.root),
            Self::List { path } => serde_json::to_value(files.list(&path)?),
            Self::Search { query } => serde_json::to_value(files.search(&query)?),
            Self::Read { path } => serde_json::to_value(files.read(&path)?),
            Self::Create { parent_path, name, entry_kind } =>
                serde_json::to_value(files.create(&parent_path, &name, matches!(entry_kind, EntryKind::Directory))?),
            Self::Rename { path, new_name } => serde_json::to_value(files.rename(&path, &new_name)?),
            Self::Move { path, destination_directory } => serde_json::to_value(files.move_entry(&path, &destination_directory)?),
            Self::Delete { path } => {
                files.delete(&path)?;
                Ok(json!({ "path": path }))
            }
            Self::Save { path, content, expected_version } => serde_json::to_value(files.save(&path, &content, &expected_version)?),
            Self::Format { path, .. } | Self::OpenSystem { path } | Self::Reveal { path } => {
                files.check_system_path(&path)?;
                return Err(io::Error::other("This Files action requires the Desktop"));
            }
        };
        result.map_err(io::Error::other)
    }
}
