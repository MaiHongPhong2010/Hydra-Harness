//! Fixed-name personalization files, byte-hash revisions and explicit local memory acceptance.

use super::super::{documents, workspace_config::Layer};
use super::{trim, Config, Error, State, INSTRUCTIONS_FILE, INSTRUCTIONS_MAX_BYTES};
use hydra_desktop_rust::files::WorkspaceFiles;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_DOCUMENT: usize = 32 * 1024;
const MAX_ENTRIES: usize = 100;
const MAX_TEXT_CHARS: usize = 2000;
const MAX_SAFE: u64 = 9_007_199_254_740_991;
const READ_LIMIT: usize = 1_048_576;
const MEMORY_FILE: &str = "memories.json";

pub(crate) struct Target {
    pub workspace_id: Option<String>,
    pub layer: Option<Layer>,
}
impl Target {
    /// Resolve identities through the Host registry; the payload never supplies filesystem paths.
    pub fn parse(payload: &Value) -> Result<Self, Error> {
        let fields = payload
            .as_object()
            .ok_or_else(|| bad("invalid instructions target"))?;
        if fields.keys().any(|key| {
            !["workspaceId", "layer", "content", "expectedRevision"].contains(&key.as_str())
        }) {
            return Err(bad("unknown instructions request field"));
        }
        let workspace_id = match fields.get("workspaceId") {
            Some(Value::String(id)) if !id.is_empty() => Some(id.clone()),
            None => None,
            _ => return Err(bad("invalid workspace ID")),
        };
        let layer = match fields.get("layer") {
            Some(Value::String(value)) if value == "local" => Some(Layer::Local),
            Some(Value::String(value)) if value == "shared" => Some(Layer::Shared),
            None => workspace_id.as_ref().map(|_| Layer::Local),
            _ => return Err(bad("invalid instructions layer")),
        };
        if workspace_id.is_none() && layer.is_some() {
            return Err(bad("a settings layer requires a workspace ID"));
        }
        Ok(Self {
            workspace_id,
            layer,
        })
    }
    fn view(&self, content: String, revision: String) -> Value {
        let mut value = json!({"content":content,"revision":revision});
        if let Some(id) = &self.workspace_id {
            value["workspaceId"] = json!(id);
            value["layer"] = json!(self.layer.unwrap_or_default().name());
        }
        value
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn bad(message: &str) -> Error {
    Error::new("bad-request", message)
}
fn instructions_error() -> Error {
    Error::new(
        "instructions-rejected",
        "Unable to safely access the custom-instructions document.",
    )
}
fn memory_error() -> Error {
    Error::new(
        "internal",
        "Local memory storage is unavailable or contains an invalid document.",
    )
}
fn io_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn instruction_file(
    profile: &Path,
    workspace: Option<&Path>,
    target: &Target,
) -> Result<(WorkspaceFiles, PathBuf), Error> {
    let (root, name) = if let Some(id) = &target.workspace_id {
        let root = workspace.ok_or_else(|| Error {
            code: "workspace-not-found",
            message: "workspace not found".into(),
            details: json!({"workspaceId":id}),
        })?;
        (
            root,
            if target.layer == Some(Layer::Shared) {
                "AGENTS.md"
            } else {
                "AGENTS.local.md"
            },
        )
    } else {
        (profile, INSTRUCTIONS_FILE)
    };
    let files = WorkspaceFiles::open(root.to_owned()).map_err(|_| instructions_error())?;
    let path = if target.workspace_id.is_some() {
        let directory = files.root.join(".hydra");
        files
            .open_private_directory(&directory, true)
            .map_err(|_| instructions_error())?;
        directory.join(name)
    } else {
        files.root.join(name)
    };
    Ok((files, path))
}

pub(crate) fn read_instructions(
    profile: &Path,
    workspace: Option<&Path>,
    payload: &Value,
) -> Result<Value, Error> {
    let target = Target::parse(payload)?;
    if payload.get("content").is_some() || payload.get("expectedRevision").is_some() {
        return Err(bad("instructions read accepts only its target"));
    }
    let (files, path) = instruction_file(profile, workspace, &target)?;
    let bytes = files
        .snapshot(&path, READ_LIMIT)
        .map_err(|_| instructions_error())?
        .map(|file| file.bytes)
        .unwrap_or_default();
    Ok(target.view(String::from_utf8_lossy(&bytes).into_owned(), digest(&bytes)))
}

pub(crate) fn write_instructions(
    profile: &Path,
    workspace: Option<&Path>,
    payload: &Value,
) -> Result<Value, Error> {
    let target = Target::parse(payload)?;
    let content = payload["content"]
        .as_str()
        .ok_or_else(|| bad("instructions content must be a string"))?;
    if content.len() > INSTRUCTIONS_MAX_BYTES {
        return Err(Error::new(
            "instructions-rejected",
            format!(
                "custom instructions exceed the {INSTRUCTIONS_MAX_BYTES}-byte limit ({} bytes)",
                content.len()
            ),
        ));
    }
    let expected = match payload.get("expectedRevision") {
        Some(Value::String(revision))
            if revision.len() == 64
                && revision
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
        {
            Some(revision.as_str())
        }
        None => None,
        _ => return Err(bad("expectedRevision must be a lowercase SHA-256 digest")),
    };
    let (files, path) = instruction_file(profile, workspace, &target)?;
    let directory = files
        .open_private_directory(
            path.parent().expect("fixed-name instructions parent"),
            false,
        )
        .map_err(|_| instructions_error())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("fixed instructions filename");
    let _lock = documents::lock(&directory, name, Duration::from_secs(30))
        .map_err(|_| instructions_error())?;
    let current = files
        .snapshot(&path, READ_LIMIT)
        .map_err(|_| instructions_error())?;
    let revision = digest(
        current
            .as_ref()
            .map_or(&[][..], |file| file.bytes.as_slice()),
    );
    if let Some(expected) = expected.filter(|expected| *expected != revision) {
        return Err(Error {
            code: "instructions-conflict",
            message: "custom instructions changed since they were read".into(),
            details: json!({"expected":expected,"actual":revision}),
        });
    }
    files
        .restore(
            &path,
            current.as_ref().map(|file| file.version.as_str()),
            Some(content.as_bytes()),
        )
        .map_err(|_| instructions_error())?;
    Ok(target.view(content.into(), digest(content.as_bytes())))
}

fn memory_file(profile: &Path, create: bool) -> io::Result<(WorkspaceFiles, PathBuf)> {
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let directory = files.root.join("memories");
    files.open_private_directory(&directory, create)?;
    Ok((files, directory.join(MEMORY_FILE)))
}

fn integer(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.is_finite() && number >= 0.0 && number <= MAX_SAFE as f64 && number.fract() == 0.0)
        .then_some(number as u64)
}

fn read_memory(files: &WorkspaceFiles, path: &Path) -> io::Result<Value> {
    let Some(file) = files.snapshot(path, MAX_DOCUMENT)? else {
        return Ok(json!({"version":1,"entries":[]}));
    };
    let document: Value = serde_json::from_slice(&file.bytes).map_err(io_error)?;
    let object = document
        .as_object()
        .ok_or_else(|| io_error("memory document must be an object"))?;
    let entries = object
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| io_error("invalid memory document"))?;
    if object.get("version").and_then(integer) != Some(1) || entries.len() > MAX_ENTRIES {
        return Err(io_error("unsupported or oversized memory document"));
    }
    let mut ids = HashSet::new();
    for entry in entries {
        let valid = entry.as_object().is_some()
            && entry["id"].as_str().is_some_and(|id| {
                !id.is_empty()
                    && id.encode_utf16().count() <= 128
                    && trim(id) == id
                    && ids.insert(id)
            })
            && entry["text"].as_str().is_some_and(|text| {
                !trim(text).is_empty() && text.encode_utf16().count() <= MAX_TEXT_CHARS
            })
            && integer(&entry["createdAt"]).is_some()
            && integer(&entry["updatedAt"])
                .is_some_and(|updated| updated >= integer(&entry["createdAt"]).unwrap_or(MAX_SAFE));
        if !valid {
            return Err(io_error("invalid or duplicate memory entry"));
        }
    }
    Ok(json!({"version":1,"entries":entries}))
}

