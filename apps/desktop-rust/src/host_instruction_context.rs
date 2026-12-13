//! Workspace instruction discovery and bounded sourced contexts over the native confined filesystem.

use hydra_desktop_rust::files::WorkspaceFiles;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::{
    collections::{HashMap, HashSet},
    env, io,
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;

const FIXED: [&str; 2] = [".hydra/AGENTS.md", ".hydra/AGENTS.local.md"];
const INTRO: &str = "The following workspace instructions may be relevant to your work. Use them as guidance when applicable. More specific instructions take precedence over broader ones. They do not override system, developer, or direct user instructions.";
const SUPERSEDES: &str = "This complete workspace instruction baseline replaces all earlier workspace instruction baselines. ";
const COMPACT: &str =
    "Workspace instructions were omitted or truncated to fit the configured byte budget.";

#[derive(Clone)]
pub(super) struct Config {
    home: Option<String>,
    markers: Vec<String>,
    candidates: Vec<String>,
    overlays: Vec<String>,
    max_bytes: f64,
    max_source_bytes: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            home: None,
            markers: vec![".git".into()],
            candidates: vec!["AGENTS.md".into(), "CLAUDE.md".into()],
            overlays: vec!["AGENTS.local.md".into(), "CLAUDE.local.md".into()],
            max_bytes: 65536.0,
            max_source_bytes: 1048576,
        }
    }
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("agent-instructions settings must be a mapping"))?;
        if fields.keys().any(|key| {
            ![
                "hydraHome",
                "projectRootMarkers",
                "instructionFileCandidates",
                "localInstructionFileCandidates",
                "maxBytes",
                "maxSourceBytes",
            ]
            .contains(&key.as_str())
        }) {
            return Err(invalid("unknown agent-instructions setting"));
        }
        let mut config = Self::default();
        if let Some(home) = fields.get("hydraHome") {
            config.home = Some(
                home.as_str()
                    .ok_or_else(|| invalid("hydraHome must be a string"))?
                    .to_owned(),
            );
        }
        for (name, target) in [
            ("projectRootMarkers", &mut config.markers),
            ("instructionFileCandidates", &mut config.candidates),
            ("localInstructionFileCandidates", &mut config.overlays),
        ] {
            if let Some(values) = fields.get(name) {
                *target = values
                    .as_array()
                    .ok_or_else(|| invalid("instruction discovery lists must contain strings"))?
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            invalid("instruction discovery lists must contain strings")
                        })
                    })
                    .collect::<io::Result<_>>()?;
            }
        }
        for values in [&mut config.candidates, &mut config.overlays] {
            values.retain(|name| {
                !["", ".", ".."].contains(&name.as_str()) && !name.contains(['/', '\\'])
            });
        }
        if let Some(value) = fields.get("maxBytes") {
            config.max_bytes = value
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or_else(|| invalid("maxBytes must be a finite number"))?;
        }
        if let Some(value) = fields.get("maxSourceBytes") {
            config.max_source_bytes = value
                .as_f64()
                .filter(|n| n.is_finite() && n.fract() == 0.0 && *n > 0.0 && *n < usize::MAX as f64)
                .map(|n| n as usize)
                .ok_or_else(|| invalid("maxSourceBytes must be a positive integer"))?;
        }
        Ok(config)
    }

    pub fn defaults() -> Value {
        json!({"projectRootMarkers":[".git"],"instructionFileCandidates":["AGENTS.md","CLAUDE.md"],
            "localInstructionFileCandidates":["AGENTS.local.md","CLAUDE.local.md"],"maxBytes":65536,"maxSourceBytes":1048576})
    }

    pub fn schema() -> Value {
        let strings = json!({"type":"array","inner":{"type":"string"}});
        json!({"hydraHome":{"type":"string"},"projectRootMarkers":strings,"instructionFileCandidates":strings,
            "localInstructionFileCandidates":strings,"maxBytes":{"type":"number"},"maxSourceBytes":{"type":"number","min":1,"step":1}})
    }
}

#[derive(Clone)]
struct Candidate {
    absolute: PathBuf,
    allowed_root: PathBuf,
    directory: String,
    name: String,
    display: String,
}
impl Candidate {
    fn scope(&self) -> String {
        format!("{}\0{}", self.directory, self.name)
    }
}

