//! Read-only Git comparisons rooted at a session's saved working directory.

use hydra_desktop_rust::files::{FileSnapshot, WorkspaceFiles};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use similar::TextDiff;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{timeout_at, Instant},
};

use super::{fs_tools, workspace};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_SCAN_BYTES: usize = 64 * 1024 * 1024;
const MAX_FILES: usize = 500;
const DEADLINE: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Request {
    pub session_id: String,
    mode: Mode,
    r#ref: Option<String>,
    #[serde(default)]
    full_context: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Uncommitted,
    Unstaged,
    Staged,
    Committed,
    Branch,
}

impl Request {
    pub fn parse(payload: &Value) -> Option<Self> {
        if payload.get("ref").is_some_and(|value| !value.is_string()) {
            return None;
        }
        let request: Self = serde_json::from_value(payload.clone()).ok()?;
        if request.session_id.is_empty()
            || request.r#ref.as_ref().is_some_and(|reference| {
                reference.is_empty()
                    || reference.len() > 1024
                    || reference.starts_with('-')
                    || reference.chars().any(char::is_control)
            })
        {
            return None;
        }
        Some(request)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    workspace: String,
    repository: Option<String>,
    branch: Option<String>,
    branches: Vec<String>,
    commits: Vec<Commit>,
    mode: Mode,
    base_ref: Option<String>,
    files: Vec<ReviewFile>,
    truncated: bool,
}

#[derive(Serialize)]
struct Commit {
    oid: String,
    subject: String,
}

#[derive(Serialize)]
struct ReviewFile {
    path: String,
    status: Status,
    additions: usize,
    deletions: usize,
    binary: bool,
    truncated: bool,
    patch: Option<String>,
    hunks: Vec<Hunk>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Added,
    Modified,
    Deleted,
}

#[derive(Serialize)]
struct Hunk {
    header: String,
    lines: Vec<String>,
}

struct Git {
    executable: PathBuf,
    workspace: String,
    deadline: Instant,
}

#[derive(Clone)]
struct Blob {
    oid: String,
    mode: String,
}

type Inventory = BTreeMap<String, Blob>;

struct Candidate {
    path: String,
    before: Option<Blob>,
    after: Option<FileSnapshot>,
    status: Status,
    binary: bool,
    truncated: bool,
    mode_changes: bool,
}