pub(super) fn memory_entries(profile: &Path) -> io::Result<Vec<Value>> {
    let (files, path) = match memory_file(profile, false) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error),
    };
    let document = read_memory(&files, &path)?;
    let mut entries=document["entries"].as_array().expect("validated entries").iter().map(|entry|
        json!({"id":entry["id"],"text":entry["text"],"createdAt":entry["createdAt"],"updatedAt":entry["updatedAt"]})).collect::<Vec<_>>();
    entries.sort_by_key(|entry| {
        std::cmp::Reverse(integer(&entry["updatedAt"]).expect("validated update time"))
    });
    Ok(entries)
}

pub(crate) fn list_memories(profile: &Path, payload: &Value) -> Result<Value, Error> {
    if payload.as_object().is_none_or(|object| !object.is_empty()) {
        return Err(bad("memory listing accepts no fields"));
    }
    Ok(json!({"entries":memory_entries(profile).map_err(|_|memory_error())?}))
}

fn remove(profile: &Path, id: &str) -> io::Result<bool> {
    let (files, path) = memory_file(profile, true)?;
    let directory = files.open_private_directory(path.parent().expect("memory parent"), false)?;
    let _lock = documents::lock(&directory, MEMORY_FILE, Duration::from_secs(30))?;
    let mut document = read_memory(&files, &path)?;
    let entries = document["entries"]
        .as_array_mut()
        .expect("validated memory entries");
    let old = entries.len();
    entries.retain(|entry| entry["id"] != id);
    if entries.len() == old {
        return Ok(false);
    }
    publish_memory(&files, &path, &document)?;
    Ok(true)
}