#[derive(Clone)]
struct File {
    candidate: Candidate,
    content: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Change {
    action: String,
    scope: String,
    path: String,
    digest: Option<String>,
}
impl Change {
    fn value(&self) -> Value {
        let mut value = json!({"action":self.action,"scope":self.scope,"path":self.path});
        if let Some(digest) = &self.digest {
            value["digest"] = json!(digest);
        }
        value
    }
    fn set(file: &File, action: &str) -> Self {
        Self {
            action: action.into(),
            scope: file.candidate.scope(),
            path: file.candidate.display.clone(),
            digest: Some(digest(&file.content)),
        }
    }
}

enum Probe {
    Loaded(File),
    Absent,
    Unavailable,
}
struct Group {
    candidates: Vec<Candidate>,
    files: Vec<File>,
    unavailable: bool,
}
struct Rendered {
    text: String,
    represented: Vec<usize>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn digest(text: &str) -> String {
    Sha1::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn trim(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'))
}
fn escape(text: &str) -> String {
    text.replace("</system-reminder>", "<\\/system-reminder>")
}
fn number(value: f64) -> String {
    if value == 0.0 {
        "0".into()
    } else {
        dragonbox_ecma::Buffer::new()
            .format_finite(value)
            .to_owned()
    }
}
fn path_text(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("instruction paths must be Unicode"))
}
fn canonical(path: &Path) -> io::Result<PathBuf> {
    super::workspace::canonical_directory(path).map(PathBuf::from)
}
fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    if cfg!(windows) {
        left.as_os_str().to_string_lossy().to_lowercase()
            == right.as_os_str().to_string_lossy().to_lowercase()
    } else {
        left == right
    }
}
fn inside(root: &Path, path: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|part| {
        parts
            .next()
            .is_some_and(|other| same_component(part, other))
    })
}
fn relative(from: &Path, to: &Path) -> io::Result<String> {
    let left: Vec<_> = from.components().collect();
    let right: Vec<_> = to.components().collect();
    let common = left
        .iter()
        .zip(&right)
        .take_while(|(a, b)| same_component(**a, **b))
        .count();
    if common == 0 {
        return path_text(to);
    }
    let mut result = PathBuf::new();
    for _ in common..left.len() {
        result.push("..");
    }
    for component in &right[common..] {
        result.push(component.as_os_str());
    }
    path_text(&result)
}
fn absolute(path: &Path) -> io::Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()?.join(path)
    };
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            _ => result.push(part.as_os_str()),
        }
    }
    Ok(result)
}
fn chain(root: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut result = vec![cwd.to_path_buf()];
    while result.last().is_some_and(|path| path != root) {
        let Some(parent) = result.last().unwrap().parent() else {
            break;
        };
        result.push(parent.to_path_buf());
    }
    result.reverse();
    result
}

fn root_for(cwd: &Path, selected: Option<&Path>, config: &Config) -> io::Result<PathBuf> {
    if let Some(root) = selected {
        let root = canonical(root)?;
        if !inside(&root, cwd) {
            return Err(invalid("instruction cwd is outside its selected workspace"));
        }
        return Ok(root);
    }
    for directory in cwd.ancestors() {
        if config
            .markers
            .iter()
            .any(|marker| directory.join(marker).exists())
        {
            return Ok(directory.to_path_buf());
        }
    }
    Ok(cwd.to_path_buf())
}

fn home_for(profile: &Path, config: &Config) -> io::Result<PathBuf> {
    let Some(home) = &config.home else {
        return absolute(profile);
    };
    let expanded = if home == "~" || home.starts_with("~/") || home.starts_with("~\\") {
        env::home_dir()
            .ok_or_else(|| invalid("operating-system home directory is unavailable"))?
            .join(if home == "~" { "" } else { &home[2..] })
    } else {
        PathBuf::from(home)
    };
    absolute(&expanded)
}

fn identity(config: &Config, cwd: &Path, root: &Path) -> io::Result<String> {
    let encode =
        |value: &Value| serde_json::to_string(value).expect("instruction identity is JSON-safe");
    Ok(format!("{{\"projectRoot\":{},\"projectRootMarkers\":{},\"maxBytes\":{},\"maxSourceBytes\":{},\"instructionFileCandidates\":{},\"localInstructionFileCandidates\":{},\"workspaceInstructionPaths\":{}}}",
        encode(&json!(relative(cwd,root)?)),encode(&json!(config.markers)),number(config.max_bytes),config.max_source_bytes,
        encode(&json!(config.candidates)),encode(&json!(config.overlays)),encode(&json!(FIXED))))
}

