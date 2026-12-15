//! Fetch marketplace repositories into private, revision-pinned sparse checkouts.

use cap_std::{ambient_authority, fs::Dir};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

const MAX_OUTPUT: usize = 8 * 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// A fetched revision whose working files are removed when the handle is dropped.
pub(super) struct Checkout {
    directory: Option<Dir>,
    root: PathBuf,
    executable: PathBuf,
    revision: String,
    paths: Mutex<Vec<String>>,
    mutation: tokio::sync::Mutex<()>,
}

impl Checkout {
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// Materialize another directory from this checkout's already fetched revision.
    pub(super) async fn include(&self, path: &str) -> io::Result<()> {
        let path = relative(path)?;
        let _guard = self.mutation.lock().await;
        let mut paths = self.paths.lock().unwrap().clone();
        if paths.iter().any(|saved| saved.is_empty() || saved == &path) {
            return Ok(());
        }
        if path.is_empty() {
            paths.clear();
        }
        paths.push(path);
        self.materialize(&paths).await?;
        *self.paths.lock().unwrap() = paths;
        Ok(())
    }

    async fn materialize(&self, paths: &[String]) -> io::Result<()> {
        let tree = self.run(&["ls-tree", "-r", "-z", &self.revision]).await?;
        validate_tree(&tree, paths)?;
        if paths.iter().any(String::is_empty) {
            self.run(&["sparse-checkout", "disable"]).await?;
        } else {
            let mut args = vec!["sparse-checkout", "set", "--cone", "--"];
            args.extend(paths.iter().map(String::as_str));
            self.run(&args).await?;
        }
        self.run(&["checkout", "--detach", &self.revision, "--"])
            .await?;
        Ok(())
    }

    async fn run(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        let mut command = command(&self.executable, &self.root, args);
        let mut child: Box<dyn ChildWrapper> = command
            .spawn()
            .map_err(|_| problem("Git could not start while preparing the plugin marketplace."))?;
        let stdout = child.inner_mut().stdout().take().expect("piped Git stdout");
        let stderr = child.inner_mut().stderr().take().expect("piped Git stderr");
        let task = timeout(GIT_TIMEOUT, async {
            let (stdout, _stderr, status) = tokio::try_join!(
                read(stdout, MAX_OUTPUT),
                read(stderr, 64 * 1024),
                child.wait()
            )?;
            if !status.success() {
                return Err(problem(
                    "Git could not load the plugin marketplace repository.",
                ));
            }
            Ok(stdout)
        })
        .await;
        let result = task.unwrap_or_else(|_| {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Git timed out while loading the plugin marketplace.",
            ))
        });
        if result.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        result
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if let Some(directory) = self.directory.take() {
            // The opened private directory owns only this invocation's repository.
            let _ = directory.remove_open_dir_all();
        }
    }
}

/// Normalize a GitHub shorthand or HTTPS repository URL, or identify a local path.
pub(super) fn remote(source: &str) -> io::Result<Option<String>> {
    if source.is_empty() || source.len() > 2048 || source.chars().any(char::is_control) {
        return Err(problem("Invalid plugin marketplace source."));
    }
    if source.contains("://") {
        let url = reqwest::Url::parse(source)
            .map_err(|_| problem("Invalid marketplace repository URL."))?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path().trim_matches('/').is_empty()
        {
            return Err(problem(
                "Marketplace repositories require an HTTPS URL without credentials.",
            ));
        }
        return Ok(Some(url.into()));
    }
    if source.starts_with("git@") || source.starts_with('-') {
        return Err(problem("Marketplace repositories require HTTPS."));
    }
    if Path::new(source).is_absolute() || source.starts_with('.') || source.contains('\\') {
        return Ok(None);
    }
    let pieces: Vec<_> = source.split('/').collect();
    if pieces.len() == 2
        && pieces.iter().all(|piece| {
            !piece.is_empty()
                && !matches!(*piece, "." | "..")
                && piece
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        })
    {
        let repository = pieces[1].strip_suffix(".git").unwrap_or(pieces[1]);
        if repository.is_empty() {
            return Err(problem("Invalid GitHub marketplace repository."));
        }
        return Ok(Some(format!(
            "https://github.com/{}/{repository}.git",
            pieces[0]
        )));
    }
    if source.contains(':') {
        return Err(problem("Marketplace repositories require HTTPS."));
    }
    Ok(None)
}

