//! Confined Office inputs, private invocation files and Session-owned retained outputs.

use cap_std::fs::{Dir, DirBuilder, OpenOptions};
use hydra_desktop_rust::files::WorkspaceFiles;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fmt, io,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::watch;

#[derive(Clone, Copy)]
pub(super) struct Config {
    pub max_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_retained_bytes: u64,
    pub retention: Duration,
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message)
    }
}

impl std::error::Error for Error {}

fn failure(code: &'static str, message: &'static str) -> Error {
    Error { code, message }
}

fn unavailable(_: io::Error) -> Error {
    failure("unavailable", "The document output store is unavailable.")
}

fn canceled(cancel: &watch::Receiver<bool>) -> Result<(), Error> {
    if *cancel.borrow() {
        return Err(failure("failed", "Document operation canceled."));
    }
    Ok(())
}

struct Entry {
    owner: String,
    owner_directory: String,
    directory: String,
    output: Output,
    expires: Instant,
}

struct State {
    entries: VecDeque<Entry>,
    bytes: u64,
    disposed: bool,
}

struct Inner {
    files: WorkspaceFiles,
    outputs: Dir,
    scratch: Dir,
    outputs_path: PathBuf,
    scratch_path: PathBuf,
    config: Config,
    state: Mutex<State>,
}

#[derive(Clone)]
pub(super) struct Store {
    inner: Arc<Inner>,
}

/// A retained output can be opened only by its exact path, version and Session owner.
#[derive(Clone, Debug)]
pub(super) struct Output {
    pub path: PathBuf,
    pub bytes: u64,
    pub version: String,
}

/// Private source bytes and invocation directory, retained until engine work has settled.
pub(super) struct Stage {
    store: Store,
    owner: String,
    directory: String,
    path: PathBuf,
    input: PathBuf,
    #[cfg(test)]
    version: String,
    bytes: u64,
}

fn private_directory(files: &WorkspaceFiles, path: &Path) -> io::Result<Dir> {
    files.open_private_directory(path, true)
}