pub(super) async fn read(profile: &Path, cwd: &str, request: Request) -> io::Result<Value> {
    let deadline = Instant::now() + DEADLINE;
    let profile = profile.to_owned();
    let cwd = cwd.to_owned();
    let (workspace, executable) = tokio::task::spawn_blocking(move || {
        let workspace = workspace::canonical_directory(Path::new(&cwd))?;
        if !fs_tools::accessible_root(&profile, Path::new(&workspace))? {
            return Err(problem(
                "The session workspace contains protected Host data",
            ));
        }
        // Walk the recorded path without following a substituted directory link.
        WorkspaceFiles::open(PathBuf::from(&cwd))?;
        Ok::<_, io::Error>((workspace, git_executable()?))
    })
    .await??;
    let git = Git {
        workspace: workspace.clone(),
        executable,
        deadline,
    };
    let top = git
        .optional("rev-parse", &["--show-toplevel"], Failure::NotRepository)
        .await?;
    let mut review = Review {
        workspace,
        repository: top.map(|top| top.trim().into()),
        branch: None,
        branches: Vec::new(),
        commits: Vec::new(),
        mode: request.mode,
        base_ref: None,
        files: Vec::new(),
        truncated: false,
    };
    if review.repository.is_none() {
        return bounded(review);
    }
    review.branch = git
        .optional(
            "symbolic-ref",
            &["--quiet", "--short", "HEAD"],
            Failure::Code(1),
        )
        .await?
        .map(|branch| branch.trim().into());
    review.branches = git
        .text(
            "for-each-ref",
            &["--format=%(refname)", "refs/heads", "refs/remotes"],
        )
        .await?
        .lines()
        .map(str::to_owned)
        .collect();
    let head = git
        .optional(
            "rev-parse",
            &["--verify", "--quiet", "HEAD"],
            Failure::Code(1),
        )
        .await?
        .map(oid_from_text)
        .transpose()?;
    if head.is_some() {
        review.commits = git
            .text(
                "log",
                &[
                    "-n",
                    "50",
                    "--encoding=UTF-8",
                    "--format=%H%x09%s",
                    "--",
                    ".",
                ],
            )
            .await?
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(oid, subject)| Commit {
                oid: oid.into(),
                subject: subject.into(),
            })
            .collect();
    }
    match request.mode {
        Mode::Uncommitted | Mode::Unstaged => {
            let (files, truncated) = working(&git, &request, head.as_deref()).await?;
            review.files = files;
            review.truncated = truncated;
        }
        Mode::Staged | Mode::Committed | Mode::Branch => {
            let args = match request.mode {
                Mode::Staged => vec!["diff".into(), "--cached".into()],
                Mode::Committed => {
                    let head = head
                        .as_deref()
                        .ok_or_else(|| problem("This repository has no commits to review"))?;
                    let commit = git
                        .resolve(request.r#ref.as_deref().unwrap_or(head))
                        .await?;
                    review.base_ref = Some(request.r#ref.unwrap_or_else(|| commit.clone()));
                    let parents = git
                        .text("rev-list", &["--parents", "-n", "1", &commit])
                        .await?;
                    if let Some(parent) = parents.split_whitespace().nth(1) {
                        vec!["diff".into(), oid_from_text(parent.into())?, commit]
                    } else {
                        vec![
                            "diff-tree".into(),
                            "--root".into(),
                            "--no-commit-id".into(),
                            "-r".into(),
                            commit,
                        ]
                    }
                }
                Mode::Branch => {
                    let head =
                        head.ok_or_else(|| problem("This repository has no commits to compare"))?;
                    let reference = match (request.r#ref, review.branch.as_deref()) {
                        (Some(reference), _) => reference,
                        (None, Some(branch)) => git
                            .text(
                                "for-each-ref",
                                &["--format=%(upstream)", &format!("refs/heads/{branch}")],
                            )
                            .await?
                            .trim()
                            .to_owned(),
                        (None, None) => String::new(),
                    };
                    if reference.is_empty() {
                        return Err(problem("Select a base branch for this comparison"));
                    }
                    let base = git.resolve(&reference).await?;
                    let merge_base = oid_from_text(git.text("merge-base", &[&base, &head]).await?)?;
                    review.base_ref = Some(reference);
                    vec!["diff".into(), merge_base, head]
                }
                _ => unreachable!(),
            };
            let (files, truncated) = object_diff(&git, args, request.full_context).await?;
            review.files = files;
            review.truncated = truncated;
        }
    }
    bounded(review)
}

fn bounded(review: Review) -> io::Result<Value> {
    let serialized = serde_json::to_vec(&review)?;
    if serialized.len() > MAX_BYTES {
        return Err(byte_limit());
    }
    Ok(serde_json::to_value(review)?)
}

impl Git {
    async fn text(&self, command: &str, args: &[&str]) -> io::Result<String> {
        self.optional(command, args, Failure::None)
            .await?
            .ok_or_else(git_failed)
    }

    async fn optional(
        &self,
        command: &str,
        args: &[&str],
        allowed: Failure,
    ) -> io::Result<Option<String>> {
        let output = self.run(command, args, None, allowed).await?;
        output
            .map(|output| {
                String::from_utf8(output).map_err(|_| problem("Git returned invalid UTF-8"))
            })
            .transpose()
    }

    async fn resolve(&self, reference: &str) -> io::Result<String> {
        oid_from_text(
            self.text(
                "rev-parse",
                &[
                    "--verify",
                    "--end-of-options",
                    &format!("{reference}^{{commit}}"),
                ],
            )
            .await?,
        )
    }

    async fn run(
        &self,
        command: &str,
        args: &[&str],
        input: Option<&[u8]>,
        allowed: Failure,
    ) -> io::Result<Option<Vec<u8>>> {
        if Instant::now() >= self.deadline {
            return Err(timeout_error());
        }
        let mut process = Command::new(&self.executable);
        process
            .args([
                "--no-pager",
                "--no-optional-locks",
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(["-C", &self.workspace, command])
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, _) in env::vars_os() {
            let label = key.to_string_lossy().to_ascii_uppercase();
            if label.starts_with("GIT_")
                || label.starts_with("HYDRA_")
                || ["SECRET", "KEY", "TOKEN", "PASSWORD"]
                    .iter()
                    .any(|part| label.contains(part))
            {
                process.env_remove(key);
            }
        }
        process
            .env("LC_ALL", "C")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1");
        let mut process = CommandWrap::from(process);
        #[cfg(windows)]
        process
            .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
            .wrap(process_wrap::tokio::JobObject);
        #[cfg(unix)]
        process.wrap(process_wrap::tokio::ProcessGroup::leader());
        process.wrap(KillOnDrop);
        let process = process.spawn().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                problem("Git is not installed on the session host")
            } else {
                git_failed()
            }
        })?;
        let mut process = Running(Some(process));
        let child = process.0.as_mut().expect("Git process is running");
        let stdout = child
            .inner_mut()
            .stdout()
            .take()
            .expect("Git stdout is piped");
        let stderr = child
            .inner_mut()
            .stderr()
            .take()
            .expect("Git stderr is piped");
        let stdin = child.inner_mut().stdin().take();
        let feed = async {
            if let Some((mut stdin, input)) = stdin.zip(input) {
                stdin.write_all(input).await?;
                stdin.shutdown().await?;
            }
            Ok::<_, io::Error>(())
        };
        let completed = timeout_at(self.deadline, async {
            let (stdout, stderr, (), status) = tokio::try_join!(
                read_output(stdout, MAX_BYTES),
                read_output(stderr, 64 * 1024),
                feed,
                child.wait()
            )?;
            Ok::<_, io::Error>((status, stdout, stderr))
        })
        .await;
        let (status, stdout, stderr) = match completed.unwrap_or_else(|_| Err(timeout_error())) {
            Ok(result) => {
                process.0.take();
                result
            }
            Err(error) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                process.0.take();
                return Err(error);
            }
        };
        if status.success() {
            return Ok(Some(stdout));
        }
        let tolerated = match allowed {
            Failure::None => false,
            Failure::Code(code) => status.code() == Some(code),
            Failure::NotRepository => {
                String::from_utf8_lossy(&stderr).contains("not a git repository")
            }
        };
        if tolerated {
            Ok(None)
        } else {
            Err(git_failed())
        }
    }
}

