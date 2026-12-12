//! Workspace-relative file and inferred-directory search through managed ripgrep.

use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio::sync::watch;

use super::process;

// A record is one platform path encoded as UTF-8, including its NUL terminator.
const MAX_RECORD_BYTES: usize = 131_073;
const VCS_NAMES: [&str; 6] = [".git", ".svn", ".hg", ".bzr", ".jj", ".sl"];

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub max_results: usize,
    pub max_entries: usize,
    pub grace_ms: u64,
    pub timeout_ms: u64,
    pub stderr_max_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_results: 512,
            max_entries: 100_000,
            grace_ms: 3000,
            timeout_ms: 30_000,
            stderr_max_bytes: 65_536,
        }
    }
}

pub(super) struct Request {
    pub query: String,
    pub excluded_paths: Vec<String>,
    pub include_hidden: bool,
    pub respect_gitignore: bool,
}

impl Request {
    pub fn validate(mut self) -> Result<Self, Error> {
        self.query = self.query.trim().to_owned();
        if self.query.is_empty()
            || self.query.contains('\0')
            || self
                .excluded_paths
                .iter()
                .any(|path| path.is_empty() || path.contains('\0'))
        {
            return Err(Error {
                code: "gateway/bad-request",
                message: "Search requires a nonempty query and valid exclusion paths.",
                details: json!({}),
            });
        }
        Ok(self)
    }
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
    pub details: Value,
}

fn failed() -> Error {
    Error {
        code: "workspace-file/search-failed",
        message: "The Host could not execute its configured ripgrep search.",
        details: json!({}),
    }
}

fn canceled() -> Error {
    Error {
        code: "gateway/cancelled",
        message: "Workspace file search was canceled.",
        details: json!({}),
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    File,
    Directory,
}

#[derive(Serialize)]
pub(super) struct Match {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: Kind,
}

#[derive(Serialize)]
pub(super) struct SearchResult {
    pub matches: Vec<Match>,
    pub truncated: bool,
    pub incomplete: bool,
}

/// Locate an explicit Host executable or a packaged sibling, then trusted absolute PATH entries.
/// A configured but unavailable binary fails this operation while other file services remain usable.
pub(super) fn resolve_executable() -> io::Result<Option<PathBuf>> {
    if let Some(configured) = env::var_os("HYDRA_RIPGREP").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(configured);
        if !path.is_absolute() || !is_executable(&path)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HYDRA_RIPGREP must name an absolute executable",
            ));
        }
        return path.canonicalize().map(Some);
    }
    let current = env::current_exe()?;
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let mut candidates = Vec::new();
    if let Some(parent) = current.parent() {
        candidates.push(parent.join(format!("rg{suffix}")));
        candidates.push(parent.join(format!("resources/rg{suffix}")));
        if let Some(stem) = current.file_stem().and_then(|name| name.to_str()) {
            candidates.push(parent.join(format!("{stem}-rg{suffix}")));
        }
    }
    if let Some(path) = env::var_os("PATH") {
        candidates.extend(
            env::split_paths(&path)
                .filter(|path| path.is_absolute())
                .map(|directory| directory.join(format!("rg{suffix}"))),
        );
    }
    for candidate in candidates {
        if is_executable(&candidate)? {
            return candidate.canonicalize().map(Some);
        }
    }
    Ok(None)
}

fn is_executable(path: &Path) -> io::Result<bool> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(false)
        }
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Ok(false);
        }
    }
    Ok(metadata.is_file())
}

fn exclusion(path: &str) -> String {
    let mut result = String::from("--glob=!");
    if path.contains('/') {
        result.push('/');
    }
    for character in path.chars() {
        if matches!(character, '\\' | '*' | '?' | '[' | ']' | '{' | '}' | '!') {
            result.push('\\');
        }
        result.push(character);
    }
    result
}

fn arguments(request: &Request) -> Vec<String> {
    let mut args = vec![
        "--no-config".into(),
        "--files".into(),
        "--sort=path".into(),
        "--null".into(),
        "--path-separator=/".into(),
    ];
    if request.include_hidden {
        args.push("--hidden".into());
    }
    if !request.respect_gitignore {
        args.push("--no-ignore".into());
    }
    args.extend(
        VCS_NAMES
            .iter()
            .copied()
            .chain(request.excluded_paths.iter().map(String::as_str))
            .map(exclusion),
    );
    args
}