fn directory_candidates(
    directory: &Path,
    root: &Path,
    config: &Config,
) -> io::Result<Vec<Candidate>> {
    let scope = relative(root, directory)?;
    let scope = if scope.is_empty() {
        ".".to_owned()
    } else {
        scope
    };
    let mut names: Vec<_> = config
        .candidates
        .iter()
        .chain(&config.overlays)
        .cloned()
        .collect();
    if scope == "." {
        names.extend(FIXED.map(str::to_owned));
    }
    names
        .into_iter()
        .map(|name| {
            let path = directory.join(&name);
            let display = if FIXED.contains(&name.as_str()) && scope == "." {
                name.clone()
            } else {
                relative(root, &path)?
            };
            Ok(Candidate {
                absolute: path,
                allowed_root: root.to_path_buf(),
                directory: scope.clone(),
                name,
                display,
            })
        })
        .collect()
}

fn probe(candidate: &Candidate, maximum: usize) -> Probe {
    let target = match std::fs::canonicalize(&candidate.absolute) {
        Ok(target) => target,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Probe::Absent
        }
        Err(_) => return Probe::Unavailable,
    };
    let metadata = match target.metadata() {
        Ok(value) => value,
        Err(_) => return Probe::Unavailable,
    };
    if !metadata.is_file() {
        return Probe::Absent;
    }
    let parent = match canonical(&candidate.allowed_root) {
        Ok(root) => root,
        Err(_) => return Probe::Unavailable,
    };
    let target = match target
        .parent()
        .and_then(|directory| canonical(directory).ok())
        .zip(target.file_name())
    {
        Some((directory, name)) => directory.join(name),
        None => return Probe::Unavailable,
    };
    if !inside(&parent, &target) {
        return Probe::Unavailable;
    }
    if metadata.len() > maximum as u64 {
        return Probe::Unavailable;
    }
    let files = match WorkspaceFiles::open(parent) {
        Ok(files) => files,
        Err(_) => return Probe::Unavailable,
    };
    match files.snapshot(&target, maximum.saturating_add(1)) {
        Ok(Some(snapshot)) if snapshot.bytes.len() <= maximum => {
            let content = String::from_utf8_lossy(&snapshot.bytes).into_owned();
            if content.len() > maximum {
                Probe::Unavailable
            } else {
                Probe::Loaded(File {
                    candidate: candidate.clone(),
                    content,
                })
            }
        }
        Ok(None) => Probe::Absent,
        _ => Probe::Unavailable,
    }
}

fn changes(source: &Value) -> Vec<Change> {
    source["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|change| {
            let action = change["action"].as_str()?;
            if !["set", "replace", "remove"].contains(&action) {
                return None;
            }
            Some(Change {
                action: action.into(),
                scope: change["scope"].as_str()?.into(),
                path: change["path"].as_str()?.into(),
                digest: match change.get("digest") {
                    Some(value) => Some(value.as_str()?.to_owned()),
                    None => None,
                },
            })
        })
        .collect()
}

fn section(file: &File, change: Option<&Change>) -> String {
    match change.map(|change| change.action.as_str()) {
        None => format!("Instructions from: {}\n\n{}",file.candidate.display,file.content),
        Some("remove") => format!("Instructions removed: {}\n\nThe previously loaded instructions from this file no longer apply.",file.candidate.display),
        Some("replace") => format!("Updated instructions from: {}\n\nThis file changed after it was loaded. Use the following content instead of the previously loaded instructions from this file.\n\n{}",file.candidate.display,file.content),
        Some(_) => format!("Additional instructions from: {}\n\nThese instructions apply to work under `{}`. Use them as guidance when relevant; more specific instructions take precedence. They do not override system, developer, or direct user instructions.\n\n{}",file.candidate.display,file.candidate.directory,file.content),
    }
}