struct Running(Option<Box<dyn ChildWrapper>>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.start_kill();
        }
    }
}

enum Failure {
    None,
    Code(i32),
    NotRepository,
}

async fn read_output(reader: impl AsyncRead + Unpin, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(byte_limit());
    }
    Ok(bytes)
}

fn git_executable() -> io::Result<PathBuf> {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .and_then(|candidate| fs::canonicalize(candidate).ok())
        .ok_or_else(|| problem("Git is not installed on the session host"))
}

fn oid_from_text(text: String) -> io::Result<String> {
    let oid = text.trim();
    if matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(oid.into())
    } else {
        Err(problem("Git returned an invalid object identifier"))
    }
}

fn problem(message: &'static str) -> io::Error {
    io::Error::other(message)
}
fn git_failed() -> io::Error {
    problem(
        "Git could not read this comparison. Check the selected reference and repository access.",
    )
}
fn byte_limit() -> io::Error {
    problem("Diff exceeds the configured review byte limit")
}
fn timeout_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Git review timed out")
}

async fn object_diff(
    git: &Git,
    mut args: Vec<String>,
    full: bool,
) -> io::Result<(Vec<ReviewFile>, bool)> {
    let command = args.remove(0);
    let context = format!("--unified={}", if full { MAX_BYTES } else { 3 });
    let args: Vec<_> = args
        .iter()
        .map(String::as_str)
        .chain([
            "--relative",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--ignore-submodules=all",
            "--raw",
            "-z",
            "--patch",
            &context,
            "--",
            ".",
        ])
        .collect();
    let output = git
        .run(&command, &args, None, Failure::None)
        .await?
        .ok_or_else(git_failed)?;
    if output.is_empty() {
        return Ok((Vec::new(), false));
    }
    let separator = output
        .windows(2)
        .position(|window| window == b"\0\0")
        .ok_or_else(|| problem("Git returned an unsupported diff format"))?;
    let fields: Vec<_> = output[..separator].split(|byte| *byte == 0).collect();
    let patch = &output[separator + 2..];
    const PATCH_START: &[u8] = b"diff --git ";
    let starts = patch
        .windows(PATCH_START.len())
        .enumerate()
        .filter_map(|(at, bytes)| {
            (bytes == PATCH_START && (at == 0 || patch[at - 1] == b'\n')).then_some(at)
        })
        .chain(std::iter::once(patch.len()))
        .collect::<Vec<_>>();
    let total = starts.len().saturating_sub(1);
    if fields.len() != total * 2 {
        return Err(problem(
            "Resolve merge conflicts before reviewing this comparison",
        ));
    }
    let files = fields
        .chunks_exact(2)
        .zip(starts.windows(2))
        .take(MAX_FILES)
        .map(|(fields, offsets)| {
            let status = match fields[0].last() {
                Some(b'A') => Status::Added,
                Some(b'D') => Status::Deleted,
                _ => Status::Modified,
            };
            let path = git_path(std::str::from_utf8(fields[1]).map_err(|_| git_failed())?)?;
            let bytes = &patch[offsets[0]..offsets[1]];
            Ok(match std::str::from_utf8(bytes) {
                Ok(text) => parse_patch(path, status, text.into()),
                Err(_) => unavailable(path, status, true, false),
            })
        })
        .collect::<io::Result<_>>()?;
    Ok((files, total > MAX_FILES))
}

