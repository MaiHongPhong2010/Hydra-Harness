//! Version 2 workspace registry access for the Rust Host.

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use uuid::Uuid;

const WORKSPACE_FILE: &str = "workspace.json";

#[derive(Deserialize, Serialize)]
struct Registry {
    unit: Unit,
    global: State,
    tables: Tables,
}

#[derive(Deserialize, Serialize)]
struct Unit {
    name: String,
    version: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    initialized: bool,
    workspace_ids: Vec<String>,
    #[serde(default)]
    archived_session_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_mutation: Option<Value>,
}

#[derive(Deserialize, Serialize)]
struct Tables {
    #[serde(default)]
    workspaces: HashMap<String, Record>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Project,
    Task,
}

#[derive(Clone, Deserialize, Serialize)]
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
pub(super) struct Item {
    pub workspace_id: String,
    #[serde(flatten)]
    record: Record,
}

impl Item {
    pub fn path(&self) -> &str {
        &self.record.path
    }
}

impl Record {
    fn retain_known_sessions(&mut self, known: &HashMap<String, String>) {
        self.session_ids.retain(|id| {
            known.get(id).is_some_and(|cwd| {
                *cwd == self.path
                    || canonical_directory(Path::new(cwd)).is_ok_and(|path| path == self.path)
            })
        });
    }
}

#[derive(Deserialize)]
#[serde(tag = "method", content = "payload", rename_all_fields = "camelCase")]
pub(super) enum Mutation {
    #[serde(rename = "workspace.rename")]
    Rename { workspace_id: String, title: String },
    #[serde(rename = "workspace.delete")]
    Remove { workspace_id: String },
    #[serde(rename = "workspace.insertBefore")]
    Move {
        workspace_id: String,
        #[serde(default, deserialize_with = "anchor_id")]
        before_workspace_id: Option<String>,
    },
    #[serde(rename = "workspace.insertSessionBefore")]
    MoveSession {
        workspace_id: String,
        session_id: String,
        #[serde(default, deserialize_with = "anchor_id")]
        before_session_id: Option<String>,
    },
}

impl Mutation {
    pub fn parse(request: &Value) -> Option<Self> {
        let mut mutation: Self = serde_json::from_value(request.clone()).ok()?;
        let workspace = match &mut mutation {
            Self::Rename {
                workspace_id,
                title,
            } => {
                *title = title
                    .trim_matches(|character: char| {
                        character.is_whitespace() || character == '\u{feff}'
                    })
                    .to_owned();
                if title.is_empty() {
                    return None;
                }
                workspace_id
            }
            Self::Remove { workspace_id } | Self::Move { workspace_id, .. } => workspace_id,
            Self::MoveSession {
                workspace_id,
                session_id,
                ..
            } => {
                if session_id.is_empty() {
                    return None;
                }
                workspace_id
            }
        };
        (!workspace.is_empty()).then_some(mutation)
    }

    pub fn reads_session_paths(&self) -> bool {
        matches!(self, Self::Rename { .. } | Self::MoveSession { .. })
    }
}

fn anchor_id<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    let id = String::deserialize(value)?;
    if id.is_empty() {
        return Err(serde::de::Error::custom("anchor ID must be non-empty"));
    }
    Ok(Some(id))
}

pub(super) enum Rejection {
    Missing(String),
    ConflictingName(String),
    Unaccounted {
        workspace_id: String,
        session_id: String,
        before_session_id: Option<String>,
    },
    Storage(io::Error),
}

impl From<io::Error> for Rejection {
    fn from(error: io::Error) -> Self {
        Self::Storage(error)
    }
}

