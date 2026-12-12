//! Compatible on-disk review records and hash-guarded undo for native mutations.

use cap_std::fs::Dir;
use hydra_desktop_rust::files::{FileSnapshot, WorkspaceFiles, MAX_TEXT_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};
use std::{
    collections::HashSet,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

use super::{documents, fs_tools, session_log::Store, workspace};

const META: &str = "meta.json";
const BEFORE: &str = "before";
const LOCK_WAIT: Duration = Duration::from_secs(2);
const MAX_RESTORE_BYTES: usize = 16 * 1024 * 1024;
const MAX_DIFF_SIDE: usize = 512 * 1024;
const MAX_DIFF_LINES: usize = 4_000;
const MAX_DIFF_CELLS: usize = 2_000_000;
const MAX_PREVIEW_BYTES: usize = 80 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Owner<'a> {
    pub session: &'a str,
    pub call: &'a str,
    pub root: &'a str,
    pub seq: u64,
    pub turn_seq: u64,
    pub step_seq: u64,
    pub time: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    version: u8,
    id: Uuid,
    session_id: String,
    call_id: String,
    root_call_id: String,
    tool_name: String,
    seq: u64,
    turn_seq: Option<u64>,
    step_seq: Option<u64>,
    parent_session_id: Option<String>,
    agent_preset: Option<String>,
    created_at: u64,
    workspace: String,
    path: String,
    operation: Operation,
    status: Status,
    state: State,
    before_hash: Option<String>,
    after_hash: Option<String>,
    reversible: bool,
    #[serde(flatten)]
    preview: Preview,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Operation {
    Edit,
    Write,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Write => "write",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Added,
    Modified,
    Deleted,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum State {
    Pending,
    Active,
    Kept,
    Undoing,
    RolledBack,
}

#[derive(Default, Deserialize, Serialize)]
struct Preview {
    binary: bool,
    truncated: bool,
    additions: usize,
    deletions: usize,
    hunks: Vec<Hunk>,
}

#[derive(Deserialize, Serialize)]
struct Hunk {
    header: String,
    lines: Vec<String>,
}

/// Snapshot the exact version before publication and record the version actually written.
pub(super) fn record(
    profile: &Path,
    workspace: &WorkspaceFiles,
    path: &Path,
    owner: Owner<'_>,
    operation: Operation,
    version: Option<&str>,
    mutate: impl FnOnce() -> io::Result<String>,
) -> io::Result<String> {
    let before = workspace.snapshot(path, MAX_TEXT_BYTES)?;
    if before.as_ref().map(|file| file.version.as_str()) != version {
        return Err(io::Error::other("file changed before review capture"));
    }
    let evidence = WorkspaceFiles::open(workspace::canonical_directory(profile)?.into())?;
    let folder = session_directory(&evidence, owner.session, true)?;
    let id = Uuid::new_v4();
    let relative = format!("{folder}/{id}");
    let dir = evidence.open_private_directory(&evidence.root.join(&relative), true)?;
    let _lock = documents::lock(&dir, META, LOCK_WAIT)?;
    if let Some(before) = &before {
        documents::publish(&dir, BEFORE, &before.bytes)?;
    }
    let mut change = Change {
        version: 1,
        id,
        session_id: owner.session.into(),
        call_id: owner.call.into(),
        root_call_id: owner.root.into(),
        tool_name: operation.name().into(),
        seq: owner.seq,
        turn_seq: Some(owner.turn_seq),
        step_seq: Some(owner.step_seq),
        parent_session_id: None,
        agent_preset: None,
        created_at: owner.time,
        workspace: workspace.root.to_str().ok_or_else(invalid_review)?.into(),
        path: fs_tools::display_path(workspace, path),
        operation,
        status: if before.is_some() {
            Status::Modified
        } else {
            Status::Added
        },
        state: State::Pending,
        before_hash: snapshot_hash(before.as_ref()),
        after_hash: None,
        reversible: false,
        preview: Preview {
            truncated: true,
            ..Preview::default()
        },
    };
    if !valid_path(&change.path) {
        return Err(invalid_review());
    }
    save(&dir, &change)?;
    let written = match mutate() {
        Ok(written) => written,
        Err(error) => {
            // Preserve evidence when the operation might have reached publication.
            if let Ok(current) = workspace.snapshot(path, MAX_TEXT_BYTES) {
                if snapshot_hash(current.as_ref()) == change.before_hash {
                    dir.remove_file(META)?;
                    if before.is_some() {
                        dir.remove_file(BEFORE)?;
                    }
                    drop(_lock);
                    drop(dir);
                    evidence
                        .open_private_directory(&evidence.root.join(folder), false)?
                        .remove_dir(id.to_string())?;
                }
            }
            return Err(error);
        }
    };
    let after = workspace
        .snapshot(path, MAX_TEXT_BYTES)?
        .filter(|file| file.version == written)
        .ok_or_else(|| io::Error::other("file changed before review evidence settled"))?;
    change.preview = preview(
        before.as_ref().map_or(&[], |file| &file.bytes),
        &after.bytes,
    );
    change.after_hash = Some(hash(&after.bytes));
    change.state = State::Active;
    change.reversible = true;
    save(&dir, &change)?;
    Ok(written)
}

pub(super) fn list(profile: &Path, session: &str, children: bool) -> io::Result<Value> {
    let evidence = WorkspaceFiles::open(workspace::canonical_directory(profile)?.into())?;
    let mut owners = HashSet::from([session.to_owned()]);
    if children {
        let sessions = Store::open(profile)?.artifacts(None)?;
        loop {
            let descendants: Vec<_> = sessions
                .iter()
                .filter(|artifact| {
                    let header = &artifact.header;
                    header.origin.as_deref() == Some("subagent")
                        && !owners.contains(&header.id)
                        && header
                            .parent_session
                            .as_ref()
                            .is_some_and(|parent| owners.contains(parent))
                })
                .map(|artifact| artifact.header.id.clone())
                .collect();
            if descendants.is_empty() {
                break;
            }
            owners.extend(descendants);
        }
    }
    let mut changes = Vec::new();
    for owner in owners {
        let folder = evidence
            .root
            .join(session_directory(&evidence, &owner, false)?);
        let dir = match evidence.open_private_directory(&folder, false) {
            Ok(dir) => dir,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in dir.entries()? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().and_then(parse_id) else {
                continue;
            };
            let dir = match evidence.open_private_directory(&folder.join(id.to_string()), false) {
                Ok(dir) => dir,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if let Some(change) = load(&dir, &owner, id)? {
                changes.push(change);
            }
        }
    }
    changes.sort_by_key(|change| (change.created_at, change.seq, change.id));
    Ok(json!({"changes":changes}))
}

pub(super) fn act(profile: &Path, session: &str, id: Uuid, undo: bool) -> io::Result<Value> {
    let evidence = WorkspaceFiles::open(workspace::canonical_directory(profile)?.into())?;
    let folder = evidence
        .root
        .join(session_directory(&evidence, session, false)?)
        .join(id.to_string());
    let dir = evidence.open_private_directory(&folder, false)?;
    let _lock = documents::lock(&dir, META, LOCK_WAIT)?;
    let mut change = load(&dir, session, id)?.ok_or_else(invalid_review)?;
    let result = match change.state {
        State::RolledBack => "alreadyRolledBack",
        State::Pending | State::Undoing => "unavailable",
        State::Active | State::Kept => {
            let store = Store::open(profile)?;
            let artifact = store
                .artifacts(Some(session))?
                .pop()
                .ok_or_else(invalid_review)?;
            let cwd = artifact.header.cwd.as_deref().ok_or_else(invalid_review)?;
            if change.workspace != cwd || !fs_tools::accessible_root(profile, Path::new(cwd))? {
                return Err(invalid_review());
            }
            if undo {
                let log = store.read_owned(&artifact)?;
                let policy = super::policy::Policy::fold(
                    &log.events,
                    super::policy::Preset::composition_default(),
                );
                undo_change(
                    &evidence,
                    &folder,
                    &dir,
                    &mut change,
                    policy.may_write_workspace(),
                )?
            } else {
                change.state = State::Kept;
                save(&dir, &change)?;
                "kept"
            }
        }
    };
    Ok(json!({"status":result,"change":change}))
}

fn undo_change(
    evidence: &WorkspaceFiles,
    folder: &Path,
    dir: &Dir,
    change: &mut Change,
    permitted: bool,
) -> io::Result<&'static str> {
    if !change.reversible || !permitted {
        return Ok("unavailable");
    }
    let workspace = WorkspaceFiles::open(PathBuf::from(&change.workspace))?;
    let path = workspace.root.join(&change.path);
    let current = workspace.snapshot(&path, MAX_RESTORE_BYTES)?;
    if snapshot_hash(current.as_ref()) != change.after_hash {
        return Ok("conflict");
    }
    let before = if let Some(expected) = &change.before_hash {
        let snapshot = evidence
            .snapshot(&folder.join(BEFORE), MAX_RESTORE_BYTES)?
            .ok_or_else(|| io::Error::other("review snapshot is missing"))?;
        if hash(&snapshot.bytes) != *expected {
            return Err(io::Error::other("review snapshot is corrupt"));
        }
        Some(snapshot.bytes)
    } else {
        None
    };
    change.state = State::Undoing;
    save(dir, change)?;
    workspace.restore(
        &path,
        current.as_ref().map(|file| file.version.as_str()),
        before.as_deref(),
    )?;
    change.state = State::RolledBack;
    save(dir, change)?;
    Ok("rolledBack")
}

fn save(dir: &Dir, change: &Change) -> io::Result<()> {
    documents::publish(dir, META, &serde_json::to_vec(change)?)
}

fn load(dir: &Dir, session: &str, id: Uuid) -> io::Result<Option<Change>> {
    let raw = documents::read(dir, META, false)?;
    if raw.is_empty()
        && dir
            .symlink_metadata(META)
            .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let change: Change = serde_json::from_str(&raw)?;
    if change.version != 1
        || change.id != id
        || change.session_id != session
        || !valid_path(&change.path)
    {
        return Err(invalid_review());
    }
    Ok(Some(change))
}

fn session_directory(evidence: &WorkspaceFiles, session: &str, create: bool) -> io::Result<String> {
    let path = format!("review-changes/{}", hash(session.as_bytes()));
    if create {
        evidence.open_private_directory(&evidence.root.join("review-changes"), true)?;
        evidence.open_private_directory(&evidence.root.join(&path), true)?;
    }
    Ok(path)
}

pub(super) fn parse_id(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| id.to_string() == value)
}

fn valid_path(path: &str) -> bool {
    path.split('/').all(|part| {
        !part.is_empty() && part != "." && part != ".." && !part.contains(['\\', ':', '\0'])
    })
}

fn invalid_review() -> io::Error {
    documents::invalid("invalid review record or workspace")
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn snapshot_hash(snapshot: Option<&FileSnapshot>) -> Option<String> {
    snapshot.map(|file| hash(&file.bytes))
}

fn preview(before: &[u8], after: &[u8]) -> Preview {
    let truncated = || Preview {
        truncated: true,
        ..Preview::default()
    };
    if before.len().max(after.len()) > MAX_DIFF_SIDE {
        return truncated();
    }
    let utf8 = |bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .ok()
            .filter(|text| !text.contains('\0'))
            .map(|text| text.replace("\r\n", "\n"))
    };
    let (Some(before), Some(after)) = (utf8(before), utf8(after)) else {
        return Preview {
            binary: true,
            ..Preview::default()
        };
    };
    let (old, new) = (before.lines().count(), after.lines().count());
    if old.max(new) > MAX_DIFF_LINES || (old + 1) * (new + 1) > MAX_DIFF_CELLS {
        return truncated();
    }
    let diff = TextDiff::from_lines(&before, &after);
    let mut result = Preview::default();
    for line in diff.iter_all_changes() {
        match line.tag() {
            ChangeTag::Insert => result.additions += 1,
            ChangeTag::Delete => result.deletions += 1,
            ChangeTag::Equal => {}
        }
    }
    let mut bytes = 0;
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        let rendered = hunk.to_string();
        bytes += rendered.len();
        if bytes > MAX_PREVIEW_BYTES {
            result.truncated = true;
            result.hunks.clear();
            break;
        }
        let (header, lines) = rendered.split_once('\n').expect("diff hunk has a header");
        result.hunks.push(Hunk {
            header: header.into(),
            lines: lines.lines().map(str::to_owned).collect(),
        });
    }
    result
}