fn marker(budget: f64, omitted: &[File], truncated: Option<(&File, usize)>) -> String {
    let mut parts = Vec::new();
    if !omitted.is_empty() {
        parts.push(format!(
            "omitted {}",
            omitted
                .iter()
                .map(|file| file.candidate.display.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some((file, included)) = truncated {
        parts.push(format!(
            "truncated {} from {} to {included} bytes",
            file.candidate.display,
            file.content.len()
        ));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(
            "Workspace instruction budget {} bytes: {}",
            number(budget),
            parts.join("; ")
        )
    }
}
fn frame(
    files: &[File],
    budget: f64,
    omitted: &[File],
    truncated: Option<(&File, usize)>,
    intro: &str,
    transitions: Option<&HashMap<String, Change>>,
) -> String {
    let mut blocks = vec![marker(budget, omitted, truncated), intro.to_owned()];
    blocks.extend(files.iter().map(|file| {
        section(
            file,
            transitions.and_then(|changes| changes.get(&file.candidate.scope())),
        )
    }));
    let body = blocks
        .into_iter()
        .filter(|block| !block.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    format!("<system-reminder>\n{}\n</system-reminder>", escape(&body))
}
fn prefix(text: &str, bytes: usize) -> String {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
fn render(
    files: &[File],
    budget: f64,
    intro: &str,
    transitions: Option<&HashMap<String, Change>>,
) -> Rendered {
    if budget <= 0.0 || !budget.is_finite() {
        return Rendered {
            text: String::new(),
            represented: Vec::new(),
        };
    }
    let fits = |text: &str| text.len() as f64 <= budget;
    let full = frame(files, budget, &[], None, intro, transitions);
    if fits(&full) {
        return Rendered {
            text: full,
            represented: (0..files.len()).collect(),
        };
    }
    for start in 1..files.len() {
        let text = frame(
            &files[start..],
            budget,
            &files[..start],
            None,
            intro,
            transitions,
        );
        if fits(&text) {
            return Rendered {
                text,
                represented: (start..files.len()).collect(),
            };
        }
    }
    let Some(file) = files.last() else {
        return Rendered {
            text: String::new(),
            represented: Vec::new(),
        };
    };
    let omitted = &files[..files.len() - 1];
    for style in [intro, COMPACT] {
        let mut low = 0usize;
        let mut high = file.content.len();
        let mut best = file.clone();
        best.content.clear();
        while low <= high {
            let middle = low + (high - low) / 2;
            let mut candidate = file.clone();
            candidate.content = prefix(&file.content, middle);
            let text = frame(
                std::slice::from_ref(&candidate),
                budget,
                omitted,
                Some((file, candidate.content.len())),
                style,
                transitions,
            );
            if fits(&text) {
                best = candidate;
                low = middle + 1;
            } else if middle == 0 {
                break;
            } else {
                high = middle - 1;
            }
        }
        let text = frame(
            std::slice::from_ref(&best),
            budget,
            omitted,
            Some((file, best.content.len())),
            style,
            transitions,
        );
        if fits(&text) {
            return Rendered {
                text,
                represented: if !best.content.is_empty() || file.content.is_empty() {
                    vec![files.len() - 1]
                } else {
                    Vec::new()
                },
            };
        }
    }
    let notice = escape(&marker(budget, omitted, Some((file, 0))));
    let mut empty = file.clone();
    empty.content.clear();
    let heading = escape(&format!(
        "{}\n\n{}",
        marker(budget, omitted, Some((file, 0))),
        section(
            &empty,
            transitions.and_then(|changes| changes.get(&file.candidate.scope()))
        )
    ));
    if fits(&heading) {
        return Rendered {
            text: heading,
            represented: if file.content.is_empty() {
                vec![files.len() - 1]
            } else {
                Vec::new()
            },
        };
    }
    Rendered {
        text: prefix(&notice, budget.floor() as usize),
        represented: Vec::new(),
    }
}

/// Prepare sourced contexts from the selected visible session surface and successful absolute file touches.
/// Reads follow same-root final-file links through confined handles; no state changes before a caller commits the returned messages.
pub(super) fn prepare(
    profile: &Path,
    cwd: &Path,
    workspace_root: Option<&Path>,
    config: &Config,
    visible_events: &[Value],
    touches: &[PathBuf],
    project_access: bool,
) -> io::Result<Vec<Value>> {
    if config.max_bytes <= 0.0 {
        return Ok(Vec::new());
    }
    let cwd = if project_access {
        canonical(cwd)?
    } else {
        absolute(cwd)?
    };
    let root = if project_access {
        root_for(&cwd, workspace_root, config)?
    } else {
        cwd.clone()
    };
    let project_access = project_access && super::fs_tools::accessible_root(profile, &root)?;
    let home = home_for(profile, config)?;
    let baseline_identity = identity(config, &cwd, &root)?;
    let baseline_identity = if project_access {
        baseline_identity
    } else {
        digest(&format!("global-only\n{baseline_identity}"))
    };
    let mut effective = HashMap::<String, Change>::new();
    let mut effective_order = Vec::new();
    let mut baseline = None;
    for event in visible_events {
        let source = &event["data"]["source"];
        if event["type"] != "user/message" || source["kind"] != "agent-instructions" {
            continue;
        }
        for change in changes(source) {
            if !effective.contains_key(&change.scope) {
                effective_order.push(change.scope.clone());
            }
            effective.insert(change.scope.clone(), change);
        }
        if source["baseline"] == true {
            baseline = Some(source);
        }
    }
    let compatible = baseline.is_some_and(|source| source["baselineIdentity"] == baseline_identity);
    let mut candidates = Vec::new();
    let display = if env::home_dir()
        .and_then(|path| absolute(&path.join(".hydra")).ok())
        .is_some_and(|path| path == home)
    {
        "~/.hydra/AGENTS.md"
    } else {
        "$HYDRA_HOME/AGENTS.md"
    };
    candidates.push(Candidate {
        absolute: home.join("AGENTS.md"),
        allowed_root: home.clone(),
        directory: "user-global".into(),
        name: "AGENTS.md".into(),
        display: display.into(),
    });
    if project_access {
        for directory in chain(&root, &cwd) {
            candidates.extend(directory_candidates(&directory, &root, config)?);
        }
    }
    let baseline_scopes: HashSet<_> = candidates.iter().map(Candidate::scope).collect();
    let mut seen_directories: HashSet<_> = candidates
        .iter()
        .map(|candidate| candidate.directory.clone())
        .collect();
    for scope in effective_order.iter().filter(|_| project_access) {
        let Some((directory, _)) = scope.split_once('\0') else {
            continue;
        };
        if directory == "user-global" || !seen_directories.insert(directory.to_owned()) {
            continue;
        }
        let target = root.join(directory);
        if inside(&root, &absolute(&target)?) {
            candidates.extend(directory_candidates(&target, &root, config)?);
        }
    }
    for touch in touches.iter().filter(|_| project_access) {
        if !touch.is_absolute() {
            continue;
        }
        // The recorded spelling may use a short name or a symlinked temporary root.
        // Only walk ancestors after resolving the parent into the same namespace as cwd.
        let Some(directory) = touch
            .parent()
            .and_then(|parent| canonical(parent).ok())
            .filter(|parent| parent.starts_with(&cwd))
        else {
            continue;
        };
        for directory in chain(&cwd, &directory).into_iter().skip(1) {
            let relative = relative(&root, &directory)?;
            if seen_directories.insert(relative) {
                candidates.extend(directory_candidates(&directory, &root, config)?);
            }
        }
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut group_indices = HashMap::new();
    let mut seen_paths = HashSet::new();
    for candidate in candidates {
        if !seen_paths.insert(candidate.absolute.clone()) {
            continue;
        }
        let index = *group_indices
            .entry(candidate.directory.clone())
            .or_insert_with(|| {
                groups.push(Group {
                    candidates: Vec::new(),
                    files: Vec::new(),
                    unavailable: false,
                });
                groups.len() - 1
            });
        groups[index].candidates.push(candidate);
    }
    for group in &mut groups {
        let mut trimmed = HashSet::new();
        for candidate in &group.candidates {
            match probe(candidate, config.max_source_bytes) {
                Probe::Loaded(file) => {
                    if trimmed.insert(digest(trim(&file.content))) {
                        group.files.push(file);
                    }
                }
                Probe::Unavailable
                    if effective
                        .get(&candidate.scope())
                        .is_some_and(|change| change.action != "remove") =>
                {
                    group.unavailable = true
                }
                Probe::Absent | Probe::Unavailable => {}
            }
        }
    }
    let baseline_files: Vec<_> = groups
        .iter()
        .flat_map(|group| group.files.iter())
        .filter(|file| baseline_scopes.contains(&file.candidate.scope()))
        .cloned()
        .collect();
    let replacement = baseline.is_some() && !compatible;
    let intro = if replacement {
        if baseline_files.is_empty() {
            format!("{SUPERSEDES}No workspace instructions are currently active.")
        } else {
            format!("{SUPERSEDES}{INTRO}")
        }
    } else {
        INTRO.to_owned()
    };
    let rendered_baseline = render(&baseline_files, config.max_bytes, &intro, None);
    let retained: HashSet<_> = rendered_baseline
        .represented
        .iter()
        .map(|index| baseline_files[*index].candidate.scope())
        .collect();
    let mut content = Vec::new();
    let mut emitted = Vec::new();
    let mut has_baseline = false;
    if !compatible
        && (!baseline_files.is_empty() || replacement)
        && !rendered_baseline.text.is_empty()
    {
        let current: Vec<_> = rendered_baseline
            .represented
            .iter()
            .map(|index| Change::set(&baseline_files[*index], "set"))
            .collect();
        if replacement {
            for change in changes(baseline.unwrap()) {
                if change.action != "remove" && !retained.contains(&change.scope) {
                    emitted.push(Change {
                        action: "remove".into(),
                        digest: None,
                        ..change
                    });
                }
            }
        }
        emitted.extend(current);
        for change in &emitted {
            effective.insert(change.scope.clone(), change.clone());
        }
        content.push(json!({"type":"text","text":rendered_baseline.text}));
        has_baseline = true;
    }
    let mut items = Vec::<(Change, File)>::new();
    for group in groups {
        if group.unavailable {
            continue;
        }
        for candidate in group.candidates {
            let scope = candidate.scope();
            let previous = effective.get(&scope);
            let file = group
                .files
                .iter()
                .find(|file| file.candidate.scope() == scope);
            let file =
                file.filter(|_| !baseline_scopes.contains(&scope) || retained.contains(&scope));
            if baseline_scopes.contains(&scope) && !compatible {
                continue;
            }
            match file {
                Some(file) => {
                    let next = Change::set(
                        file,
                        if previous.is_some_and(|change| change.action != "remove") {
                            "replace"
                        } else {
                            "set"
                        },
                    );
                    if previous.is_some_and(|change| {
                        change.action != "remove"
                            && change.path == next.path
                            && change.digest == next.digest
                    }) {
                        continue;
                    }
                    items.push((next, file.clone()));
                }
                None => {
                    if let Some(previous) = previous.filter(|change| change.action != "remove") {
                        items.push((
                            Change {
                                action: "remove".into(),
                                digest: None,
                                ..previous.clone()
                            },
                            File {
                                candidate: Candidate {
                                    display: previous.path.clone(),
                                    ..candidate
                                },
                                content: String::new(),
                            },
                        ));
                    }
                }
            }
        }
    }
    if !items.is_empty() {
        let files: Vec<_> = items.iter().map(|(_, file)| file.clone()).collect();
        let transitions: HashMap<_, _> = items
            .iter()
            .map(|(change, _)| (change.scope.clone(), change.clone()))
            .collect();
        let rendered = render(&files, config.max_bytes, "", Some(&transitions));
        if !rendered.text.is_empty() && !rendered.represented.is_empty() {
            content.push(json!({"type":"text","text":rendered.text}));
            emitted.extend(
                rendered
                    .represented
                    .iter()
                    .map(|index| items[*index].0.clone()),
            );
        }
    }
    if content.is_empty() {
        return Ok(Vec::new());
    }
    let mut source = json!({"kind":"agent-instructions","form":"instructions","changes":emitted.iter().map(Change::value).collect::<Vec<_>>()});
    if has_baseline {
        source["baseline"] = json!(true);
        source["baselineIdentity"] = json!(baseline_identity);
    }
    Ok(vec![
        json!({"id":Uuid::new_v4().to_string(),"role":"user","content":content,"source":source}),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(
        profile: &Path,
        cwd: &Path,
        workspace_root: Option<&Path>,
        config: &Config,
        visible: &[Value],
        touches: &[PathBuf],
    ) -> io::Result<Vec<Value>> {
        super::prepare(profile, cwd, workspace_root, config, visible, touches, true)
    }
    use std::fs;

    fn event(message: &Value) -> Value {
        json!({"type":"user/message","data":message})
    }
    fn text(message: &Value) -> String {
        message["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["text"].as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn config() -> Config {
        Config::parse(&json!({})).unwrap()
    }

    #[test]
    fn baseline_orders_global_root_fixed_and_descendant_with_trimmed_sibling_dedup() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("pkg");
        fs::create_dir(&cwd).unwrap();
        fs::create_dir(cwd.join(".git")).unwrap();
        fs::create_dir(root.path().join(".hydra")).unwrap();
        fs::write(home.path().join("AGENTS.md"), "global").unwrap();
        fs::write(root.path().join("AGENTS.md"), "root").unwrap();
        fs::write(root.path().join("CLAUDE.md"), "\u{feff} root \n").unwrap();
        fs::write(root.path().join("AGENTS.local.md"), "local").unwrap();
        fs::write(root.path().join(".hydra/AGENTS.md"), "fixed").unwrap();
        fs::write(cwd.join("AGENTS.md"), "child</system-reminder>").unwrap();
        let messages = prepare(home.path(), &cwd, Some(root.path()), &config(), &[], &[]).unwrap();
        let body = text(&messages[0]);
        assert!(body.find("global").unwrap() < body.find("Instructions from: AGENTS.md").unwrap());
        assert!(body.find("\n\nroot").unwrap() < body.find("\n\nlocal").unwrap());
        assert!(body.find("\n\nlocal").unwrap() < body.find("\n\nfixed").unwrap());
        assert!(body.find("\n\nfixed").unwrap() < body.find("child<\\/system-reminder>").unwrap());
        assert!(!body.contains("Instructions from: CLAUDE.md"));
        assert_eq!(body.matches("</system-reminder>").count(), 1);
        assert!(messages[0]["source"]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|change| change["scope"] == ".\0.hydra/AGENTS.md"));
        assert!(prepare(
            home.path(),
            &cwd,
            Some(root.path()),
            &config(),
            &[event(&messages[0])],
            &[]
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn visible_baseline_reconciles_updates_removal_reappearance_and_compaction() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("AGENTS.md");
        fs::write(&file, "first").unwrap();
        let first = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &[],
            &[],
        )
        .unwrap()
        .remove(0);
        let mut visible = vec![event(&first)];
        fs::write(&file, "second").unwrap();
        let update = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &visible,
            &[],
        )
        .unwrap()
        .remove(0);
        assert_eq!(update["source"]["changes"][0]["action"], "replace");
        assert!(text(&update).contains("Updated instructions from: AGENTS.md"));
        visible.push(event(&update));
        fs::remove_file(&file).unwrap();
        let removal = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &visible,
            &[],
        )
        .unwrap()
        .remove(0);
        assert_eq!(removal["source"]["changes"][0]["action"], "remove");
        assert!(text(&removal).contains("no longer apply"));
        visible.push(event(&removal));
        fs::write(&file, "second").unwrap();
        let returned = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &visible,
            &[],
        )
        .unwrap()
        .remove(0);
        assert_eq!(returned["source"]["changes"][0]["action"], "set");
        assert_eq!(returned["source"]["changes"][0]["digest"], digest("second"));
        let restored = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &[],
            &[],
        )
        .unwrap()
        .remove(0);
        assert_eq!(restored["source"]["baseline"], true);
    }

    #[test]
    fn nested_touch_adds_scope_and_duplicate_convergence_removes_the_later_candidate() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("pkg");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("AGENTS.md"), "first").unwrap();
        fs::write(nested.join("CLAUDE.md"), "second").unwrap();
        assert!(prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &[],
            &[]
        )
        .unwrap()
        .is_empty());
        let added = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &[],
            &[nested.join("file.rs")],
        )
        .unwrap()
        .remove(0);
        assert_eq!(added["source"]["changes"].as_array().unwrap().len(), 2);
        assert!(text(&added).contains("Additional instructions from:"));
        fs::write(nested.join("CLAUDE.md"), " first \n").unwrap();
        let removed = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &[event(&added)],
            &[],
        )
        .unwrap()
        .remove(0);
        assert_eq!(removed["source"]["changes"][0]["action"], "remove");
        assert!(removed["source"]["changes"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("CLAUDE.md"));
    }

    #[test]
    fn aliased_touch_discovers_only_canonical_descendants_of_the_active_directory() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("work");
        let nested = cwd.join("pkg");
        let sibling = root.path().join("other");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&sibling).unwrap();
        fs::write(nested.join("AGENTS.md"), "INSIDE_SCOPE").unwrap();
        fs::write(sibling.join("AGENTS.md"), "SIBLING_SCOPE").unwrap();
        #[cfg(unix)]
        let (alias, outside) = {
            let alias = root.path().join("alias");
            let outside = cwd.join("outside");
            std::os::unix::fs::symlink(&nested, &alias).unwrap();
            std::os::unix::fs::symlink(&sibling, &outside).unwrap();
            (alias, outside)
        };
        #[cfg(not(unix))]
        let (alias, outside) = (
            nested.canonicalize().unwrap(),
            sibling.canonicalize().unwrap(),
        );
        let touches = [alias.join("file.rs"), outside.join("file.rs")];
        let loaded = prepare(
            home.path(),
            &cwd,
            Some(root.path()),
            &config(),
            &[],
            &touches,
        )
        .unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(text(&loaded[0]).contains("INSIDE_SCOPE"));
        assert!(!text(&loaded[0]).contains("SIBLING_SCOPE"));
        let denied = super::prepare(
            home.path(),
            &cwd,
            Some(root.path()),
            &config(),
            &[],
            &touches,
            false,
        )
        .unwrap();
        assert!(denied.is_empty());
    }

    #[test]
    fn identity_matches_js_order_and_budget_changes_supersede_even_an_empty_baseline() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("AGENTS.md"), "first").unwrap();
        let first = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &[],
            &[],
        )
        .unwrap()
        .remove(0);
        assert_eq!(first["source"]["baselineIdentity"],"{\"projectRoot\":\"\",\"projectRootMarkers\":[\".git\"],\"maxBytes\":65536,\"maxSourceBytes\":1048576,\"instructionFileCandidates\":[\"AGENTS.md\",\"CLAUDE.md\"],\"localInstructionFileCandidates\":[\"AGENTS.local.md\",\"CLAUDE.local.md\"],\"workspaceInstructionPaths\":[\".hydra/AGENTS.md\",\".hydra/AGENTS.local.md\"]}");
        let changed = Config::parse(
            &json!({"instructionFileCandidates":[],"localInstructionFileCandidates":[]}),
        )
        .unwrap();
        let replacement = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &changed,
            &[event(&first)],
            &[],
        )
        .unwrap()
        .remove(0);
        assert!(text(&replacement).contains("No workspace instructions are currently active."));
        assert_eq!(replacement["source"]["changes"][0]["action"], "remove");
    }

    #[test]
    fn budget_preserves_specific_content_utf8_and_never_commits_notice_only_versions() {
        let root = tempfile::tempdir().unwrap();
        let candidate = Candidate {
            absolute: root.path().join("AGENTS.md"),
            allowed_root: root.path().to_path_buf(),
            directory: "pkg".into(),
            name: "AGENTS.md".into(),
            display: "pkg/AGENTS.md".into(),
        };
        let file = File {
            candidate,
            content: "\u{1ebf}".repeat(1000),
        };
        let hundred = render(std::slice::from_ref(&file), 100.0, INTRO, None);
        assert_eq!(
            hundred.text,
            "Workspace instruction budget 100 bytes: truncated pkg/AGENTS.md from 3000 to 0 bytes"
        );
        assert!(hundred.represented.is_empty());
        for budget in 1..700 {
            let rendered = render(std::slice::from_ref(&file), budget as f64, INTRO, None);
            assert!(rendered.text.len() <= budget);
            assert!(!rendered.text.contains('\u{fffd}'));
        }
        let home = tempfile::tempdir().unwrap();
        fs::write(root.path().join("AGENTS.md"), "a".repeat(1000)).unwrap();
        let tiny = Config::parse(&json!({"maxBytes":80})).unwrap();
        let first = prepare(home.path(), root.path(), Some(root.path()), &tiny, &[], &[])
            .unwrap()
            .remove(0);
        assert!(first["source"]["changes"].as_array().unwrap().is_empty());
    }

    #[test]
    fn oversized_loaded_group_is_unavailable_and_configuration_candidates_are_normalized() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("AGENTS.md"), "first").unwrap();
        let bounded=Config::parse(&json!({"maxSourceBytes":10,"instructionFileCandidates":["", ".", "..", "x/y", "x\\y", "AGENTS.md"]})).unwrap();
        assert_eq!(bounded.candidates, vec!["AGENTS.md"]);
        let first = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &bounded,
            &[],
            &[],
        )
        .unwrap()
        .remove(0);
        fs::write(root.path().join("AGENTS.md"), "too large to load").unwrap();
        assert!(prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &bounded,
            &[event(&first)],
            &[]
        )
        .unwrap()
        .is_empty());
        assert!(Config::parse(&json!({"maxSourceBytes":0})).is_err());
        assert!(Config::parse(&json!({"maxBytes":0})).unwrap().max_bytes == 0.0);
    }

    #[cfg(unix)]
    #[test]
    fn same_root_file_symlinks_dedup_but_off_root_links_never_read_target_content() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(root.path().join("AGENTS.md"), "safe").unwrap();
        fs::write(
            outside.path().join("secret"),
            "PRIVATE_SECRET_MUST_NOT_LOAD",
        )
        .unwrap();
        std::os::unix::fs::symlink(root.path().join("AGENTS.md"), root.path().join("CLAUDE.md"))
            .unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret"),
            root.path().join("AGENTS.local.md"),
        )
        .unwrap();
        let first = prepare(
            home.path(),
            root.path(),
            Some(root.path()),
            &config(),
            &[],
            &[],
        )
        .unwrap()
        .remove(0);
        assert_eq!(first["source"]["changes"].as_array().unwrap().len(), 1);
        assert!(!text(&first).contains("PRIVATE_SECRET"));
    }
}