struct Candidate {
    kind: Kind,
    source: String,
}

struct Scan {
    needle: String,
    by_path: bool,
    listed: usize,
    max_entries: usize,
    pending: Vec<u8>,
    matches: BTreeMap<String, Candidate>,
    stopped: bool,
}

impl Scan {
    fn new(request: &Request, limits: Limits) -> Self {
        Self {
            needle: request.query.to_lowercase(),
            by_path: request.query.contains('/'),
            listed: 0,
            max_entries: limits.max_entries,
            pending: Vec::new(),
            matches: BTreeMap::new(),
            stopped: false,
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<(), Error> {
        for byte in bytes {
            if *byte != 0 {
                if self.pending.len() >= MAX_RECORD_BYTES - 1 {
                    return Err(failed());
                }
                self.pending.push(*byte);
                continue;
            }
            if self.listed == self.max_entries {
                self.stopped = true;
                return Ok(());
            }
            let record = std::mem::take(&mut self.pending);
            let path = String::from_utf8(record).map_err(|_| failed())?;
            if path.is_empty()
                || Path::new(&path)
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err(failed());
            }
            self.admit(&path, Kind::File, &path);
            for (end, _) in path.match_indices('/').rev() {
                self.admit(&path[..end], Kind::Directory, &path);
            }
            self.listed += 1;
        }
        Ok(())
    }

    fn admit(&mut self, path: &str, kind: Kind, source: &str) {
        let selected = if self.by_path {
            path
        } else {
            path.rsplit('/').next().unwrap_or(path)
        };
        if selected.to_lowercase().contains(&self.needle) {
            self.matches
                .entry(path.to_owned())
                .or_insert_with(|| Candidate {
                    kind,
                    source: source.to_owned(),
                });
        }
    }

    fn finish(
        self,
        root: PathBuf,
        limits: Limits,
        incomplete: bool,
        cancel: &watch::Receiver<bool>,
    ) -> Result<SearchResult, Error> {
        if !self.pending.is_empty() && !self.stopped {
            return Err(failed());
        }
        let files = WorkspaceFiles::open(root.clone()).map_err(|_| failed())?;
        let mut matches = self.matches.into_iter().collect::<Vec<_>>();
        matches.sort_by(|(left, _), (right, _)| {
            left.bytes()
                .filter(|byte| *byte == b'/')
                .count()
                .cmp(&right.bytes().filter(|byte| *byte == b'/').count())
                .then_with(|| left.cmp(right))
        });
        let mut checked = BTreeMap::new();
        let mut skipped = false;
        let mut selected = Vec::new();
        for (path, candidate) in matches {
            if *cancel.borrow() {
                return Err(canceled());
            }
            let readable = *checked
                .entry(candidate.source.clone())
                .or_insert_with(|| files.stat_confined(&root.join(&candidate.source)).is_ok());
            if !readable {
                skipped = true;
                continue;
            }
            selected.push(Match {
                path,
                kind: candidate.kind,
            });
            if selected.len() > limits.max_results {
                break;
            }
        }
        let truncated = selected.len() > limits.max_results;
        selected.truncate(limits.max_results);
        Ok(SearchResult {
            matches: selected,
            truncated,
            incomplete: incomplete || skipped || self.stopped,
        })
    }
}

/// Enumerate only the bounded rg file set, then validate returned entries through the workspace capability.
pub(super) async fn search(
    root: PathBuf,
    executable: PathBuf,
    request: Request,
    limits: Limits,
    cancel: &watch::Receiver<bool>,
) -> Result<SearchResult, Error> {
    let request = request.validate()?;
    if *cancel.borrow() {
        return Err(canceled());
    }
    if !root.is_absolute() || !executable.is_absolute() {
        return Err(failed());
    }
    let (process, stdin) = process::spawn_interactive(process::Spec {
        program: executable,
        args: arguments(&request),
        cwd: root.clone(),
        env: BTreeMap::new(),
        limits: process::Limits {
            tail_bytes: MAX_RECORD_BYTES.saturating_add(limits.stderr_max_bytes),
            max_spill_bytes: 0,
        },
        grace_ms: limits.grace_ms,
        resource: None,
    })
    .map_err(|_| failed())?;
    drop(stdin);
    let mut scan = Scan::new(&request, limits);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(limits.timeout_ms);
    let operation = async {
        let mut signal = cancel.clone();
        loop {
            let read = process.read_terminal().map_err(|_| failed())?;
            if read.dropped_bytes > 0 { return Err(failed()); }
            scan.feed(&read.stdout)?;
            if scan.stopped { return Ok(true); }
            if let Some(exit) = read.exit {
                return match (exit.code, exit.signal, exit.killed) {
                    (Some(0 | 1), None, false) => Ok(false),
                    (Some(2), None, false) => Ok(true),
                    _ => Err(failed()),
                };
            }
            tokio::select! {
                biased;
                changed = signal.changed() => if changed.is_err() || *signal.borrow() { return Err(canceled()); },
                _ = tokio::time::sleep_until(deadline) => return Err(Error { code:"workspace-file/search-failed", message:"Workspace file search exceeded its deadline.", details:json!({}) }),
                _ = process.terminal_ready() => {},
                _ = process.done() => {},
            }
        }
    }.await;
    let cleanup = process.shutdown().await.map_err(|_| failed());
    let incomplete = match operation {
        Ok(incomplete) => {
            cleanup?;
            incomplete
        }
        Err(error) => {
            cleanup?;
            return Err(error);
        }
    };
    if *cancel.borrow() {
        return Err(canceled());
    }
    let signal = cancel.clone();
    tokio::task::spawn_blocking(move || scan.finish(root, limits, incomplete, &signal))
        .await
        .map_err(|_| failed())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(query: &str) -> Request {
        Request {
            query: query.into(),
            excluded_paths: Vec::new(),
            include_hidden: true,
            respect_gitignore: false,
        }
    }

    #[test]
    fn exclusions_are_literal_and_global_vcs_filters_survive_hidden_search() {
        let mut search = request("file");
        search.excluded_paths = vec!["root/a[1]*!?.txt".into(), "local?".into()];
        let args = arguments(&search);
        assert!(args.contains(&"--glob=!/root/a\\[1\\]\\*\\!\\?.txt".into()));
        assert!(args.contains(&"--glob=!local\\?".into()));
        assert!(args.contains(&"--glob=!.git".into()));
        assert!(args.contains(&"--no-ignore".into()));
        assert!(request(" ").validate().is_err());
    }

    #[test]
    fn bounded_search_infers_directories_and_validates_their_contributing_files() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("one/target/nested")).unwrap();
        fs::write(root.path().join("one/target/nested/file.txt"), b"sample").unwrap();
        fs::write(root.path().join("target.txt"), b"sample").unwrap();
        let limits = Limits {
            max_results: 1,
            max_entries: 2,
            ..Limits::default()
        };
        let mut scan = Scan::new(&request("target"), limits);
        scan.feed(b"one/target/nested/file.txt\0target.txt\0overflow.txt\0")
            .unwrap();
        let (_sender, cancel) = watch::channel(false);
        let result = scan
            .finish(root.path().to_owned(), limits, false, &cancel)
            .unwrap();
        assert_eq!(
            json!(result),
            json!({"matches":[{"path":"target.txt","type":"file"}],"truncated":true,"incomplete":true})
        );
        let mut scan = Scan::new(&request("one/target"), Limits::default());
        scan.feed(b"one/target/nested/file.txt\0").unwrap();
        let result = scan
            .finish(root.path().to_owned(), Limits::default(), false, &cancel)
            .unwrap();
        assert_eq!(result.matches[0].path, "one/target");
        assert!(matches!(result.matches[0].kind, Kind::Directory));
    }

    #[test]
    fn search_never_returns_linked_or_disappeared_contributors() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.txt");
        fs::write(&source, b"private").unwrap();
        fs::hard_link(&source, root.path().join("linked.txt")).unwrap();
        let mut scan = Scan::new(&request("txt"), Limits::default());
        scan.feed(b"linked.txt\0missing.txt\0").unwrap();
        let (_sender, cancel) = watch::channel(false);
        let result = scan
            .finish(root.path().to_owned(), Limits::default(), false, &cancel)
            .unwrap();
        assert!(result.matches.is_empty());
        assert!(result.incomplete);
    }
}