/// Fetch an HTTPS repository and materialize only the requested catalog directories.
pub(super) async fn checkout(
    url: &str,
    git_ref: Option<&str>,
    paths: &[String],
) -> io::Result<Checkout> {
    let remote = remote(url)?.ok_or_else(|| problem("A Git repository URL is required."))?;
    let reference = git_ref.unwrap_or("HEAD");
    validate_ref(reference)?;
    let paths = paths
        .iter()
        .map(|path| relative(path))
        .collect::<io::Result<Vec<_>>>()?;
    let executable = executable()?;
    let root = fs::canonicalize(env::temp_dir())?
        .join(format!("hydra-marketplace-{}", uuid::Uuid::new_v4()));
    super::process::create_private_directory(&root)?;
    let directory = match Dir::open_ambient_dir(&root, ambient_authority()) {
        Ok(directory) => directory,
        Err(error) => {
            let _ = fs::remove_dir(&root);
            return Err(error);
        }
    };
    let mut checkout = Checkout {
        directory: Some(directory),
        root,
        executable,
        revision: String::new(),
        paths: Mutex::new(Vec::new()),
        mutation: tokio::sync::Mutex::new(()),
    };
    checkout.run(&["init", "--template=", "."]).await?;
    checkout.run(&["remote", "add", "origin", &remote]).await?;
    checkout
        .run(&["config", "remote.origin.promisor", "true"])
        .await?;
    checkout
        .run(&["config", "remote.origin.partialclonefilter", "blob:none"])
        .await?;
    checkout
        .run(&[
            "fetch",
            "--depth=1",
            "--filter=blob:none",
            "--no-tags",
            "--no-recurse-submodules",
            "--",
            "origin",
            reference,
        ])
        .await?;
    let revision = checkout
        .run(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"])
        .await?;
    checkout.revision = String::from_utf8(revision)
        .map_err(|_| problem("Git returned an invalid marketplace revision."))?
        .trim()
        .to_owned();
    if !matches!(checkout.revision.len(), 40 | 64)
        || !checkout
            .revision
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(problem("Git returned an invalid marketplace revision."));
    }
    checkout.materialize(&paths).await?;
    *checkout.paths.lock().unwrap() = paths;
    Ok(checkout)
}