pub(super) enum Change {
    Record { item: Item, changed: bool },
    Order { ids: Vec<String>, changed: bool },
    Removed { workspace_id: String, root: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    items: Vec<Item>,
    archived_session_ids: Vec<String>,
}

/// Read an initialized workspace registry in its persisted display order.
pub(super) fn list(profile: &Path) -> io::Result<Value> {
    let bytes = fs::read(profile.join("storages").join(WORKSPACE_FILE))?;
    let registry = Registry::parse(&bytes)?;
    Ok(serde_json::to_value(registry.listing())?)
}

pub(super) struct Owned {
    directory: Dir,
    registry: Registry,
}

impl Owned {
    /// Open the registry under the writable profile's exclusive Host lock.
    pub fn open(profile: &Path) -> io::Result<Self> {
        let profile = Dir::open_ambient_dir(profile, ambient_authority())?;
        let registry = match profile.read(Path::new("storages").join(WORKSPACE_FILE)) {
            Ok(bytes) => Registry::parse(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Registry::empty(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            directory: profile,
            registry,
        })
    }

    pub fn select(&self, id: &str) -> Option<Item> {
        self.registry
            .tables
            .workspaces
            .get(id)
            .map(|record| item(id, record))
    }

    /// Resolve the registered root that owns the session's recorded working directory.
    pub fn session_root(&self, session_id: &str, cwd: &str) -> Option<&str> {
        self.registry
            .tables
            .workspaces
            .values()
            .find(|record| {
                record.path == cwd && record.session_ids.iter().any(|member| member == session_id)
            })
            .map(|record| record.path.as_str())
    }

    pub fn has_root(&self, root: &str) -> bool {
        self.registry
            .tables
            .workspaces
            .values()
            .any(|record| record.path == root)
    }

    pub fn orders(&self) -> &[String] {
        &self.registry.global.workspace_ids
    }

    pub fn archived_sessions(&self) -> &[String] {
        &self.registry.global.archived_session_ids
    }

    pub fn archive(
        &mut self,
        session_id: &str,
        archive: bool,
        exists: impl FnOnce() -> io::Result<bool>,
    ) -> io::Result<Option<(Vec<String>, bool)>> {
        let archived = &mut self.registry.global.archived_session_ids;
        let previous = archived.iter().position(|id| id == session_id);
        match (archive, previous) {
            (true, None) => {
                if !exists()? {
                    return Ok(None);
                }
                archived.push(session_id.into());
            }
            (false, Some(index)) => {
                archived.remove(index);
            }
            _ => return Ok(Some((archived.clone(), false))),
        }
        let ids = archived.clone();
        self.publish()?;
        Ok(Some((ids, true)))
    }

    pub fn list_visible(self, known: &HashMap<String, String>) -> io::Result<Value> {
        let mut list = self.registry.listing();
        for item in &mut list.items {
            item.record.retain_known_sessions(known);
        }
        Ok(serde_json::to_value(list)?)
    }

    pub fn modify(
        &mut self,
        mutation: Mutation,
        session_paths: impl FnOnce() -> io::Result<HashMap<String, String>>,
    ) -> Result<Change, Rejection> {
        let workspaces = &mut self.registry.tables.workspaces;
        let order = &mut self.registry.global.workspace_ids;
        let change = match mutation {
            Mutation::Rename {
                workspace_id,
                title,
            } => {
                let current = workspaces
                    .get(&workspace_id)
                    .ok_or_else(|| Rejection::Missing(workspace_id.clone()))?;
                let mut updated = current.clone();
                let changed = updated.title != title;
                if changed {
                    if workspaces.values().any(|other| other.title == title) {
                        return Err(Rejection::ConflictingName(title));
                    }
                    updated.title = title;
                    updated.updated_at = timestamp()?;
                }
                updated.retain_known_sessions(&session_paths()?);
                let item = item(&workspace_id, &updated);
                if changed {
                    workspaces.insert(workspace_id, updated);
                }
                Change::Record { item, changed }
            }
            Mutation::Remove { workspace_id } => {
                let record = workspaces
                    .remove(&workspace_id)
                    .ok_or_else(|| Rejection::Missing(workspace_id.clone()))?;
                order.retain(|id| id != &workspace_id);
                Change::Removed {
                    workspace_id,
                    root: record.path,
                }
            }
            Mutation::Move {
                workspace_id,
                before_workspace_id,
            } => {
                let changed = move_before(order, &workspace_id, before_workspace_id.as_deref())
                    .map_err(|missing| Rejection::Missing(missing.into()))?;
                Change::Order {
                    ids: order.clone(),
                    changed,
                }
            }
            Mutation::MoveSession {
                workspace_id,
                session_id,
                before_session_id,
            } => {
                let record = workspaces
                    .get_mut(&workspace_id)
                    .ok_or_else(|| Rejection::Missing(workspace_id.clone()))?;
                let mut updated = record.clone();
                let moved = match move_before(
                    &mut updated.session_ids,
                    &session_id,
                    before_session_id.as_deref(),
                ) {
                    Ok(moved) => moved,
                    Err(_) => {
                        return Err(Rejection::Unaccounted {
                            workspace_id,
                            session_id,
                            before_session_id,
                        })
                    }
                };
                updated.retain_known_sessions(&session_paths()?);
                let changed = moved || updated.session_ids != record.session_ids;
                if changed {
                    updated.updated_at = timestamp()?;
                    *record = updated.clone();
                }
                Change::Record {
                    item: item(&workspace_id, &updated),
                    changed,
                }
            }
        };
        if !matches!(
            change,
            Change::Record { changed: false, .. } | Change::Order { changed: false, .. }
        ) {
            self.publish()?;
        }
        Ok(change)
    }

    pub fn create(&mut self, path: String) -> io::Result<(Item, bool)> {
        if let Some((id, record)) = self
            .registry
            .tables
            .workspaces
            .iter()
            .find(|(_, row)| row.path == path)
        {
            return Ok((item(id, record), false));
        }
        let title = Path::new(&path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&path)
            .to_owned();
        self.insert(path, title, Kind::Project, Vec::new())
            .map(|item| (item, true))
    }

    pub fn create_task(&mut self, profile: &Path, session_id: &str) -> io::Result<Item> {
        let relative = PathBuf::from("tasks").join(format!("chat-{}", Uuid::new_v4().simple()));
        self.directory.create_dir_all("tasks")?;
        self.directory.create_dir(&relative)?;
        let path = canonical_directory(&profile.join(relative))?;
        self.insert(
            path,
            "Standalone chat".into(),
            Kind::Task,
            vec![session_id.into()],
        )
    }

    fn insert(
        &mut self,
        path: String,
        title: String,
        kind: Kind,
        session_ids: Vec<String>,
    ) -> io::Result<Item> {
        let id = Uuid::new_v4().to_string();
        let now = timestamp()?;
        let record = Record {
            kind: Some(kind),
            path,
            title,
            session_ids,
            created_at: now.clone(),
            updated_at: now,
        };
        let result = item(&id, &record);
        self.registry.global.workspace_ids.insert(0, id.clone());
        self.registry.tables.workspaces.insert(id, record);
        self.publish()?;
        Ok(result)
    }

    pub fn attach(
        &mut self,
        workspace_id: &str,
        session_id: &str,
        cwd: &str,
    ) -> io::Result<Option<Item>> {
        let workspaces = &mut self.registry.tables.workspaces;
        if workspaces.iter().any(|(id, record)| {
            id != workspace_id && record.session_ids.iter().any(|id| id == session_id)
        }) {
            return Err(io::Error::other(
                "session is already owned by another workspace",
            ));
        }
        let record = workspaces
            .get_mut(workspace_id)
            .ok_or_else(|| io::Error::other("workspace does not exist"))?;
        if canonical_directory(Path::new(cwd))? != record.path {
            return Err(io::Error::other("session cwd does not match its workspace"));
        }
        if record.session_ids.iter().any(|id| id == session_id) {
            return Ok(None);
        }
        record.session_ids.insert(0, session_id.into());
        record.updated_at = timestamp()?;
        let result = item(workspace_id, record);
        self.publish()?;
        Ok(Some(result))
    }

    /// Remove every membership and archive entry after the session log is deleted.
    pub fn remove_session(
        &mut self,
        session_id: &str,
    ) -> io::Result<(Vec<Item>, Option<Vec<String>>)> {
        let mut changed = Vec::new();
        for (id, record) in &mut self.registry.tables.workspaces {
            let previous = record.session_ids.len();
            record.session_ids.retain(|id| id != session_id);
            if record.session_ids.len() != previous {
                record.updated_at = timestamp()?;
                changed.push(item(id, record));
            }
        }
        let archived = &mut self.registry.global.archived_session_ids;
        let before = archived.len();
        archived.retain(|id| id != session_id);
        let archived = (before != archived.len()).then(|| archived.clone());
        if !changed.is_empty() || archived.is_some() {
            self.publish()?;
        }
        Ok((changed, archived))
    }

    fn publish(&self) -> io::Result<()> {
        self.directory.create_dir_all("storages")?;
        let dir = self.directory.open_dir("storages")?;
        let filename = format!(".workspace-{}.tmp", Uuid::new_v4().simple());
        let mut temporary =
            dir.open_with(&filename, OpenOptions::new().write(true).create_new(true))?;
        let result = (|| {
            serde_json::to_writer(&mut temporary, &self.registry)?;
            temporary.write_all(b"\n")?;
            temporary.sync_all()?;
            drop(temporary);
            dir.rename(&filename, &dir, WORKSPACE_FILE)?;
            #[cfg(unix)]
            dir.open(".")?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            // The private temp path may have been consumed by the rename already.
            let _ = dir.remove_file(&filename);
        }
        result
    }
}

impl Registry {
    fn empty() -> Self {
        Self {
            unit: Unit {
                name: "workspace".into(),
                version: 2,
            },
            global: State {
                initialized: true,
                workspace_ids: Vec::new(),
                archived_session_ids: Vec::new(),
                pending_mutation: None,
            },
            tables: Tables {
                workspaces: HashMap::new(),
            },
        }
    }

    fn parse(bytes: &[u8]) -> io::Result<Self> {
        let registry: Self = serde_json::from_slice(bytes)?;
        registry.validate()?;
        Ok(registry)
    }

    fn validate(&self) -> io::Result<()> {
        if self.unit.name != "workspace" || self.unit.version != 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected workspace registry version 2",
            ));
        }
        if !self.global.initialized || self.global.pending_mutation.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace registry needs initialization or recovery",
            ));
        }
        let mut ids = std::collections::HashSet::new();
        if self.global.workspace_ids.len() != self.tables.workspaces.len()
            || self
                .global
                .workspace_ids
                .iter()
                .any(|id| !ids.insert(id) || !self.tables.workspaces.contains_key(id))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace order does not match the registered workspaces",
            ));
        }
        Ok(())
    }

    fn listing(mut self) -> Listing {
        let items = self
            .global
            .workspace_ids
            .into_iter()
            .map(|workspace_id| {
                let record = self
                    .tables
                    .workspaces
                    .remove(&workspace_id)
                    .expect("validated workspace order");
                Item {
                    workspace_id,
                    record,
                }
            })
            .collect();
        Listing {
            items,
            archived_session_ids: self.global.archived_session_ids,
        }
    }
}

