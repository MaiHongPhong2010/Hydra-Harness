//! Hidden, owned Git worktrees with a stable copy of the source's uncommitted files.

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use hydra_desktop_rust::files::WorkspaceFiles;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const PATCH_BYTES: usize = 16 * 1024 * 1024;
const LIST_BYTES: usize = 1024 * 1024;

/// Non-repository folders retain their canonical cwd; repositories receive a distinct checkout.
pub(in super::super) async fn checkout(
    profile: &Path,
    cwd: &str,
    session: &str,
    closing: &AtomicBool,
) -> io::Result<Option<String>> {
    let source = Path::new(cwd);
    if !source
        .ancestors()
        .any(|parent| parent.join(".git").exists())
    {
        return Ok(None);
    }
    let executable = git_executable()?;
    let profile = PathBuf::from(super::super::workspace::canonical_directory(profile)?);
    let hooks = PathBuf::from(if cfg!(windows) { "NUL" } else { "/dev/null" });
    let mut git = Git {
        executable,
        cwd: source.to_path_buf(),
        hooks,
        overrides: Vec::new(),
        closing,
    };
    let root_text = String::from_utf8(
        git.run(&["rev-parse", "--show-toplevel"], None, LIST_BYTES)
            .await?,
    )
    .map_err(|_| problem("Git returned a non-UTF-8 repository path."))?;
    let source_root = PathBuf::from(super::super::workspace::canonical_directory(Path::new(
        root_text.trim_end_matches(['\r', '\n']),
    ))?);
    if !super::super::fs_tools::accessible_root(&profile, &source_root)? {
        return Err(problem(
            "The repository contains private Host data and cannot be copied into a fork checkout.",
        ));
    }
    let source_cwd = PathBuf::from(super::super::workspace::canonical_directory(source)?);
    let relative = source_cwd
        .strip_prefix(&source_root)
        .map_err(|_| problem("The source working directory left its repository."))?
        .to_path_buf();
    let root = profile.join("worktrees");
    match fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(problem(
                "The managed worktree directory is not a regular directory.",
            ))
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&root)?,
        Err(error) => return Err(error),
    }
    let resolved_root = PathBuf::from(super::super::workspace::canonical_directory(&root)?);
    if resolved_root.parent() != Some(profile.as_path()) {
        return Err(problem("The managed worktree directory left its profile."));
    }
    git.cwd = source_root.clone();
    let configured = git
        .optional(
            &[
                "config",
                "--name-only",
                "--get-regexp",
                r"^filter\..*\.(process|smudge|clean|required)$",
            ],
            LIST_BYTES,
        )
        .await?;
    if let Some(configured) = configured {
        let configured = std::str::from_utf8(&configured)
            .map_err(|_| problem("Git filter names are not UTF-8."))?;
        for name in configured.lines() {
            if !name.starts_with("filter.") || name.bytes().any(|byte| byte.is_ascii_control()) {
                return Err(problem("Git returned an invalid filter name."));
            }
            let value = if name.ends_with(".required") {
                "false"
            } else {
                ""
            };
            git.overrides.push(format!("{name}={value}"));
        }
    }
    let head = git
        .run(&["rev-parse", "--verify", "HEAD"], None, LIST_BYTES)
        .await?;
    let head = std::str::from_utf8(&head)
        .map_err(|_| problem("Git returned an invalid commit."))?
        .trim()
        .to_owned();
    if !matches!(head.len(), 40 | 64) || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(problem("Git returned an invalid commit."));
    }
    let patch = git
        .run(
            &[
                "diff",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                "HEAD",
                "--",
            ],
            None,
            PATCH_BYTES,
        )
        .await?;
    let untracked = git
        .run(
            &["ls-files", "--others", "--exclude-standard", "-z"],
            None,
            LIST_BYTES,
        )
        .await?;
    let files = WorkspaceFiles::open(source_root.clone())?;
    let mut copied = BTreeMap::new();
    let mut total = patch.len();
    for name in untracked
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let name =
            std::str::from_utf8(name).map_err(|_| problem("An untracked path is not UTF-8."))?;
        let path = Path::new(name);
        if path.is_absolute()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(problem("Git returned an invalid untracked path."));
        }
        let snapshot = files
            .snapshot(&source_root.join(path), PATCH_BYTES)?
            .ok_or_else(|| problem("An untracked file changed before the fork."))?;
        total = total
            .checked_add(snapshot.bytes.len())
            .filter(|total| *total <= PATCH_BYTES)
            .ok_or_else(|| problem("Uncommitted files exceed the fork transfer limit."))?;
        copied.insert(path.to_path_buf(), snapshot.bytes);
    }
    let destination = root.join(session);
    if destination.exists() {
        return Err(problem("The managed checkout already exists."));
    }
    let destination_text = destination
        .to_str()
        .ok_or_else(|| problem("The managed checkout path is not UTF-8."))?;
    git.run(
        &["worktree", "add", "--detach", "--", destination_text, &head],
        None,
        LIST_BYTES,
    )
    .await?;
    let mut target = Git {
        executable: git.executable.clone(),
        cwd: destination.clone(),
        hooks: git.hooks.clone(),
        overrides: git.overrides.clone(),
        closing,
    };
    if !patch.is_empty() {
        target
            .run(
                &["apply", "--binary", "--whitespace=nowarn", "-"],
                Some(&patch),
                LIST_BYTES,
            )
            .await?;
    }
    let target_files = WorkspaceFiles::open(destination.clone())?;
    let target_directory = Dir::open_ambient_dir(&destination, ambient_authority())?;
    for (path, bytes) in &copied {
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        if !parent.as_os_str().is_empty() {
            target_directory.create_dir_all(parent)?;
        }
        let mut output =
            target_directory.open_with(path, OpenOptions::new().write(true).create_new(true))?;
        std::io::Write::write_all(&mut output, bytes)?;
        output.sync_all()?;
        let path = destination.join(path);
        if target_files
            .snapshot(&path, PATCH_BYTES)?
            .is_none_or(|file| file.bytes != *bytes)
        {
            return Err(problem("An untracked file changed while copying the fork."));
        }
    }
    let observed_head = git
        .run(&["rev-parse", "--verify", "HEAD"], None, LIST_BYTES)
        .await?;
    if std::str::from_utf8(&observed_head)
        .map_err(|_| problem("Git returned an invalid commit."))?
        .trim()
        != head
    {
        return Err(problem("The source commit changed while forking."));
    }
    if git
        .run(
            &[
                "diff",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                "HEAD",
                "--",
            ],
            None,
            PATCH_BYTES,
        )
        .await?
        != patch
        || git
            .run(
                &["ls-files", "--others", "--exclude-standard", "-z"],
                None,
                LIST_BYTES,
            )
            .await?
            != untracked
    {
        return Err(problem("The source files changed while forking."));
    }
    for (path, bytes) in &copied {
        if files
            .snapshot(&source_root.join(path), PATCH_BYTES)?
            .is_none_or(|file| file.bytes != *bytes)
        {
            return Err(problem("An untracked source file changed while forking."));
        }
    }
    Ok(Some(super::super::workspace::canonical_directory(
        &destination.join(relative),
    )?))
}