fn command(executable: &Path, cwd: &Path, args: &[&str]) -> CommandWrap {
    let mut command = Command::new(executable);
    command
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "credential.helper=",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
            "-c",
            "fetch.recurseSubmodules=false",
            "-c",
            "submodule.recurse=false",
        ])
        .arg("-c")
        .arg(format!(
            "core.hooksPath={}",
            cwd.join(".git/hydra-disabled-hooks").display()
        ))
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in env::vars_os() {
        let label = name.to_string_lossy().to_ascii_uppercase();
        if label.starts_with("GIT_")
            || label.starts_with("HYDRA_")
            || ["SECRET", "KEY", "TOKEN", "PASSWORD"]
                .iter()
                .any(|part| label.contains(part))
        {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ASKPASS", "")
        .env_remove("SSH_ASKPASS")
        .env("HOME", cwd)
        .env("USERPROFILE", cwd)
        .env("XDG_CONFIG_HOME", cwd)
        .env("GIT_ALLOW_PROTOCOL", "https")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("LC_ALL", "C");
    let mut command = CommandWrap::from(command);
    #[cfg(windows)]
    command
        .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
        .wrap(process_wrap::tokio::JobObject);
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    command.wrap(KillOnDrop);
    command
}

pub(super) fn validate_ref(reference: &str) -> io::Result<()> {
    if reference.is_empty()
        || reference.len() > 255
        || reference.starts_with('-')
        || reference.contains("..")
        || reference.contains("@{")
        || reference.chars().any(|character| {
            character.is_control() || character.is_whitespace() || "~^:?*[\\".contains(character)
        })
    {
        return Err(problem("Invalid marketplace Git ref."));
    }
    Ok(())
}

pub(super) fn relative(path: &str) -> io::Result<String> {
    if path.starts_with('/') {
        return Err(problem(
            "Marketplace paths must stay inside the repository.",
        ));
    }
    let path = path
        .strip_prefix("./")
        .unwrap_or(path)
        .trim_end_matches('/');
    if matches!(path, "." | "") {
        return Ok(String::new());
    }
    if path.len() > 512
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
    {
        return Err(problem(
            "Marketplace paths must stay inside the repository.",
        ));
    }
    Ok(path.to_owned())
}

fn validate_tree(tree: &[u8], paths: &[String]) -> io::Result<()> {
    for record in tree
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let record = std::str::from_utf8(record)
            .map_err(|_| problem("Marketplace repository paths must use UTF-8."))?;
        let (header, path) = record
            .split_once('\t')
            .ok_or_else(|| problem("Invalid marketplace Git tree."))?;
        let selected = !path.contains('/')
            || paths.iter().any(|selected| {
                selected.is_empty()
                    || path.starts_with(&format!("{selected}/"))
                    || selected.starts_with(&format!("{path}/"))
                    || selected == path
                    || path
                        .rsplit_once('/')
                        .is_some_and(|(parent, _)| selected.starts_with(&format!("{parent}/")))
            });
        if !selected {
            continue;
        }
        relative(path)?;
        if !header.starts_with("100644 blob ") && !header.starts_with("100755 blob ") {
            return Err(problem(
                "Marketplace checkouts cannot contain links or submodules in selected directories.",
            ));
        }
    }
    Ok(())
}

async fn read(reader: impl AsyncRead + Unpin, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(problem("Marketplace Git output exceeds its limit."));
    }
    Ok(bytes)
}

fn executable() -> io::Result<PathBuf> {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| path.is_absolute())
        .map(|path| path.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| problem("Git is required to load a marketplace repository."))
}