fn parse_patch(path: String, status: Status, patch: String) -> ReviewFile {
    let mut additions = 0;
    let mut deletions = 0;
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut binary = false;
    for line in patch.split_terminator('\n') {
        if line.starts_with("@@ ") {
            hunks.push(Hunk {
                header: line.to_owned(),
                lines: Vec::new(),
            });
        } else if let Some(hunk) = hunks.last_mut() {
            if line.starts_with(['+', '-', ' ', '\\']) {
                additions += usize::from(line.starts_with('+'));
                deletions += usize::from(line.starts_with('-'));
                hunk.lines.push(line.into());
            }
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            binary = true;
        }
    }
    ReviewFile {
        path,
        status,
        additions,
        deletions,
        binary,
        truncated: false,
        patch: (!binary).then_some(patch),
        hunks,
    }
}

async fn working(
    git: &Git,
    request: &Request,
    head: Option<&str>,
) -> io::Result<(Vec<ReviewFile>, bool)> {
    let index = inventory(
        &git.text("ls-files", &["--stage", "-z", "--", "."]).await?,
        false,
    )?;
    let baseline = match (request.mode, head) {
        (Mode::Uncommitted, Some(head)) => inventory(
            &git.text("ls-tree", &["-r", "-z", head, "--", "."]).await?,
            true,
        )?,
        (Mode::Uncommitted, None) => BTreeMap::new(),
        _ => index.clone(),
    };
    let untracked = git
        .text(
            "ls-files",
            &["--others", "--exclude-standard", "-z", "--", "."],
        )
        .await?;
    let untracked = untracked
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(git_path)
        .collect::<io::Result<BTreeSet<_>>>()?;
    let autocrlf = git
        .optional("config", &["--get", "core.autocrlf"], Failure::Code(1))
        .await?
        .is_some_and(|value| matches!(value.trim(), "true" | "input"));
    let filemode = git
        .optional(
            "config",
            &["--bool", "--get", "core.filemode"],
            Failure::Code(1),
        )
        .await?
        .map_or(!cfg!(windows), |value| value.trim() == "true");
    let root = git.workspace.clone();
    let deadline = git.deadline;
    let (candidates, mut truncated) = tokio::task::spawn_blocking(move || {
        scan(
            &root, baseline, index, untracked, autocrlf, filemode, deadline,
        )
    })
    .await??;
    let known = blobs(git, &candidates).await?;
    let mut files = Vec::new();
    let mut bytes = MAX_BYTES;
    for item in candidates {
        let before = item
            .before
            .as_ref()
            .and_then(|blob| known.get(&blob.oid))
            .map(Vec::as_slice);
        let file = render(item, before, request.full_context);
        let cost = serde_json::to_vec(&file)?.len();
        if cost > bytes {
            truncated = true;
            break;
        }
        bytes -= cost;
        files.push(file);
    }
    Ok((files, truncated))
}

fn inventory(output: &str, tree: bool) -> io::Result<Inventory> {
    let mut files = BTreeMap::new();
    for entry in output.split_terminator('\0') {
        let (info, path) = entry.split_once('\t').ok_or_else(git_failed)?;
        let mut parts = info.split(' ');
        let mode = parts.next().ok_or_else(git_failed)?;
        let second = parts.next().ok_or_else(git_failed)?;
        let third = parts.next().ok_or_else(git_failed)?;
        if !tree && third != "0" {
            return Err(problem(
                "Resolve merge conflicts before reviewing this comparison",
            ));
        }
        let oid = oid_from_text(if tree { third } else { second }.into())?;
        let path = git_path(path)?;
        files.insert(
            path,
            Blob {
                oid,
                mode: mode.into(),
            },
        );
    }
    Ok(files)
}

