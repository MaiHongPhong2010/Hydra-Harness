//! Resolve workspace file scopes without activating an Agent or loading transcript bodies.

use super::*;
use crate::{
    workspace_file_content as content, workspace_file_directory as directory,
    workspace_file_search as search,
    workspace_files::{self, Config, Lease, Query, Runtime},
};
use hydra_desktop_rust::files::WorkspaceFiles;

struct Access {
    files: WorkspaceFiles,
    _lease: Lease,
    _owner: Arc<fs::File>,
}

impl Chat {
    pub(crate) fn workspace_file_config(&self) -> Config {
        self.settings.snapshot().workspace_file_observation()
    }

    async fn workspace_file_scope(
        self: &Arc<Self>,
        session: &str,
        runtime: &Runtime,
        config: Config,
        metadata: bool,
    ) -> Result<Access, Value> {
        if !valid_id(session) {
            return Err(workspace_files::failure(
                "gateway/bad-request",
                "The session identity is invalid.",
            ));
        }
        if runtime.closed() {
            return Err(workspace_files::unknown_workspace());
        }
        let lease = if metadata {
            runtime.claim_stat(config.max_concurrent_stats)
        } else {
            runtime.claim_read(config.max_concurrent_reads)
        }
        .ok_or_else(workspace_files::busy)?;
        let mut cancel = runtime.cancellation();
        let disk = tokio::select! {
            biased;
            _ = cancel.wait_for(|closed| *closed) => return Err(workspace_files::unknown_workspace()),
            disk = Arc::clone(&self.disk).lock_owned() => disk,
        };
        let chat = Arc::clone(self);
        let session = session.to_owned();
        tokio::task::spawn_blocking(move || {
            let owner = Arc::clone(&chat.owner);
            if chat.closing.load(Ordering::Acquire)
                || chat.deleting.lock().unwrap().contains(&session)
            {
                return Err(workspace_files::unknown_workspace());
            }
            let cwd = match chat.session_cwd(&session) {
                Some(cwd) => Some(cwd),
                None => Store::open(&chat.profile)
                    .and_then(|store| store.artifacts(Some(&session)))
                    .map_err(|_| scope_denied())?
                    .into_iter()
                    .find(|artifact| artifact.header.id == session)
                    .and_then(|artifact| artifact.header.cwd),
            }
            .ok_or_else(workspace_files::unknown_workspace)?;
            let root = fs_tools::session_root(&chat.profile, &session, &cwd, false)
                .map_err(|_| scope_denied())?
                .ok_or_else(workspace_files::unknown_workspace)?;
            drop(disk);
            let files = WorkspaceFiles::open(root).map_err(|_| {
                workspace_files::failure(
                    "workspace-file/access-denied",
                    "The workspace is unavailable.",
                )
            })?;
            Ok(Access {
                files,
                _lease: lease,
                _owner: owner,
            })
        })
        .await
        .map_err(|_| scope_denied())?
    }