fn problem(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_git_sources_reject_credentials_and_unsafe_transports() {
        assert_eq!(
            remote("openai/plugins").unwrap().as_deref(),
            Some("https://github.com/openai/plugins.git")
        );
        assert_eq!(
            remote("https://github.com/anthropics/claude-plugins-official/")
                .unwrap()
                .as_deref(),
            Some("https://github.com/anthropics/claude-plugins-official/")
        );
        assert!(remote("./local/marketplace").unwrap().is_none());
        for source in [
            "file:///tmp/plugins",
            "http://example.com/plugins",
            "https://name:password@example.com/plugins",
            "https://example.com/plugins?token=hidden",
            "git@github.com:owner/repo",
            "ext::command",
            "--upload-pack=command",
        ] {
            assert!(remote(source).is_err(), "{source}");
        }
    }

    #[test]
    fn marketplace_git_paths_and_refs_reject_traversal_and_options() {
        for path in [
            "../outside",
            "plugins/../../outside",
            "/outside",
            "C:\\outside",
            "plugins/.git/config",
            "plugins\\escape",
            "plugins\nother",
        ] {
            assert!(relative(path).is_err(), "{path}");
        }
        for reference in [
            "--upload-pack=command",
            "main:other",
            "a..b",
            "main@{1}",
            "main\nother",
        ] {
            assert!(validate_ref(reference).is_err(), "{reference}");
        }
        assert_eq!(relative("./plugins/good/").unwrap(), "plugins/good");
        assert_eq!(relative(".").unwrap(), "");
        assert!(validate_ref("e3a2b913bedc46908c8a85fab2c5bee949efc87f").is_ok());
    }

    #[test]
    fn marketplace_git_checks_symlink_modes_before_windows_materialization() {
        let tree = b"100644 blob a\tREADME.md\0\
            120000 blob b\tplugins/link\0\
            100644 blob c\tplugins/good/plugin.json\0";
        assert!(validate_tree(tree, &["plugins/good".into()]).is_err());
        assert!(validate_tree(tree, &[".claude-plugin".into()]).is_ok());
        assert!(validate_tree(tree, &["".into()]).is_err());
        assert!(validate_tree(b"160000 commit a\tmodule\0", &[]).is_err());
    }

    #[tokio::test]
    async fn marketplace_git_include_keeps_the_revision_and_checks_the_index_modes() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("checkout");
        super::super::process::create_private_directory(&root).unwrap();
        let mut fetched = Checkout {
            directory: Some(Dir::open_ambient_dir(&root, ambient_authority()).unwrap()),
            root,
            executable: executable().unwrap(),
            revision: String::new(),
            paths: Mutex::new(Vec::new()),
            mutation: tokio::sync::Mutex::new(()),
        };
        fetched.run(&["init", "--template=", "."]).await.unwrap();
        fs::create_dir_all(fetched.root().join(".agents/plugins")).unwrap();
        fs::create_dir_all(fetched.root().join("plugins/good")).unwrap();
        fs::write(
            fetched.root().join(".agents/plugins/marketplace.json"),
            "{}",
        )
        .unwrap();
        fs::write(fetched.root().join("plugins/good/plugin.json"), "original").unwrap();
        fetched.run(&["add", "."]).await.unwrap();
        let hash = fetched
            .run(&["hash-object", "-w", ".agents/plugins/marketplace.json"])
            .await
            .unwrap();
        let cache_entry = format!(
            "120000,{},plugins/unselected/link",
            String::from_utf8(hash).unwrap().trim()
        );
        fetched
            .run(&["update-index", "--add", "--cacheinfo", &cache_entry])
            .await
            .unwrap();
        fetched
            .run(&[
                "-c",
                "user.name=Marketplace fixture",
                "-c",
                "user.email=marketplace@example.test",
                "commit",
                "-m",
                "original",
            ])
            .await
            .unwrap();
        fetched.revision = String::from_utf8(fetched.run(&["rev-parse", "HEAD"]).await.unwrap())
            .unwrap()
            .trim()
            .to_owned();
        fetched
            .materialize(&[".agents/plugins".into()])
            .await
            .unwrap();
        *fetched.paths.lock().unwrap() = vec![".agents/plugins".into()];
        assert!(!fetched.root().join("plugins/good/plugin.json").exists());
        fetched.include("plugins/good").await.unwrap();
        assert_eq!(
            fs::read_to_string(fetched.root().join("plugins/good/plugin.json")).unwrap(),
            "original"
        );
        assert!(fetched.include("plugins/unselected").await.is_err());
        assert!(!fetched.root().join("plugins/unselected/link").exists());
        assert!(fetched.include("../outside").await.is_err());
        assert!(fetched.include(".").await.is_err());
        let root = fetched.root().to_owned();
        drop(fetched);
        assert!(!root.exists());
    }

    #[tokio::test]
    #[ignore = "requires Git and public GitHub access"]
    async fn marketplace_git_live_official_catalogs_and_pinned_includes() {
        for (source, catalog, plugin) in [
            (
                "openai/plugins",
                ".agents/plugins/marketplace.json",
                "plugins/linear",
            ),
            (
                "anthropics/claude-plugins-official",
                ".claude-plugin/marketplace.json",
                "plugins/frontend-design",
            ),
        ] {
            let directory = catalog.rsplit_once('/').unwrap().0.to_owned();
            let fetched = checkout(source, None, &[directory]).await.unwrap();
            assert!(fetched.root().join(catalog).is_file());
            let revision = fetched.revision.clone();
            let pinned = checkout(
                source,
                Some(&revision),
                &[".claude-plugin".into(), ".agents/plugins".into()],
            )
            .await
            .unwrap();
            assert_eq!(pinned.revision, revision);
            pinned.include(plugin).await.unwrap();
            assert!(
                pinned
                    .root()
                    .join(plugin)
                    .join(".codex-plugin/plugin.json")
                    .is_file()
                    || pinned
                        .root()
                        .join(plugin)
                        .join(".claude-plugin/plugin.json")
                        .is_file()
            );
            let root = fetched.root().to_owned();
            drop(fetched);
            assert!(!root.exists());
        }
    }
}