fn directory_options() -> DirBuilder {
    let mut builder = DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

fn write_private(directory: &Dir, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = directory.open_with(name, &options)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn owner_directory(owner: &str) -> String {
    let digest = Sha256::digest(owner.as_bytes());
    let hash: String = digest[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("session-{hash}")
}

fn generated_owner(name: &str) -> bool {
    name.strip_prefix("session-").is_some_and(|suffix| {
        suffix.len() == 24
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn generated_output(name: &str) -> bool {
    uuid::Uuid::parse_str(name)
        .is_ok_and(|id| id.get_version_num() == 4 && id.hyphenated().to_string() == name)
}

fn file_name(name: &str) -> Result<&str, Error> {
    if name.is_empty()
        || name.len() > 255
        || name
            .chars()
            .any(|character| character.is_control() || matches!(character, '/' | '\\' | ':'))
        || !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
    {
        return Err(failure(
            "invalid-request",
            "The output must have one file name.",
        ));
    }
    let extension = Path::new(name).extension().and_then(|part| part.to_str());
    if !matches!(
        extension,
        Some("pdf" | "docx" | "odt" | "txt" | "xlsx" | "ods" | "csv" | "pptx" | "odp")
    ) {
        return Err(failure(
            "unsupported-format",
            "The document output format is unsupported.",
        ));
    }
    Ok(name)
}

impl Store {
    pub fn open(profile: &Path, config: Config) -> Result<Self, Error> {
        if config.max_input_bytes == 0
            || config.max_output_bytes == 0
            || config.max_retained_bytes == 0
            || config.retention.is_zero()
        {
            return Err(failure(
                "invalid-request",
                "Office storage limits must be positive.",
            ));
        }
        let files = WorkspaceFiles::open(profile.to_owned()).map_err(unavailable)?;
        let base = profile.join("office-kit");
        private_directory(&files, &base).map_err(unavailable)?;
        let outputs_path = base.join("outputs");
        let outputs = private_directory(&files, &outputs_path).map_err(unavailable)?;
        let scratch_path = base.join("scratch");
        let scratch = private_directory(&files, &scratch_path).map_err(unavailable)?;
        sweep_expired(&files, &outputs, &outputs_path, config.retention).map_err(unavailable)?;
        Ok(Self {
            inner: Arc::new(Inner {
                files,
                outputs,
                scratch,
                outputs_path,
                scratch_path,
                config,
                state: Mutex::new(State {
                    entries: VecDeque::new(),
                    bytes: 0,
                    disposed: false,
                }),
            }),
        })
    }

    /// Capture authorized bytes only after admission and reject a changed observed source.
    pub fn stage(
        &self,
        owner: &str,
        workspace: &WorkspaceFiles,
        path: &Path,
        expected_version: Option<&str>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Stage, Error> {
        canceled(cancel)?;
        if self.inner.state.lock().unwrap().disposed {
            return Err(failure(
                "unavailable",
                "The document output store is unavailable.",
            ));
        }
        let metadata = workspace.stat_confined(path).map_err(|_| {
            failure(
                "invalid-document",
                "The source is not a readable workspace file.",
            )
        })?;
        if expected_version.is_some_and(|version| version != metadata.version) {
            return Err(failure(
                "source-changed",
                "The document changed before conversion.",
            ));
        }
        if metadata.bytes > self.inner.config.max_input_bytes as u64 {
            return Err(failure(
                "input-too-large",
                "The document exceeds its input byte limit.",
            ));
        }
        let snapshot = workspace
            .snapshot(path, self.inner.config.max_input_bytes)
            .map_err(|error| {
                if error.to_string() == "file changed while it was being read" {
                    failure("source-changed", "The document changed while it was read.")
                } else {
                    failure(
                        "invalid-document",
                        "The source could not be read completely.",
                    )
                }
            })?
            .ok_or_else(|| failure("source-changed", "The document changed before conversion."))?;
        let current = workspace
            .stat_confined(path)
            .map_err(|_| failure("source-changed", "The document changed while it was read."))?;
        if snapshot.version != metadata.version || snapshot.version != current.version {
            return Err(failure(
                "source-changed",
                "The document changed while it was read.",
            ));
        }
        canceled(cancel)?;
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|extension| {
                matches!(
                    extension.as_str(),
                    "doc"
                        | "docx"
                        | "xls"
                        | "xlsx"
                        | "ppt"
                        | "pptx"
                        | "odt"
                        | "ods"
                        | "odp"
                        | "pdf"
                )
            })
            .ok_or_else(|| failure("unsupported-format", "The document format is unsupported."))?;
        let directory = uuid::Uuid::new_v4().to_string();
        self.inner
            .scratch
            .create_dir_with(&directory, &directory_options())
            .map_err(unavailable)?;
        let path = self.inner.scratch_path.join(&directory);
        let stage = Stage {
            store: self.clone(),
            owner: owner.to_owned(),
            directory,
            input: path.join(format!("source.{extension}")),
            path,
            #[cfg(test)]
            version: snapshot.version,
            bytes: snapshot.bytes.len() as u64,
        };
        let handle = self
            .inner
            .files
            .open_private_directory(&stage.path, false)
            .map_err(unavailable)?;
        write_private(
            &handle,
            stage.input.file_name().unwrap().to_str().unwrap(),
            &snapshot.bytes,
        )
        .map_err(unavailable)?;
        canceled(cancel)?;
        Ok(stage)
    }

    /// Save an immutable output for one Session, evicting only successfully deleted files.
    pub fn publish(
        &self,
        owner: &str,
        name: &str,
        bytes: &[u8],
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, Error> {
        canceled(cancel)?;
        let expires = Instant::now()
            .checked_add(self.inner.config.retention)
            .ok_or_else(|| failure("invalid-request", "Office output retention is too large."))?;
        let name = file_name(name)?;
        if bytes.len() > self.inner.config.max_output_bytes
            || bytes.len() as u64 > self.inner.config.max_retained_bytes
        {
            return Err(failure(
                "output-too-large",
                "The document output exceeds its byte limit.",
            ));
        }
        if bytes.is_empty() {
            return Err(failure("invalid-output", "The converter output is empty."));
        }
        let mut state = self.inner.state.lock().unwrap();
        if state.disposed {
            return Err(failure(
                "unavailable",
                "The document output store is unavailable.",
            ));
        }
        expire_entries(&self.inner, &mut state);
        let mut index = 0;
        while state.bytes.saturating_add(bytes.len() as u64) > self.inner.config.max_retained_bytes
            && index < state.entries.len()
        {
            if !remove_entry(&self.inner, &mut state, index) {
                index += 1;
            }
        }
        if state.bytes.saturating_add(bytes.len() as u64) > self.inner.config.max_retained_bytes {
            return Err(failure(
                "unavailable",
                "Earlier document outputs could not be deleted.",
            ));
        }
        let owner_directory = owner_directory(owner);
        let owner_path = self.inner.outputs_path.join(&owner_directory);
        let owner_handle =
            private_directory(&self.inner.files, &owner_path).map_err(unavailable)?;
        canceled(cancel)?;
        let directory = uuid::Uuid::new_v4().to_string();
        owner_handle
            .create_dir_with(&directory, &directory_options())
            .map_err(unavailable)?;
        let absolute = owner_path.join(&directory).join(name);
        let directory_handle = self
            .inner
            .files
            .open_private_directory(absolute.parent().unwrap(), false)
            .map_err(unavailable)?;
        if let Err(error) = write_private(&directory_handle, name, bytes) {
            let _ = owner_handle.remove_dir_all(&directory);
            return Err(unavailable(error));
        }
        let metadata = match canceled(cancel).and_then(|()| {
            self.inner
                .files
                .stat_confined(&absolute)
                .map_err(unavailable)
        }) {
            Ok(metadata) => metadata,
            Err(error) => {
                let _ = owner_handle.remove_dir_all(&directory);
                return Err(error);
            }
        };
        let output = Output {
            path: absolute,
            bytes: metadata.bytes,
            version: metadata.version,
        };
        state.bytes += output.bytes;
        state.entries.push_back(Entry {
            owner: owner.to_owned(),
            owner_directory,
            directory,
            output: output.clone(),
            expires,
        });
        Ok(output)
    }

    /// Stage an exact retained output owned by the caller, leaving other filesystem scopes unresolved.
    pub fn stage_retained(
        &self,
        owner: &str,
        path: &Path,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Option<Stage>, Error> {
        if !path.starts_with(&self.inner.outputs_path) {
            return Ok(None);
        }
        canceled(cancel)?;
        let mut state = self.inner.state.lock().unwrap();
        if state.disposed {
            return Err(failure(
                "unavailable",
                "The document output store is unavailable.",
            ));
        }
        expire_entries(&self.inner, &mut state);
        let entry = state
            .entries
            .iter()
            .find(|entry| entry.owner == owner && entry.output.path == path)
            .ok_or_else(|| {
                failure(
                    "invalid-document",
                    "The document output is unavailable to this Session.",
                )
            })?;
        let version = entry.output.version.clone();
        drop(state);
        self.stage(owner, &self.inner.files, path, Some(&version), cancel)
            .map(Some)
    }

    /// A runtime timer calls this at its configured retention interval.
    pub fn expire(&self) {
        let mut state = self.inner.state.lock().unwrap();
        expire_entries(&self.inner, &mut state);
    }

    /// Release exactly one Session's outputs, retaining failed removals for a later retry.
    pub fn release(&self, owner: &str) -> Result<(), Error> {
        let mut state = self.inner.state.lock().unwrap();
        let mut index = 0;
        let mut failed = false;
        while index < state.entries.len() {
            if state.entries[index].owner != owner {
                index += 1;
            } else if !remove_entry(&self.inner, &mut state, index) {
                failed = true;
                index += 1;
            }
        }
        if failed {
            return Err(failure(
                "unavailable",
                "Some document outputs could not be deleted.",
            ));
        }
        Ok(())
    }

    /// Refuse new work and settle output removal after all engine invocations have drained.
    pub fn dispose(&self) -> Result<(), Error> {
        let mut state = self.inner.state.lock().unwrap();
        state.disposed = true;
        let mut index = 0;
        while index < state.entries.len() {
            if !remove_entry(&self.inner, &mut state, index) {
                index += 1;
            }
        }
        if !state.entries.is_empty() {
            return Err(failure(
                "unavailable",
                "Some document outputs could not be deleted.",
            ));
        }
        Ok(())
    }
}

impl Stage {
    pub fn directory(&self) -> &Path {
        &self.path
    }
    pub fn input_path(&self) -> &Path {
        &self.input
    }
    #[cfg(test)]
    pub fn source_version(&self) -> &str {
        &self.version
    }
    pub fn source_bytes(&self) -> u64 {
        self.bytes
    }
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Read one engine-created output through the private invocation's confined directory.
    pub fn read_output(
        &self,
        relative: &Path,
        limit: usize,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Vec<u8>, Error> {
        canceled(cancel)?;
        let limit = limit.min(self.store.inner.config.max_output_bytes);
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(failure(
                "invalid-output",
                "The converter output path is invalid.",
            ));
        }
        let files = WorkspaceFiles::open(self.path.clone()).map_err(unavailable)?;
        let snapshot = files
            .snapshot(&self.path.join(relative), limit)
            .map_err(|error| {
                if error.kind() == io::ErrorKind::InvalidInput
                    && error.to_string() == "file exceeds the configured size limit"
                {
                    failure(
                        "output-too-large",
                        "The converter output exceeds its byte limit.",
                    )
                } else {
                    failure(
                        "invalid-output",
                        "The converter output is not a complete regular file.",
                    )
                }
            })?
            .ok_or_else(|| failure("invalid-output", "The converter output is missing."))?;
        canceled(cancel)?;
        Ok(snapshot.bytes)
    }

    pub fn read_pdf(
        &self,
        relative: &Path,
        limit: usize,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Vec<u8>, Error> {
        let bytes = self.read_output(relative, limit, cancel)?;
        let header = bytes.get(..8).is_some_and(|header| {
            header.starts_with(b"%PDF-")
                && header[5].is_ascii_digit()
                && header[6] == b'.'
                && header[7].is_ascii_digit()
        });
        let end = bytes
            .iter()
            .rposition(|byte| !byte.is_ascii_whitespace())
            .map_or(0, |index| index + 1);
        if !header || !bytes[..end].ends_with(b"%%EOF") {
            return Err(failure(
                "invalid-output",
                "The converter did not produce a complete PDF.",
            ));
        }
        Ok(bytes)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Err(error) = self.store.inner.scratch.remove_dir_all(&self.directory) {
            if error.kind() != io::ErrorKind::NotFound {
                eprintln!("office-kit: could not remove an invocation directory");
            }
        }
    }
}

fn remove_entry(inner: &Inner, state: &mut State, index: usize) -> bool {
    let entry = &state.entries[index];
    let owner_path = inner.outputs_path.join(&entry.owner_directory);
    let owner = match inner.files.open_private_directory(&owner_path, false) {
        Ok(owner) => owner,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            state.bytes -= entry.output.bytes;
            state.entries.remove(index);
            return true;
        }
        Err(_) => return false,
    };
    match owner.remove_dir_all(&entry.directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return false,
    }
    state.bytes -= entry.output.bytes;
    state.entries.remove(index);
    let _ = inner.outputs.remove_dir(owner_path.file_name().unwrap());
    true
}

fn expire_entries(inner: &Inner, state: &mut State) {
    let now = Instant::now();
    let mut index = 0;
    while index < state.entries.len() {
        if state.entries[index].expires > now || !remove_entry(inner, state, index) {
            index += 1;
        }
    }
}

fn sweep_expired(
    files: &WorkspaceFiles,
    outputs: &Dir,
    path: &Path,
    retention: Duration,
) -> io::Result<()> {
    let cutoff = SystemTime::now()
        .checked_sub(retention)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for owner in outputs.entries()? {
        let owner = owner?;
        let owner_name = owner.file_name();
        if !owner_name.to_str().is_some_and(generated_owner) {
            continue;
        }
        let owner_path = path.join(&owner_name);
        let Ok(directory) = files.open_private_directory(&owner_path, false) else {
            continue;
        };
        for output in directory.entries()? {
            let output = output?;
            let name = output.file_name();
            if !name.to_str().is_some_and(generated_output) {
                continue;
            }
            let Ok(output_directory) = files.open_private_directory(&owner_path.join(&name), false)
            else {
                continue;
            };
            if output_directory.dir_metadata()?.modified()?.into_std() < cutoff {
                directory.remove_dir_all(name)?;
            }
        }
        let _ = outputs.remove_dir(owner_name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn config() -> Config {
        Config {
            max_input_bytes: 32,
            max_output_bytes: 32,
            max_retained_bytes: 48,
            retention: Duration::from_secs(300),
        }
    }

    fn signal() -> watch::Receiver<bool> {
        watch::channel(false).1
    }

    #[test]
    fn input_capture_uses_current_authorized_source_and_cleans_engine_intermediates() {
        let profile = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("input.DOCX");
        fs::write(&path, b"original").unwrap();
        let workspace = WorkspaceFiles::open(project.path().to_path_buf()).unwrap();
        let version = workspace.stat_confined(&path).unwrap().version;
        let store = Store::open(profile.path(), config()).unwrap();
        let stage = store
            .stage("chat", &workspace, &path, Some(&version), &signal())
            .unwrap();
        assert_eq!(fs::read(stage.input_path()).unwrap(), b"original");
        assert_eq!(stage.source_version(), version);
        fs::write(stage.directory().join("output.pdf"), b"converted").unwrap();
        assert_eq!(
            stage
                .read_output(Path::new("output.pdf"), 32, &signal())
                .unwrap(),
            b"converted"
        );
        assert_eq!(
            stage
                .read_output(Path::new("../input.DOCX"), 32, &signal())
                .unwrap_err()
                .code,
            "invalid-output"
        );
        let scratch = stage.directory().to_path_buf();
        drop(stage);
        assert!(!scratch.exists());
        fs::write(&path, b"new source").unwrap();
        assert_eq!(
            store
                .stage("chat", &workspace, &path, Some(&version), &signal())
                .err()
                .unwrap()
                .code,
            "source-changed"
        );
        let outside = tempfile::tempdir().unwrap();
        let other = outside.path().join("other.docx");
        fs::write(&other, b"outside").unwrap();
        assert!(store
            .stage("chat", &workspace, &other, None, &signal())
            .is_err());
    }

    #[test]
    fn output_ownership_budget_and_explicit_release_use_only_tracked_files() {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path(), config()).unwrap();
        assert!(store
            .stage_retained("first", &profile.path().join("other.docx"), &signal())
            .unwrap()
            .is_none());
        assert_eq!(
            store
                .stage_retained(
                    "first",
                    &profile.path().join("office-kit/outputs/unknown.docx"),
                    &signal()
                )
                .err()
                .unwrap()
                .code,
            "invalid-document"
        );
        let first = store
            .publish("first", "a.docx", &[1; 24], &signal())
            .unwrap();
        assert_eq!(
            store
                .stage_retained("second", &first.path, &signal())
                .err()
                .unwrap()
                .code,
            "invalid-document"
        );
        let second = store
            .publish("second", "b.docx", &[2; 24], &signal())
            .unwrap();
        let third = store
            .publish("second", "c.xlsx", &[3; 24], &signal())
            .unwrap();
        assert!(!first.path.exists());
        let retained = store
            .stage_retained("second", &second.path, &signal())
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(retained.input_path()).unwrap(), [2; 24]);
        assert_eq!(retained.owner(), "second");
        let unknown = profile.path().join("office-kit/outputs/keep.txt");
        fs::write(&unknown, b"unowned").unwrap();
        store.release("first").unwrap();
        assert!(second.path.exists());
        store.release("second").unwrap();
        assert!(!second.path.exists());
        assert!(!third.path.exists());
        assert!(unknown.exists());
        store.dispose().unwrap();
        assert!(store
            .publish("chat", "later.docx", b"late", &signal())
            .is_err());
    }

    #[test]
    fn invalid_names_oversized_sources_and_modified_outputs_are_refused() {
        let profile = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path(), config()).unwrap();
        assert!(store
            .publish("chat", "../outside.xlsx", b"a", &signal())
            .is_err());
        assert_eq!(
            store
                .publish("chat", "large.docx", &[0; 33], &signal())
                .unwrap_err()
                .code,
            "output-too-large"
        );
        let source = project.path().join("large.docx");
        fs::write(&source, [0; 33]).unwrap();
        let workspace = WorkspaceFiles::open(project.path().to_path_buf()).unwrap();
        assert_eq!(
            store
                .stage("chat", &workspace, &source, None, &signal())
                .err()
                .unwrap()
                .code,
            "input-too-large"
        );
        let saved = store
            .publish("chat", "result.docx", b"original", &signal())
            .unwrap();
        fs::write(&saved.path, b"replacement").unwrap();
        assert_eq!(
            store
                .stage_retained("chat", &saved.path, &signal())
                .err()
                .unwrap()
                .code,
            "source-changed"
        );
    }

    #[test]
    fn expiration_removes_outputs_and_engine_output_read_rejects_links_and_invalid_content() {
        let profile = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path(), config()).unwrap();
        let output = store
            .publish("owner", "book.xlsx", b"contents", &signal())
            .unwrap();
        store
            .inner
            .state
            .lock()
            .unwrap()
            .entries
            .front_mut()
            .unwrap()
            .expires = Instant::now();
        store.expire();
        assert!(!output.path.exists());
        let source = project.path().join("source.docx");
        fs::write(&source, b"document").unwrap();
        let workspace = WorkspaceFiles::open(project.path().to_path_buf()).unwrap();
        let stage = store
            .stage("owner", &workspace, &source, None, &signal())
            .unwrap();
        let engine_output = stage.directory().join("out.pdf");
        fs::write(&engine_output, b"%PDF-1.7\n%%EOF\n").unwrap();
        assert!(stage.read_pdf(Path::new("out.pdf"), 32, &signal()).is_ok());
        let hard_link = stage.directory().join("linked.pdf");
        fs::hard_link(&engine_output, &hard_link).unwrap();
        assert_eq!(
            stage
                .read_pdf(Path::new("linked.pdf"), 32, &signal())
                .unwrap_err()
                .code,
            "invalid-output"
        );
    }

    #[cfg(windows)]
    #[test]
    fn failed_deletion_keeps_byte_accounting_and_release_retries_after_file_unlock() {
        use std::os::windows::fs::OpenOptionsExt;
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path(), config()).unwrap();
        let output = store
            .publish("owner", "book.xlsx", &[1; 32], &signal())
            .unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&output.path)
            .unwrap();
        assert!(store.release("owner").is_err());
        assert_eq!(store.inner.state.lock().unwrap().bytes, 32);
        assert_eq!(
            store
                .publish("other", "next.xlsx", &[2; 24], &signal())
                .unwrap_err()
                .code,
            "unavailable"
        );
        drop(lock);
        store.release("owner").unwrap();
        assert_eq!(store.inner.state.lock().unwrap().bytes, 0);
        assert!(!output.path.exists());
    }
}