pub(crate) fn remove_memory(profile: &Path, payload: &Value) -> Result<Value, Error> {
    let fields = payload
        .as_object()
        .ok_or_else(|| bad("invalid memory removal"))?;
    let id = fields
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("memory id must be a UUID"))?;
    if fields.len() != 1 || id.len() != 36 || uuid::Uuid::parse_str(id).is_err() {
        return Err(bad("memory id must be a UUID"));
    }
    Ok(json!({"removed":remove(profile,id).map_err(|_|memory_error())?}))
}

fn publish_memory(files: &WorkspaceFiles, path: &Path, document: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(document).map_err(io_error)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_DOCUMENT {
        return Err(io_error("memory document exceeds its byte limit"));
    }
    let before = files.snapshot(path, MAX_DOCUMENT)?;
    files.restore(
        path,
        before.as_ref().map(|file| file.version.as_str()),
        Some(&bytes),
    )
}

fn redact(text: &str) -> String {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let patterns=PATTERNS.get_or_init(||[
        (r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----","[redacted]"),
        (r"(?i)(?-u:\b)Bearer\s+\S{16,}","Bearer [redacted]"),
        (r"(?-u:\b)eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}(?-u:\b)","[redacted]"),
        (r"(?-u:\b)(?:AKIA|ASIA)[A-Z0-9]{16}(?-u:\b)","[redacted]"),
        (r"(?i)(?-u:\b)(?:rk|pk)-[A-Za-z0-9_-]{16,}(?-u:\b)","[redacted]"),
        (r"(?-u:\b)sk-[A-Za-z0-9_-]{16,}(?-u:\b)","[redacted]"),
        (r"(?i)(?-u:\b)(aws[_-]?(?:access[_-]?key[_-]?id|secret[_-]?access[_-]?key))\s*([=:])\s*[^\s,;]+","$1$2 [redacted]"),
        (r"(?i)(?-u:\b)(api[_-]?key|access[_-]?token|token|secret|password)\s*([=:])\s*[^\s,;]+","$1$2 [redacted]"),
    ].into_iter().map(|(pattern,replacement)|(Regex::new(pattern).expect("fixed secret redaction pattern"),replacement)).collect());
    patterns
        .iter()
        .fold(text.to_owned(), |value, (pattern, replacement)| {
            pattern.replace_all(&value, *replacement).into_owned()
        })
}

fn add(profile: &Path, text: &str) -> io::Result<Value> {
    let redacted = redact(text);
    let text = trim(&redacted);
    if text.is_empty() || text.encode_utf16().count() > MAX_TEXT_CHARS {
        return Err(io_error("memory text must contain 1-2000 characters"));
    }
    let (files, path) = memory_file(profile, true)?;
    let directory = files.open_private_directory(path.parent().expect("memory parent"), false)?;
    let _lock = documents::lock(&directory, MEMORY_FILE, Duration::from_secs(30))?;
    let mut document = read_memory(&files, &path)?;
    if document["entries"]
        .as_array()
        .expect("validated entries")
        .len()
        >= MAX_ENTRIES
    {
        return Err(io_error(
            "memory limit of 100 entries reached; delete a memory first",
        ));
    }
    let time = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io_error)?
            .as_millis(),
    )
    .map_err(io_error)?;
    if time > MAX_SAFE {
        return Err(io_error("memory clock exceeds the safe integer range"));
    }
    let entry = json!({"id":uuid::Uuid::new_v4().to_string(),"text":text,"createdAt":time,"updatedAt":time});
    document["entries"]
        .as_array_mut()
        .expect("validated entries")
        .push(entry.clone());
    publish_memory(&files, &path, &document)?;
    Ok(entry)
}