fn item(id: &str, record: &Record) -> Item {
    Item {
        workspace_id: id.into(),
        record: record.clone(),
    }
}

fn move_before<'a>(
    ids: &mut Vec<String>,
    id: &'a str,
    anchor: Option<&'a str>,
) -> Result<bool, &'a str> {
    let from = ids.iter().position(|entry| entry == id).ok_or(id)?;
    let anchor = match anchor {
        Some(before) => ids.iter().position(|entry| entry == before).ok_or(before)?,
        None => ids.len(),
    };
    let to = anchor - usize::from(anchor > from);
    if from == to {
        return Ok(false);
    }
    let entry = ids.remove(from);
    ids.insert(to, entry);
    Ok(true)
}

fn timestamp() -> io::Result<String> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(io::Error::other)
}

pub(super) fn canonical_directory(path: &Path) -> io::Result<String> {
    let path = path.canonicalize()?;
    if !path.metadata()?.is_dir() {
        return Err(io::Error::other("workspace is not a directory"));
    }
    session_path(&path)
}

/// Encode a verified directory path in the form used by Session records.
pub(super) fn session_path(path: &Path) -> io::Result<String> {
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("workspace path is not UTF-8"))?;
    #[cfg(windows)]
    {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{unc}"));
        }
        if let Some(drive) = path
            .strip_prefix(r"\\?\")
            .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        {
            return Ok(drive.to_owned());
        }
    }
    Ok(path.to_owned())
}

#[cfg(all(test, unix))]
#[test]
fn archive_publishes_to_the_open_profile_after_its_path_is_replaced() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let original = root.path().join("profile");
    let moved = root.path().join("moved");
    fs::create_dir(&original)?;
    let mut workspace = Owned::open(&original)?;
    fs::rename(&original, &moved)?;
    fs::create_dir(&original)?;

    let change = workspace.archive("session", true, || Ok(true))?;
    assert_eq!(change, Some((vec!["session".to_owned()], true)));
    assert_eq!(Owned::open(&moved)?.archived_sessions(), &["session"]);
    assert!(!original.join("storages").try_exists()?);
    Ok(())
}