struct Git<'a> {
    executable: PathBuf,
    cwd: PathBuf,
    hooks: PathBuf,
    overrides: Vec<String>,
    closing: &'a AtomicBool,
}

impl Git<'_> {
    async fn run(
        &mut self,
        args: &[&str],
        input: Option<&[u8]>,
        limit: usize,
    ) -> io::Result<Vec<u8>> {
        self.execute(args, input, limit, false)
            .await?
            .ok_or_else(|| problem("Git could not prepare the fork checkout."))
    }
    async fn optional(&mut self, args: &[&str], limit: usize) -> io::Result<Option<Vec<u8>>> {
        self.execute(args, None, limit, true).await
    }
    async fn execute(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        limit: usize,
        allow_one: bool,
    ) -> io::Result<Option<Vec<u8>>> {
        if self.closing.load(Ordering::Relaxed) {
            return Err(problem("Fork cancelled during Host shutdown."));
        }
        let mut command = Command::new(&self.executable);
        command
            .args([
                "--no-pager",
                "--no-optional-locks",
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.sparseCheckout=false",
                "-c",
            ])
            .arg(format!("core.hooksPath={}", self.hooks.display()));
        for item in &self.overrides {
            command.arg("-c").arg(item);
        }
        command
            .args(args)
            .current_dir(&self.cwd)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy().to_ascii_uppercase();
            if name.starts_with("GIT_")
                || name.starts_with("HYDRA_")
                || ["SECRET", "KEY", "TOKEN", "PASSWORD"]
                    .iter()
                    .any(|part| name.contains(part))
            {
                command.env_remove(key);
            }
        }
        command
            .env("LC_ALL", "C")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1");
        let mut command = CommandWrap::from(command);
        #[cfg(windows)]
        command
            .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
            .wrap(process_wrap::tokio::JobObject);
        #[cfg(unix)]
        command.wrap(process_wrap::tokio::ProcessGroup::leader());
        command.wrap(KillOnDrop);
        let mut child: Box<dyn ChildWrapper> = command.spawn()?;
        let stdout = child.inner_mut().stdout().take().expect("piped Git stdout");
        let stderr = child.inner_mut().stderr().take().expect("piped Git stderr");
        let stdin = child.inner_mut().stdin().take();
        let result = {
            let task = async {
                let feed = async {
                    if let Some((mut stdin, bytes)) = stdin.zip(input) {
                        stdin.write_all(bytes).await?;
                        stdin.shutdown().await?;
                    }
                    Ok::<_, io::Error>(())
                };
                let (stdout, _stderr, (), status) = tokio::try_join!(
                    read(stdout, limit),
                    read(stderr, 64 * 1024),
                    feed,
                    child.wait()
                )?;
                if status.success() {
                    Ok(Some(stdout))
                } else if allow_one && status.code() == Some(1) {
                    Ok(None)
                } else {
                    Err(problem("Git could not prepare the fork checkout."))
                }
            };
            tokio::pin!(task);
            loop {
                tokio::select! {value=&mut task=>break value,_=tokio::time::sleep(Duration::from_millis(50))=>{
                    if self.closing.load(Ordering::Relaxed){break Err(problem("Fork cancelled during Host shutdown."));}
                }}
            }
        };
        if result.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        result
    }
}

async fn read(reader: impl AsyncRead + Unpin, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(problem("Git output exceeds the fork transfer limit."));
    }
    Ok(bytes)
}

fn git_executable() -> io::Result<PathBuf> {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    env::var_os("PATH")
        .into_iter()
        .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .filter(|path| path.is_absolute())
        .map(|path| path.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| problem("Git is required to fork a repository into its own checkout."))
}
fn problem(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Other, message)
}