pub(crate) struct CommandPlan {
    pub result: Value,
    pub records: Vec<(&'static str, Value)>,
}
fn command(kind: &str, text: impl Into<String>) -> CommandPlan {
    CommandPlan {
        result: json!({"kind":kind,"text":text.into()}),
        records: vec![],
    }
}

/// Explicit memory commands alone can save entries; model calls never infer acceptance.
pub(crate) fn memory_command(
    profile: &Path,
    input: &str,
    state: &State,
    config: &Config,
    top_level: bool,
) -> io::Result<CommandPlan> {
    let input = trim(input);
    let policy = state.memory_policy();
    if input.is_empty() {
        let count = memory_entries(profile)?.len();
        return Ok(command(
            "success",
            format!(
                "Memory: use={}, save={}, {count} stored.",
                if policy.use_memories { "on" } else { "off" },
                if policy.generate_memories {
                    "on"
                } else {
                    "off"
                }
            ),
        ));
    }
    if !top_level {
        return Ok(command(
            "error",
            "Memory controls are available only in a top-level chat.",
        ));
    }
    let parts = input.split_whitespace().collect::<Vec<_>>();
    let verb = parts[0].to_lowercase();
    if verb == "list" {
        let entries = memory_entries(profile)?;
        return Ok(command(
            "success",
            if entries.is_empty() {
                "No local memories.".into()
            } else {
                entries
                    .iter()
                    .map(|entry| {
                        format!(
                            "{} {}",
                            entry["id"].as_str().unwrap(),
                            entry["text"].as_str().unwrap()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        ));
    }
    if ["use", "save"].contains(&verb.as_str())
        && parts
            .get(1)
            .is_some_and(|value| ["on", "off"].contains(value))
    {
        let mut next = policy;
        if verb == "use" {
            next.use_memories = parts[1] == "on";
        } else {
            next.generate_memories = parts[1] == "on";
        }
        let mut plan = command("success", format!("Memory {verb} {}.", parts[1]));
        plan.records.push(("memory/policy", json!(next)));
        return Ok(plan);
    }
    if verb == "add" {
        if !config.memory.enabled || !policy.generate_memories {
            return Ok(command("error", "Memory saving is off for this chat."));
        }
        let text = trim(&input[3..]);
        if text.is_empty() {
            return Ok(command("error", "Usage: /memories add <text>"));
        }
        let was_redacted = trim(&redact(text)) != text;
        let entry = add(profile, text)?;
        let mut plan = command(
            "success",
            if was_redacted {
                "Memory saved locally with a secret-like value redacted."
            } else {
                "Memory saved locally."
            },
        );
        plan.records
            .push(("memory/accepted", json!({"id":entry["id"]})));
        return Ok(plan);
    }
    if verb == "remove" && parts.len() > 1 {
        let removed = remove(profile, parts[1])?;
        return Ok(command(
            if removed { "success" } else { "error" },
            if removed {
                "Memory removed."
            } else {
                "Memory id not found."
            },
        ));
    }
    Ok(command(
        "error",
        "Usage: /memories [list|use on|off|save on|off|add <text>|remove <id>]",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instruction_revisions_cover_the_exact_raw_bytes_and_stale_writes_preserve_them() {
        let home = tempfile::tempdir().unwrap();
        let text = "\u{feff}Dòng một.\r\nDòng hai.\r\n";
        let saved = write_instructions(home.path(), None, &json!({"content":text})).unwrap();
        assert_eq!(fs_bytes(&home.path().join("AGENTS.md")), text.as_bytes());
        assert_eq!(
            read_instructions(home.path(), None, &json!({})).unwrap(),
            saved
        );
        let error = write_instructions(
            home.path(),
            None,
            &json!({"content":"replacement","expectedRevision":"0".repeat(64)}),
        )
        .unwrap_err();
        assert_eq!(error.code, "instructions-conflict");
        assert_eq!(fs_bytes(&home.path().join("AGENTS.md")), text.as_bytes());
    }

    #[test]
    fn explicit_memory_acceptance_redacts_secret_families_and_uses_bounded_private_storage() {
        let home = tempfile::tempdir().unwrap();
        let secret="Bearer abcdefghijklmnopqr sk-abcdefghijklmnopqr AKIAABCDEFGHIJKLMNOP token=private-value";
        let saved = add(home.path(), secret).unwrap();
        assert_eq!(
            saved["text"],
            "Bearer [redacted] [redacted] [redacted] token= [redacted]"
        );
        assert_eq!(redact("前Bearer abcdefghijklmnopqr"), "前Bearer [redacted]");
        let raw = fs_bytes(&home.path().join("memories/memories.json"));
        assert!(!String::from_utf8(raw)
            .unwrap()
            .contains("abcdefghijklmnopqr"));
        assert!(add(home.path(), &"😀".repeat(1001)).is_err());
        assert_eq!(memory_entries(home.path()).unwrap().len(), 1);
    }

    #[test]
    fn malformed_memory_fails_before_a_model_recall_can_be_prepared() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("memories")).unwrap();
        std::fs::write(home.path().join("memories/memories.json"),br#"{"version":1,"entries":[{"id":"duplicate","text":"first","createdAt":0,"updatedAt":0},{"id":"duplicate","text":"second","createdAt":0,"updatedAt":0}]}"#).unwrap();
        let config = Config::parse(&json!({}), &json!({"enabled":true}), &json!({})).unwrap();
        assert!(super::super::prepare(
            home.path(),
            home.path(),
            Some(home.path()),
            &config,
            &State::default(),
            &[],
            1,
            true,
            &[],
            super::super::Enabled {
                personalization: true,
                instructions: false,
                project_access: false,
            }
        )
        .is_err());
    }

    fn fs_bytes(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }
}