    async fn workspace_file_blocking<T: Send + 'static>(
        self: &Arc<Self>,
        session: &str,
        runtime: &Runtime,
        config: Config,
        metadata: bool,
        operation: impl FnOnce(&WorkspaceFiles, &watch::Receiver<bool>) -> Result<T, Value>
            + Send
            + 'static,
    ) -> Result<T, Value> {
        let access = self
            .workspace_file_scope(session, runtime, config, metadata)
            .await?;
        runtime
            .task(move |signal| {
                tokio::task::spawn_blocking(move || {
                    let access = access;
                    operation(&access.files, &signal)
                })
            })
            .await
    }

    pub(crate) async fn workspace_file_stat(
        self: &Arc<Self>,
        query: &Query,
        runtime: &Runtime,
    ) -> Value {
        let path = query.path.clone();
        let result = self.workspace_file_blocking(&query.session_id, runtime, self.workspace_file_config(), true, move |files, _| {
            let target = fs_tools::target(files, &path).map_err(|error| match error.kind() {
                io::ErrorKind::InvalidInput => workspace_files::failure("gateway/bad-request", "The path must name a workspace file."),
                _ => workspace_files::failure("workspace-file/access-denied", "The path is outside the session workspace."),
            })?;
            match files.stat_confined(&target) {
                Ok(metadata) => Ok(json!({"absolutePath":target,"version":metadata.version,"bytes":metadata.bytes})),
                Err(error) => Err(match error.kind() {
                    io::ErrorKind::NotFound => workspace_files::failure("workspace-file/not-found", "The file does not exist."),
                    io::ErrorKind::InvalidInput | io::ErrorKind::IsADirectory => workspace_files::failure("workspace-file/not-regular-file", "The path is not a regular file."),
                    _ => workspace_files::failure("workspace-file/access-denied", "The file is not readable within the session workspace."),
                }),
            }
        }).await;
        match result {
            Ok(value) => json!({"ok":true,"value":value}),
            Err(error) => error,
        }
    }

    pub(crate) async fn workspace_file_text(
        self: &Arc<Self>,
        query: Query,
        range: content::TextRange,
        config: Config,
        runtime: &Runtime,
    ) -> Result<Value, Value> {
        self.workspace_file_blocking(
            &query.session_id,
            runtime,
            config,
            false,
            move |files, signal| {
                content::read_text(files, &query.path, range, config.content, signal)
                    .map(|page| json!(page))
                    .map_err(|error| error.value())
            },
        )
        .await
    }

    pub(crate) async fn workspace_file_bytes(
        self: &Arc<Self>,
        query: Query,
        base: Option<String>,
        range: Option<content::ByteRange>,
        config: Config,
        runtime: &Runtime,
    ) -> Result<content::BytePage, Value> {
        self.workspace_file_blocking(
            &query.session_id,
            runtime,
            config,
            false,
            move |files, signal| {
                content::read_bytes(
                    files,
                    &query.path,
                    base.as_deref(),
                    range,
                    config.content,
                    signal,
                )
                .map_err(|error| error.value())
            },
        )
        .await
    }

    pub(crate) async fn workspace_file_list(
        self: &Arc<Self>,
        query: Query,
        config: Config,
        runtime: &Runtime,
    ) -> Result<Value, Value> {
        self.workspace_file_blocking(
            &query.session_id,
            runtime,
            config,
            false,
            move |files, signal| {
                let path = directory::target(files, &query.path).map_err(directory_error)?;
                directory::list(files, &path, config.max_entries, signal)
                    .map(|listing| json!(listing))
                    .map_err(directory_error)
            },
        )
        .await
    }

    pub(crate) async fn workspace_directory_sample(
        self: &Arc<Self>,
        query: &Query,
        runtime: &Runtime,
    ) -> Result<Value, Value> {
        let path = query.path.clone();
        self.workspace_file_blocking(
            &query.session_id,
            runtime,
            self.workspace_file_config(),
            true,
            move |files, signal| {
                let path = directory::target(files, &path).map_err(directory_error)?;
                directory::sample(files, &path, signal)
                    .map(|sample| json!(sample))
                    .map_err(directory_error)
            },
        )
        .await
    }

    pub(crate) async fn workspace_file_search(
        self: &Arc<Self>,
        session: String,
        request: search::Request,
        config: Config,
        runtime: &Runtime,
    ) -> Result<Value, Value> {
        let request = request.validate().map_err(search_error)?;
        let access = self
            .workspace_file_scope(&session, runtime, config, false)
            .await?;
        runtime
            .task(move |signal| {
                tokio::spawn(async move {
                    let executable = tokio::task::spawn_blocking(search::resolve_executable)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                        .ok_or_else(|| {
                            workspace_files::failure(
                                "workspace-file/search-failed",
                                "The Host's ripgrep executable is unavailable.",
                            )
                        })?;
                    let root = access.files.root.clone();
                    let result = search::search(root, executable, request, config.search, &signal)
                        .await
                        .map(|matches| json!(matches))
                        .map_err(search_error);
                    drop(access);
                    result
                })
            })
            .await
    }
}

fn scope_denied() -> Value {
    workspace_files::failure(
        "workspace-file/access-denied",
        "The session workspace cannot be inspected.",
    )
}

fn directory_error(error: directory::Error) -> Value {
    json!({"ok":false,"error":{"code":error.code,"message":error.message,"details":error.details}})
}

fn search_error(error: search::Error) -> Value {
    json!({"ok":false,"error":{"code":error.code,"message":error.message,"details":error.details}})
}
