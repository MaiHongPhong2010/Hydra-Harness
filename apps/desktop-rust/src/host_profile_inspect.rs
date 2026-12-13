//! Read-only, redacted validation of a quiescent source profile before migration.
//! File fingerprints detect observed changes; they do not provide an atomic live snapshot.

use cap_std::fs::{Dir, Metadata};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use super::{
    agent_presets, credentials,
    profile::{self, Namespace, Selection, Settings},
    session_log::Store,
    workspace,
};

// The profile document reader admits at most one MiB, including the BOM.
const DOCUMENT_BYTES: u64 = 1024 * 1024;
type Checked<T> = Result<T, &'static str>;

struct Root {
    files: WorkspaceFiles,
}

/// Operator budgets for inspection, not limits on the runtime's supported chats.
pub(super) struct Limits {
    pub max_log_bytes: u64,
    pub max_entries: usize,
}

impl Limits {
    pub fn defaults() -> Self {
        Self {
            max_log_bytes: 16 * 1024 * 1024,
            max_entries: 10_000,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Report {
    format_version: u32,
    ready_for_cutover: bool,
    snapshot_guarantee: &'static str,
    fingerprint_scope: &'static str,
    source_unchanged: bool,
    limits: ReportLimits,
    settings: SettingsReport,
    credentials: CredentialReport,
    workspace_registry: WorkspaceReport,
    sessions: SessionReport,
    browser: BrowserReport,
    findings: BTreeMap<&'static str, usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReportLimits {
    max_log_bytes: u64,
    max_entries: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    relative_path_sha256: Option<String>,
    bytes: u64,
    sha256: String,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct SettingsReport {
    status: &'static str,
    input: Option<Input>,
    namespace_names: Vec<String>,
    unknown_namespaces: Vec<String>,
    invalid_namespace_names: usize,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct CredentialReport {
    status: &'static str,
    input: Option<Input>,
    references: Option<usize>,
    records: Option<usize>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct WorkspaceReport {
    status: &'static str,
    input: Option<Input>,
    count: Option<usize>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct SessionReport {
    inventory_status: &'static str,
    discovered_files: usize,
    read_replay_success: usize,
    read_replay_failed: usize,
    effective_presets: Presets,
    inputs: Vec<Input>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Presets {
    none: usize,
    standard: usize,
    chat: usize,
    code: usize,
    cordis: usize,
    minimal: usize,
    custom_pending: usize,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct BrowserReport {
    status: &'static str,
    legacy32_directories: usize,
    stable64_shaped_directories: usize,
    other_directories: usize,
    ownership: &'static str,
    cookie_contents_read: bool,
}

struct Observation {
    relative: PathBuf,
    expected: Option<String>,
    limit: u64,
}

/// Validate source data without writer admission, recovery, activation or credential migration.
pub(super) fn inspect(home: &Path) -> io::Result<Report> {
    inspect_with_limits(home, &Limits::defaults())
}

/// Stored and decoded log bytes share the operator's per-file budget; errors never expose input values.
pub(super) fn inspect_with_limits(home: &Path, limits: &Limits) -> io::Result<Report> {
    if limits.max_entries == 0 || limits.max_log_bytes == 0 || limits.max_log_bytes == u64::MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inspection budgets must be positive and bounded",
        ));
    }
    let root = open_home(home)?;
    let mut observations = Vec::new();
    let mut findings = BTreeMap::new();
    let mut settings = SettingsReport::default();
    let (status, input, text) = document(
        &root,
        Path::new(profile::FILE),
        "settings.yaml",
        &mut observations,
        &mut findings,
    );
    settings.status = status;
    settings.input = input;
    if let Some(text) = text {
        if let Ok(value) = profile::parse_yaml(&text) {
            if let Some(map) = value.as_object() {
                for name in map.keys() {
                    if safe_name(name) {
                        settings.namespace_names.push(name.clone());
                        if !Namespace::recognized(name) {
                            settings.unknown_namespaces.push(name.clone());
                        }
                    } else {
                        settings.invalid_namespace_names += 1;
                    }
                }
            }
        }
        if Settings::open(home, Selection::new("__unselected__", "__unselected__")).is_err() {
            settings.status = "invalid";
            finding(&mut findings, "settings-validation-failed");
        }
    }
    let (status, input, text) = document(
        &root,
        Path::new(credentials::FILE),
        ".credentials.yaml",
        &mut observations,
        &mut findings,
    );
    let mut credential = CredentialReport {
        status,
        input,
        ..Default::default()
    };
    if let Some(text) = text {
        match credentials::inspect_document(&text) {
            Ok((references, records)) => {
                credential.references = Some(references);
                credential.records = Some(records);
            }
            Err(_) => {
                credential.status = "invalid";
                finding(&mut findings, "credentials-validation-failed");
            }
        }
    }
    let registry_path = Path::new("storages/workspace.json");
    let (status, input, text) = document(
        &root,
        registry_path,
        "storages/workspace.json",
        &mut observations,
        &mut findings,
    );
    let mut registry = WorkspaceReport {
        status,
        input,
        count: None,
    };
    if text.is_some() {
        match workspace::Owned::open(home) {
            Ok(owned) => registry.count = Some(owned.orders().len()),
            Err(_) => {
                registry.status = "invalid";
                finding(&mut findings, "workspace-validation-failed");
            }
        }
    }
    let sessions = inspect_sessions(home, &root, limits, &mut observations, &mut findings);
    let browser = match inspect_browser(&root, limits.max_entries) {
        Ok(browser) => browser,
        Err(code) => {
            finding(&mut findings, code);
            BrowserReport {
                status: code,
                ownership: "unclaimed",
                ..Default::default()
            }
        }
    };
    let mut source_unchanged = observations
        .iter()
        .filter(|row| !row.relative.starts_with("sessions"))
        .count()
        == 3;
    let after_root = open_home(home).ok();
    for observation in &observations {
        let actual = after_root
            .as_ref()
            .ok_or("source-unreadable")
            .and_then(|root| read_optional(root, &observation.relative, observation.limit))
            .map(|bytes| bytes.map(|bytes| digest(&bytes)));
        if actual.as_ref().ok() != Some(&observation.expected) {
            source_unchanged = false;
        }
    }
    // Re-enumeration also detects additions or removals omitted from the first file inventory.
    let paths_before: Vec<_> = observations
        .iter()
        .filter(|row| row.relative.starts_with("sessions"))
        .map(|row| row.relative.clone())
        .collect();
    match after_root
        .as_ref()
        .ok_or("source-unreadable")
        .and_then(|root| session_paths(root, limits.max_entries))
    {
        Ok(paths) if paths == paths_before => {}
        _ => source_unchanged = false,
    }
    if after_root.is_none() {
        source_unchanged = false;
    }
    if !source_unchanged {
        finding(&mut findings, "source-changed-or-unverifiable");
    }
    Ok(Report {
        format_version: 1,
        ready_for_cutover: false,
        snapshot_guarantee: "quiescent-source-required",
        fingerprint_scope: "settings-credentials-workspace-registry-and-transcripts",
        source_unchanged,
        limits: ReportLimits {
            max_log_bytes: limits.max_log_bytes,
            max_entries: limits.max_entries,
        },
        settings,
        credentials: credential,
        workspace_registry: registry,
        sessions,
        browser,
        findings,
    })
}

fn finding(findings: &mut BTreeMap<&'static str, usize>, code: &'static str) {
    *findings.entry(code).or_default() += 1;
}
fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn document(
    root: &Root,
    relative: &Path,
    source: &'static str,
    observations: &mut Vec<Observation>,
    findings: &mut BTreeMap<&'static str, usize>,
) -> (&'static str, Option<Input>, Option<String>) {
    match read_optional(root, relative, DOCUMENT_BYTES) {
        Ok(None) => {
            observations.push(Observation {
                relative: relative.into(),
                expected: None,
                limit: DOCUMENT_BYTES,
            });
            ("missing", None, None)
        }
        Ok(Some(bytes)) => {
            let sha256 = digest(&bytes);
            observations.push(Observation {
                relative: relative.into(),
                expected: Some(sha256.clone()),
                limit: DOCUMENT_BYTES,
            });
            let input = Input {
                source,
                relative_path_sha256: None,
                bytes: bytes.len() as u64,
                sha256,
            };
            match String::from_utf8(bytes) {
                Ok(text) => (
                    "valid",
                    Some(input),
                    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned()),
                ),
                Err(_) => {
                    finding(findings, "document-invalid-utf8");
                    ("invalid", Some(input), None)
                }
            }
        }
        Err(code) => {
            finding(findings, code);
            (code, None, None)
        }
    }
}

fn inspect_sessions(
    home: &Path,
    root: &Root,
    limits: &Limits,
    observations: &mut Vec<Observation>,
    findings: &mut BTreeMap<&'static str, usize>,
) -> SessionReport {
    let mut report = SessionReport::default();
    let paths = match session_paths(root, limits.max_entries) {
        Ok(paths) => paths,
        Err(code) => {
            report.inventory_status = code;
            finding(findings, code);
            return report;
        }
    };
    report.discovered_files = paths.len();
    let mut admitted = true;
    for path in paths {
        match read_optional(root, &path, limits.max_log_bytes) {
            Ok(Some(bytes)) => {
                let sha256 = digest(&bytes);
                observations.push(Observation {
                    relative: path.clone(),
                    expected: Some(sha256.clone()),
                    limit: limits.max_log_bytes,
                });
                report.inputs.push(Input {
                    source: "session-transcript",
                    relative_path_sha256: Some(digest(path.as_os_str().as_encoded_bytes())),
                    bytes: bytes.len() as u64,
                    sha256,
                });
                let decoded = if path.extension().is_some_and(|value| value == "zstd") {
                    zstd::stream::read::Decoder::new(bytes.as_slice())
                        .map(|reader| Box::new(reader) as Box<dyn Read + '_>)
                } else {
                    Ok(Box::new(bytes.as_slice()) as Box<dyn Read + '_>)
                };
                let result = decoded
                    .map_err(|_| "session-storage-invalid")
                    .and_then(|reader| decoded_budget(reader, limits.max_log_bytes));
                if let Err(code) = result {
                    admitted = false;
                    finding(findings, code);
                }
            }
            Ok(None) => {
                admitted = false;
                finding(findings, "source-changed-or-unverifiable");
            }
            Err(code) => {
                admitted = false;
                finding(findings, code);
            }
        }
    }
    if !admitted {
        report.inventory_status = "not-replayed";
        return report;
    }
    let artifacts = match Store::open(home)
        .and_then(|store| store.artifacts(None).map(|artifacts| (store, artifacts)))
    {
        Ok(pair) => pair,
        Err(_) => {
            report.inventory_status = "invalid";
            finding(findings, "session-inventory-invalid");
            return report;
        }
    };
    let (store, artifacts) = artifacts;
    if artifacts.len() != report.discovered_files {
        report.inventory_status = "invalid";
        finding(findings, "session-inventory-incomplete");
        return report;
    }
    report.inventory_status = "valid";
    for artifact in artifacts {
        // read_only performs packed-event validation and actual Context::replay without repair.
        match store.read_only(&artifact) {
            Ok(transcript) => {
                report.read_replay_success += 1;
                match agent_presets::effective(&artifact.header, &transcript.events) {
                    Ok(preset) => match preset {
                        None => report.effective_presets.none += 1,
                        Some("standard") => report.effective_presets.standard += 1,
                        Some("chat") => report.effective_presets.chat += 1,
                        Some("code") => report.effective_presets.code += 1,
                        Some("minimal") => report.effective_presets.minimal += 1,
                        Some("cordis") => report.effective_presets.cordis += 1,
                        Some(_) => {
                            report.effective_presets.custom_pending += 1;
                            finding(findings, "preset-composition-pending");
                        }
                    },
                    Err(_) => {
                        finding(findings, "session-preset-invalid");
                    }
                }
            }
            Err(_) => {
                report.read_replay_failed += 1;
                finding(findings, "session-read-replay-failed");
            }
        }
    }
    report
}

fn decoded_budget(mut reader: Box<dyn Read + '_>, limit: u64) -> Checked<()> {
    let mut bytes = [0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let count = reader
            .read(&mut bytes)
            .map_err(|_| "session-storage-invalid")?;
        if count == 0 {
            return Ok(());
        }
        total = total
            .checked_add(count as u64)
            .ok_or("inspection-budget-exceeded")?;
        if total > limit {
            return Err("inspection-budget-exceeded");
        }
    }
}

fn session_paths(root: &Root, max_entries: usize) -> Checked<Vec<PathBuf>> {
    let Some(sessions) = directory(root, Path::new("sessions"))? else {
        return Ok(Vec::new());
    };
    let mut remaining = max_entries;
    let mut paths = Vec::new();
    for project in entries(&sessions, &mut remaining)? {
        let relative = Path::new("sessions").join(project);
        let Some(project) = directory(root, &relative)? else {
            return Err("source-changed-or-unverifiable");
        };
        for session in entries(&project, &mut remaining)? {
            let session = relative.join(session);
            let Some(dir) = directory(root, &session)? else {
                return Err("source-changed-or-unverifiable");
            };
            for name in ["session.jsonl", "session.jsonl.zstd"] {
                match dir.symlink_metadata(name) {
                    Ok(meta) if linked(&meta) || !meta.is_file() => {
                        return Err("unsafe-source-entry")
                    }
                    Ok(_) => paths.push(session.join(name)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => return Err("source-unreadable"),
                }
            }
        }
    }
    paths.sort();
    Ok(paths)
}

fn entries(dir: &Dir, remaining: &mut usize) -> Checked<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for entry in dir.entries().map_err(|_| "source-unreadable")? {
        if *remaining == 0 {
            return Err("inspection-budget-exceeded");
        }
        *remaining -= 1;
        let entry = entry.map_err(|_| "source-unreadable")?;
        let name = entry.file_name();
        let meta = dir
            .symlink_metadata(&name)
            .map_err(|_| "source-unreadable")?;
        if linked(&meta) {
            return Err("unsafe-source-entry");
        }
        if !meta.is_dir() {
            return Err("session-layout-not-supported");
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

fn inspect_browser(root: &Root, max_entries: usize) -> Checked<BrowserReport> {
    let mut report = BrowserReport {
        status: "missing",
        ownership: "unclaimed",
        ..Default::default()
    };
    let Some(dir) = directory(root, Path::new("desktop-rust/browser/agent"))? else {
        return Ok(report);
    };
    report.status = "enumerated-only";
    let mut remaining = max_entries;
    for name in entries(&dir, &mut remaining)? {
        let text = name.to_str().unwrap_or("");
        match text.len() {
            32 if text.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                report.legacy32_directories += 1
            }
            64 if text.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                report.stable64_shaped_directories += 1
            }
            _ => report.other_directories += 1,
        }
    }
    Ok(report)
}

fn open_home(home: &Path) -> io::Result<Root> {
    if !home.is_absolute()
        || home
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "profile inspection needs an absolute directory without parent traversal",
        ));
    }
    for path in home.ancestors() {
        let metadata = fs::symlink_metadata(path)
            .map_err(|_| io::Error::other("source profile directory unavailable"))?;
        #[cfg(windows)]
        let reparse = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let reparse = false;
        if metadata.file_type().is_symlink() || reparse || !metadata.is_dir() {
            return Err(io::Error::other(
                "source profile directory must not traverse links or reparse points",
            ));
        }
    }
    let files = WorkspaceFiles::open(home.to_owned())
        .map_err(|_| io::Error::other("source profile directory unavailable"))?;
    Ok(Root { files })
}

fn linked(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn directory(root: &Root, relative: &Path) -> Checked<Option<Dir>> {
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("unsafe-source-entry");
    }
    match root
        .files
        .open_private_directory(&root.files.root.join(relative), false)
    {
        Ok(dir) => Ok(Some(dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("unsafe-source-entry"),
    }
}

fn read_optional(root: &Root, relative: &Path, limit: u64) -> Checked<Option<Vec<u8>>> {
    let Some(dir) = directory(root, relative.parent().ok_or("unsafe-source-entry")?)? else {
        return Ok(None);
    };
    let name = relative.file_name().ok_or("unsafe-source-entry")?;
    let metadata = match dir.symlink_metadata(name) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("source-unreadable"),
    };
    if linked(&metadata) || !metadata.is_file() {
        return Err("unsafe-source-entry");
    }
    if metadata.len() > limit {
        return Err("inspection-budget-exceeded");
    }
    #[cfg(unix)]
    if relative == Path::new(credentials::FILE) {
        use cap_std::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err("unsafe-credential-permissions");
        }
    }
    root.files
        .snapshot(
            &root.files.root.join(relative),
            usize::try_from(limit).map_err(|_| "inspection-budget-exceeded")?,
        )
        .map(|snapshot| snapshot.map(|snapshot| snapshot.bytes))
        .map_err(|_| "source-unreadable")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::io::Write;

    const PRIVATE: &str = "PRIVATE_SENTINEL_https://private.invalid/prompt";

    fn write(home: &Path, name: &str, bytes: &[u8]) {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        if name == credentials::FILE {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn value(home: &Path) -> Value {
        serde_json::to_value(inspect(&home.canonicalize().unwrap()).unwrap()).unwrap()
    }

    fn log(home: &Path, id: &str, preset: Option<&str>, rows: &[(&str, Value, Value)]) {
        fs::create_dir_all(home.join("sessions")).unwrap();
        let header = super::super::session_log::Header::child(
            id.into(),
            PRIVATE.into(),
            1,
            "parent".into(),
            preset.map(str::to_owned),
            0,
            0,
            None,
        );
        let store = Store::open(home).unwrap();
        let (writer, _) = store.create_with(&header, 1, rows).unwrap();
        drop(writer);
    }

    #[test]
    fn known_private_configuration_is_not_reported_as_an_unknown_namespace() {
        let temp = tempfile::tempdir().unwrap();
        let text = json!({"tool-media":{},"tool-session-version":{},"obsidian-knowledge":{},"fixture-unknown":{"value":PRIVATE}}).to_string();
        write(temp.path(), profile::FILE, text.as_bytes());
        let report = value(temp.path());
        assert_eq!(report["settings"]["status"], "valid");
        assert_eq!(
            report["settings"]["unknownNamespaces"],
            json!(["fixture-unknown"])
        );
        assert!(!serde_json::to_string(&report).unwrap().contains(PRIVATE));
        for name in ["tool-media", "tool-session-version", "obsidian-knowledge"] {
            assert!(Namespace::parse(name).is_none());
        }
        assert_eq!(
            fs::read_to_string(temp.path().join(profile::FILE)).unwrap(),
            text
        );
        assert!(!temp.path().join(".hydra-rust-chat").exists());
    }

    #[test]
    fn reports_only_safe_metadata_and_preserves_source_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        write(home, profile::FILE, serde_json::to_string(&json!({"fixture-private":{"value":PRIVATE}, "agent-default-model":{"provider":"__unselected__","model":"__unselected__"}})).unwrap().as_bytes());
        write(home, credentials::FILE, serde_json::to_string(&json!({"version":1,"refs":{"FIXTURE_KEY":PRIVATE},"records":{"fixture/account":{"kind":"grant","payload":{"token":PRIVATE}}}})).unwrap().as_bytes());
        write(home, "storages/workspace.json", serde_json::to_string(&json!({"unit":{"name":"workspace","version":2},"global":{"initialized":true,"workspaceIds":["workspace-private"],"archivedSessionIds":[]},"tables":{"workspaces":{"workspace-private":{"kind":"project","path":PRIVATE,"title":PRIVATE,"sessionIds":[],"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}}}})).unwrap().as_bytes());
        log(
            home,
            "private-session",
            Some("standard"),
            &[(
                agent_presets::SELECTED,
                json!({"agentPreset":"code"}),
                json!({}),
            )],
        );
        fs::create_dir_all(home.join("desktop-rust/browser/agent").join("a".repeat(32))).unwrap();
        fs::create_dir_all(home.join("desktop-rust/browser/agent").join("b".repeat(64))).unwrap();
        let before = [profile::FILE, credentials::FILE, "storages/workspace.json"]
            .map(|name| fs::read(home.join(name)).unwrap());
        let report = value(home);
        let rendered = serde_json::to_string(&report).unwrap();
        assert!(!rendered.contains(PRIVATE));
        assert!(!rendered.contains("private-session"));
        assert!(!rendered.contains("workspace-private"));
        assert!(!rendered.contains("FIXTURE_KEY"));
        assert_eq!(
            report["settings"]["unknownNamespaces"],
            json!(["fixture-private"])
        );
        assert_eq!(report["credentials"]["references"], 1);
        assert_eq!(report["credentials"]["records"], 1);
        assert_eq!(report["workspaceRegistry"]["count"], 1);
        assert_eq!(report["sessions"]["readReplaySuccess"], 1);
        assert_eq!(report["sessions"]["effectivePresets"]["code"], 1);
        assert_eq!(report["browser"]["legacy32Directories"], 1);
        assert_eq!(report["browser"]["stable64ShapedDirectories"], 1);
        assert_eq!(report["sourceUnchanged"], true);
        assert_eq!(report["readyForCutover"], false);
        assert_eq!(
            before,
            [profile::FILE, credentials::FILE, "storages/workspace.json"]
                .map(|name| fs::read(home.join(name)).unwrap())
        );
        assert!(!home.join(".credentials.yaml.lock").exists());
    }

    #[test]
    fn missing_optional_data_and_unsupported_preset_are_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let empty = value(temp.path());
        assert_eq!(empty["settings"]["status"], "missing");
        assert_eq!(empty["sessions"]["readReplaySuccess"], 0);
        assert_eq!(empty["sourceUnchanged"], true);
        for (id, preset) in [
            ("none", None),
            ("standard", Some("standard")),
            ("chat", Some("chat")),
            ("minimal", Some("minimal")),
            ("cordis", Some("cordis")),
            ("custom", Some(PRIVATE)),
        ] {
            log(temp.path(), id, preset, &[]);
        }
        let report = value(temp.path());
        assert_eq!(report["sessions"]["readReplaySuccess"], 6);
        assert_eq!(
            report["sessions"]["effectivePresets"],
            json!({"none":1,"standard":1,"chat":1,"code":0,"cordis":1,"minimal":1,"customPending":1})
        );
        assert_eq!(report["findings"]["preset-composition-pending"], 1);
        assert!(!serde_json::to_string(&report).unwrap().contains(PRIVATE));
    }

    #[test]
    fn flat_credentials_are_not_migrated_and_errors_are_redacted() {
        let temp = tempfile::tempdir().unwrap();
        let flat = format!("FIXTURE_KEY: {PRIVATE}\n");
        write(temp.path(), credentials::FILE, flat.as_bytes());
        write(
            temp.path(),
            profile::FILE,
            format!("agent-default-model: {PRIVATE}\n").as_bytes(),
        );
        let report = value(temp.path());
        assert_eq!(report["credentials"]["status"], "invalid");
        assert_eq!(report["settings"]["status"], "invalid");
        assert!(!serde_json::to_string(&report).unwrap().contains(PRIVATE));
        assert_eq!(
            fs::read(temp.path().join(credentials::FILE)).unwrap(),
            flat.as_bytes()
        );
        assert!(!temp.path().join(".credentials.yaml.lock").exists());
    }

    #[test]
    fn valid_json_with_invalid_context_is_not_certified_by_decode() {
        let temp = tempfile::tempdir().unwrap();
        log(temp.path(), "broken", None, &[]);
        let paths = session_paths(
            &open_home(&temp.path().canonicalize().unwrap()).unwrap(),
            100,
        )
        .unwrap();
        let path = temp.path().join(&paths[0]);
        let event = json!({"type":"request/header","data":{"header":PRIVATE},"seq":0,"time":1});
        let mut encoded = zstd::stream::write::Encoder::new(Vec::new(), 0).unwrap();
        writeln!(encoded, "{event}").unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&encoded.finish().unwrap())
            .unwrap();
        let before = fs::read(&path).unwrap();
        let report = value(temp.path());
        assert_eq!(report["sessions"]["inventoryStatus"], "valid");
        assert_eq!(report["sessions"]["readReplaySuccess"], 0);
        assert_eq!(report["sessions"]["readReplayFailed"], 1);
        assert_eq!(fs::read(path).unwrap(), before);
        assert!(!serde_json::to_string(&report).unwrap().contains(PRIVATE));
    }

    #[test]
    fn decoded_log_and_directory_budgets_remain_unverified() {
        let temp = tempfile::tempdir().unwrap();
        log(
            temp.path(),
            "large",
            None,
            &[("user/message", json!({"text":"x".repeat(4096)}), json!({}))],
        );
        let limits = Limits {
            max_log_bytes: 1024,
            max_entries: 100,
        };
        let report = serde_json::to_value(
            inspect_with_limits(&temp.path().canonicalize().unwrap(), &limits).unwrap(),
        )
        .unwrap();
        assert_eq!(report["sessions"]["readReplaySuccess"], 0);
        assert_eq!(report["sessions"]["inventoryStatus"], "not-replayed");
        assert_eq!(report["findings"]["inspection-budget-exceeded"], 1);
        let limits = Limits {
            max_log_bytes: 16 * 1024 * 1024,
            max_entries: 1,
        };
        let report = serde_json::to_value(
            inspect_with_limits(&temp.path().canonicalize().unwrap(), &limits).unwrap(),
        )
        .unwrap();
        assert_eq!(
            report["sessions"]["inventoryStatus"],
            "inspection-budget-exceeded"
        );
    }

    #[cfg(unix)]
    #[test]
    fn linked_documents_and_session_directories_are_rejected() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), PRIVATE).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret"),
            home.path().join(profile::FILE),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), home.path().join("sessions")).unwrap();
        let report = value(home.path());
        assert_eq!(report["settings"]["status"], "unsafe-source-entry");
        assert_eq!(report["sessions"]["inventoryStatus"], "unsafe-source-entry");
        assert!(!serde_json::to_string(&report).unwrap().contains(PRIVATE));
        let linked = outside.path().join("home-link");
        std::os::unix::fs::symlink(home.path(), &linked).unwrap();
        assert!(inspect(&linked).is_err());
    }
}