fn scan(
    root: &str,
    mut baseline: Inventory,
    index: Inventory,
    untracked: BTreeSet<String>,
    autocrlf: bool,
    filemode: bool,
    deadline: Instant,
) -> io::Result<(Vec<Candidate>, bool)> {
    let workspace = WorkspaceFiles::open(root.into())?;
    let mut inventory = BTreeSet::new();
    inventory.extend(index.keys().cloned());
    inventory.extend(baseline.keys().cloned());
    let tracked = inventory.into_iter().map(|path| (path, true));
    let added = untracked.into_iter().map(|path| (path, false));
    let mut files = Vec::new();
    let mut remaining = MAX_SCAN_BYTES;
    let mut truncated = false;
    for (path, tracked) in tracked.chain(added) {
        if Instant::now() >= deadline {
            return Err(timeout_error());
        }
        if files.len() == MAX_FILES || remaining == 0 {
            truncated = true;
            break;
        }
        let before = tracked.then(|| baseline.remove(&path)).flatten();
        let indexed = tracked && index.contains_key(&path);
        let mode = index.get(&path).filter(|_| indexed).or(before.as_ref());
        if mode.is_some_and(|blob| blob.mode == "160000") {
            continue;
        }
        if mode.is_some_and(|blob| blob.mode == "120000") {
            truncated = true;
            continue;
        }
        let status = if before.is_some() {
            Status::Modified
        } else {
            Status::Added
        };
        let mut after = None;
        if !tracked || indexed {
            let limit = remaining.min(MAX_BYTES);
            match workspace.snapshot(&workspace.root.join(&path), limit) {
                Ok(read) => after = read,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::InvalidInput | io::ErrorKind::PermissionDenied
                    ) =>
                {
                    if !tracked {
                        files.push(Candidate {
                            path,
                            before,
                            after,
                            status,
                            binary: error.kind() == io::ErrorKind::PermissionDenied,
                            truncated: error.kind() == io::ErrorKind::InvalidInput,
                            mode_changes: false,
                        });
                    } else {
                        truncated = true;
                    }
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        let mut mode_changes = false;
        if let Some(file) = &mut after {
            remaining -= file.bytes.len();
            if let Some(blob) = &before {
                mode_changes = filemode && (blob.mode == "100755") != file.executable;
                if !mode_changes && same_blob(&blob.oid, &file.bytes) {
                    continue;
                }
                if autocrlf && file.bytes.contains(&b'\r') {
                    if let Some(text) = to_text(&file.bytes) {
                        file.bytes = text.replace("\r\n", "\n").into_bytes();
                        if !mode_changes && same_blob(&blob.oid, &file.bytes) {
                            continue;
                        }
                    }
                }
            }
        }
        let status = match (before.is_some(), after.is_some()) {
            (false, false) => continue,
            (true, false) => Status::Deleted,
            _ => status,
        };
        files.push(Candidate {
            path,
            before,
            after,
            status,
            binary: false,
            truncated: false,
            mode_changes,
        });
    }
    Ok((files, truncated))
}

fn same_blob(oid: &str, bytes: &[u8]) -> bool {
    let header = format!("blob {}\0", bytes.len());
    let hashed = if oid.len() == 40 {
        let mut hash = sha1::Sha1::new();
        hash.update(header);
        hash.update(bytes);
        hash.finalize().to_vec()
    } else {
        let mut hash = Sha256::new();
        hash.update(header);
        hash.update(bytes);
        hash.finalize().to_vec()
    };
    hashed
        .iter()
        .zip(oid.as_bytes().chunks_exact(2))
        .all(|(byte, hex)| {
            let hex = std::str::from_utf8(hex).expect("a Git object id is ASCII");
            u8::from_str_radix(hex, 16).is_ok_and(|value| value == *byte)
        })
}

async fn blobs(git: &Git, candidates: &[Candidate]) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let unique = candidates
        .iter()
        .filter_map(|file| file.before.as_ref().map(|blob| blob.oid.as_str()))
        .collect::<BTreeSet<_>>();
    if unique.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids = unique.iter().copied().collect::<Vec<_>>().join("\n") + "\n";
    let output = git
        .run(
            "cat-file",
            &["--batch-check"],
            Some(ids.as_bytes()),
            Failure::None,
        )
        .await?
        .ok_or_else(git_failed)?;
    let info = std::str::from_utf8(&output).map_err(|_| git_failed())?;
    let mut remaining = MAX_BYTES;
    let mut chosen = String::new();
    for line in info.lines() {
        let (oid, size) = blob_header(line)?;
        if !unique.contains(oid) {
            return Err(git_failed());
        }
        if let Some(cost) = size
            .checked_add(line.len() + 2)
            .filter(|cost| *cost <= remaining)
        {
            chosen.push_str(oid);
            chosen.push('\n');
            remaining -= cost;
        }
    }
    if chosen.is_empty() {
        return Ok(BTreeMap::new());
    }
    let output = git
        .run(
            "cat-file",
            &["--batch"],
            Some(chosen.as_bytes()),
            Failure::None,
        )
        .await?
        .ok_or_else(git_failed)?;
    let mut output = output.as_slice();
    let mut blobs = BTreeMap::new();
    for expected in chosen.lines() {
        let line = output
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(git_failed)?;
        let (oid, size) =
            blob_header(std::str::from_utf8(&output[..line]).map_err(|_| git_failed())?)?;
        output = &output[line + 1..];
        if oid != expected || output.get(size) != Some(&b'\n') {
            return Err(git_failed());
        }
        blobs.insert(oid.into(), output[..size].to_vec());
        output = &output[size + 1..];
    }
    if !output.is_empty() {
        return Err(git_failed());
    }
    Ok(blobs)
}

fn blob_header(line: &str) -> io::Result<(&str, usize)> {
    let mut fields = line.split_whitespace();
    let oid = fields.next().ok_or_else(git_failed)?;
    if fields.next() != Some("blob") {
        return Err(git_failed());
    }
    let size = fields
        .next()
        .and_then(|size| size.parse().ok())
        .ok_or_else(git_failed)?;
    Ok((oid, size))
}

fn render(file: Candidate, before: Option<&[u8]>, full: bool) -> ReviewFile {
    let empty = |binary, truncated| unavailable(file.path.clone(), file.status, binary, truncated);
    if file.binary || file.truncated || (file.before.is_some() && before.is_none()) {
        return empty(
            file.binary,
            file.truncated || (file.before.is_some() && before.is_none()),
        );
    }
    let after = file
        .after
        .as_ref()
        .map_or(&[][..], |snapshot| &snapshot.bytes);
    let before = before.unwrap_or(&[]);
    let Some(old) = to_text(before) else {
        return empty(true, false);
    };
    let Some(new) = to_text(after) else {
        return empty(true, false);
    };
    if old
        .lines()
        .count()
        .saturating_mul(new.lines().count())
        .max(old.len().max(new.len()))
        > MAX_BYTES
    {
        return empty(false, true);
    }
    let old_name = patch_path('a', &file.path);
    let new_name = patch_path('b', &file.path);
    let mut patch = format!("diff --git {old_name} {new_name}\n");
    let new_mode = if file.after.as_ref().is_some_and(|file| file.executable) {
        "100755"
    } else {
        "100644"
    };
    match file.status {
        Status::Added => patch += &format!("new file mode {new_mode}\n"),
        Status::Deleted => {
            patch += &format!("deleted file mode {}\n", file.before.as_ref().unwrap().mode)
        }
        Status::Modified if file.mode_changes => {
            patch += &format!(
                "old mode {}\nnew mode {new_mode}\n",
                file.before.as_ref().unwrap().mode
            )
        }
        Status::Modified => {}
    }
    if old != new {
        let old_path = if file.before.is_none() {
            "/dev/null"
        } else {
            &old_name
        };
        let new_path = if file.after.is_none() {
            "/dev/null"
        } else {
            &new_name
        };
        let diff = TextDiff::from_lines(old, new);
        patch += &diff
            .unified_diff()
            .context_radius(if full { MAX_BYTES } else { 3 })
            .header(old_path, new_path)
            .to_string();
    }
    parse_patch(file.path, file.status, patch)
}

fn unavailable(path: String, status: Status, binary: bool, truncated: bool) -> ReviewFile {
    ReviewFile {
        path,
        status,
        additions: 0,
        deletions: 0,
        binary,
        truncated,
        patch: None,
        hunks: Vec::new(),
    }
}

fn to_text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

fn git_path(path: &str) -> io::Result<String> {
    if path.is_empty()
        || path.contains('\\')
        || !Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(problem("Git returned a path outside the session workspace"));
    }
    Ok(path.into())
}

fn patch_path(prefix: char, path: &str) -> String {
    let mut quoted = format!("\"{prefix}/");
    for byte in path.bytes() {
        match byte {
            b'\\' => quoted.push_str("\\\\"),
            b'"' => quoted.push_str("\\\""),
            b' '..=b'~' => quoted.push(char::from(byte)),
            _ => quoted.push_str(&format!("\\{byte:03o}")),
        }
    }
    quoted.push('"');
    quoted
}
