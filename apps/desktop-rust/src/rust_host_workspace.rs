//! Read-only projection of the JSON workspace registry for the Rust Host.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, fs, io, path::Path};

#[derive(Deserialize)]
struct Registry {
    unit: Unit,
    global: State,
    tables: Tables,
}

#[derive(Deserialize)]
struct Unit {
    name: String,
    version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    initialized: bool,
    workspace_ids: Vec<String>,
    #[serde(default)]
    archived_session_ids: Vec<String>,
    pending_mutation: Option<Value>,
}

#[derive(Deserialize)]
struct Tables {
    #[serde(default)]
    workspaces: HashMap<String, Record>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Project,
    Task,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<Kind>,
    path: String,
    title: String,
    session_ids: Vec<String>,
    created_at: String,
    updated_at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    workspace_id: String,
    #[serde(flatten)]
    record: Record,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    items: Vec<Item>,
    archived_session_ids: Vec<String>,
}

/// Read an initialized workspace registry in its persisted display order.
pub(super) fn list(profile: &Path) -> io::Result<Value> {
    let bytes = fs::read(profile.join("storages").join("workspace.json"))?;
    let registry: Registry = serde_json::from_slice(&bytes)?;
    if registry.unit.name != "workspace" || registry.unit.version != 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected workspace registry version 2",
        ));
    }
    if !registry.global.initialized || registry.global.pending_mutation.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "workspace registry needs initialization or recovery",
        ));
    }
    let mut records = registry.tables.workspaces;
    let mut items = Vec::with_capacity(registry.global.workspace_ids.len());
    for workspace_id in registry.global.workspace_ids {
        let record = records.remove(&workspace_id).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace order references a missing or repeated record",
            )
        })?;
        items.push(Item {
            workspace_id,
            record,
        });
    }
    if !records.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "workspace records are missing from the display order",
        ));
    }
    Ok(serde_json::to_value(Listing {
        items,
        archived_session_ids: registry.global.archived_session_ids,
    })?)
}
