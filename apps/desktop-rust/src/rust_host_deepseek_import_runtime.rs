//! Import exported transcripts through the same profile writer as ordinary sessions.

use super::super::{
    deepseek_import::{self as import, Config, Error},
    deepseek_import_archive::Archive,
    deepseek_import_convert::{self as convert, Converted, FileEntry},
};
use super::*;
use std::{fs::File, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

pub(crate) struct TargetWorkspace {
    id: String,
    path: String,
}

pub(crate) enum ImportSource {
    Archive(File),
    Account(File, authorization::deepseek_account::Metadata),
}

impl Chat {
    pub fn deepseek_import_config(&self) -> Option<Config> {
        self.native_plugins
            .enabled(NativePlugin::DeepSeekChatImport)
            .then(|| self.settings.snapshot().deepseek_import())
    }

    pub fn deepseek_import_account(&self) -> bool {
        self.native_plugins.enabled(NativePlugin::DeepSeekAccount)
    }

    pub fn reserve_deepseek_import(&self) -> Result<OwnedSemaphorePermit, Error> {
        Arc::clone(&self.deepseek_import_slot)
            .try_acquire_owned()
            .map_err(|_| Error::new("busy", "Another DeepSeek chat import is running."))
    }

    pub async fn deepseek_import_workspace(&self, id: String) -> Result<TargetWorkspace, Error> {
        let profile = self.profile.clone();
        let _disk = self.disk.lock().await;
        tokio::task::spawn_blocking(move || {
            let registry = workspace::Owned::open(&profile).map_err(|_| Error::workspace())?;
            let item = registry.select(&id).ok_or_else(Error::workspace)?;
            let path = workspace::canonical_directory(Path::new(item.path()))
                .map_err(|_| Error::workspace())?;
            if path != item.path() {
                return Err(Error::workspace());
            }
            Ok(TargetWorkspace { id, path })
        })
        .await
        .map_err(|_| Error::workspace())?
    }

    pub async fn stage_deepseek_archive(&self) -> Result<File, Error> {
        let profile = self.profile.clone();
        tokio::task::spawn_blocking(move || import::stage(&profile))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(Error::staging)
    }

    pub async fn launch_deepseek_import(
        self: &Arc<Self>,
        source: ImportSource,
        target: TargetWorkspace,
        config: Config,
        permit: OwnedSemaphorePermit,
    ) -> mpsc::Receiver<Value> {
        let (sender, receiver) = mpsc::channel(8);
        let chat = Arc::clone(self);
        self.spawn(async move {
            let _permit = permit;
            let outcome = chat
                .import_deepseek(source, &target, config, &sender)
                .await
                .unwrap_or_else(Error::outcome);
            chat.send_import_line(&sender, json!({"type":"outcome","outcome":outcome}))
                .await;
        })
        .await;
        receiver
    }

    async fn import_deepseek(
        &self,
        source: ImportSource,
        target: &TargetWorkspace,
        config: Config,
        sender: &mpsc::Sender<Value>,
    ) -> Result<Value, Error> {
        let (file, reused_at) = match source {
            ImportSource::Archive(file) => (file, None),
            ImportSource::Account(file, metadata) => {
                self.download_deepseek_export(file, metadata, config, sender)
                    .await?
            }
        };
        let mut archive =
            tokio::task::spawn_blocking(move || Archive::open(file, config.max_entry_bytes))
                .await
                .map_err(|_| Error::staging())?
                .map_err(|error| Error::new(error.reason, error.message))?;
        let ranked = archive.index().to_vec();
        let rank: HashMap<_, _> = ranked
            .iter()
            .enumerate()
            .map(|(i, row)| (row.id.as_str(), i))
            .collect();
        let total = config.max_sessions.min(ranked.len());
        let mut session_ids = Vec::with_capacity(total);
        let mut skipped = Vec::new();
        let mut attempted = 0;
        if !self
            .send_import_line(sender, json!({"type":"progress","done":0,"total":total}))
            .await
        {
            return Err(cancelled());
        }
        while session_ids.len() < total && attempted < ranked.len() {
            let end = (attempted + total - session_ids.len()).min(ranked.len());
            let batch = archive.archive_order(&ranked[attempted..end]);
            for row in batch {
                if self.closing.load(Ordering::Relaxed) || sender.is_closed() {
                    return Err(cancelled());
                }
                let profile = self.profile.clone();
                let limits = self.attachment_config();
                let read = tokio::task::spawn_blocking(move || {
                    let result = read_conversation(&mut archive, &profile, &row, config, limits);
                    (archive, row.id, result)
                })
                .await
                .map_err(|_| Error::staging())?;
                archive = read.0;
                if self.closing.load(Ordering::Relaxed) || sender.is_closed() {
                    return Err(cancelled());
                }
                attempted += 1;
                let (id, (title, result)) = (read.1, read.2);
                let result = match result {
                    Ok(converted) => self.commit_deepseek_import(target, converted, sender).await,
                    Err(error) => Err(error),
                };
                match result {
                    Ok(session) => {
                        session_ids.push((rank[id.as_str()], session));
                        if !self
                            .send_import_line(
                                sender,
                                json!({"type":"progress","done":session_ids.len(),"total":total}),
                            )
                            .await
                        {
                            return Err(cancelled());
                        }
                    }
                    Err(error) if matches!(error.reason, "workspace-not-found" | "cancelled") => {
                        return Err(error)
                    }
                    Err(error) => skipped
                        .push(json!({"conversationId":id,"title":title,"reason":error.message})),
                }
            }
        }
        session_ids.sort_unstable_by_key(|(rank, _)| *rank);
        let sessions: Vec<_> = session_ids.into_iter().map(|(_, id)| id).collect();
        let mut outcome = ok(json!({
            "workspaceId":target.id,
            "workspacePath":target.path,
            "sessionIds":sessions,
            "conversationCount":ranked.len(),
            "omittedByLimit":ranked.len() - attempted,
            "skipped":skipped,
        }));
        if let Some(time) = reused_at {
            outcome["reusedExportAt"] = json!(time);
        }
        Ok(outcome)
    }

    async fn commit_deepseek_import(
        &self,
        target: &TargetWorkspace,
        converted: Converted,
        sender: &mpsc::Sender<Value>,
    ) -> Result<String, Error> {
        let _disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) || sender.is_closed() {
            return Err(cancelled());
        }
        let id = format!("session-{}", Uuid::new_v4());
        let target_id = target.id.clone();
        let path = target.path.clone();
        let profile = self.profile.clone();
        let settings = Arc::clone(&self.settings);
        let owner = Arc::clone(&self.owner);
        let send_id = id.clone();
        let (state, item) = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            commit(&profile, &settings, &target_id, &path, &send_id, converted)
        })
        .await
        .map_err(|_| storage_failure())??;
        self.attach(&id, state);
        self.workspace_changed(&item, None);
        Ok(id)
    }

    async fn send_import_line(&self, sender: &mpsc::Sender<Value>, line: Value) -> bool {
        tokio::select! {
            _ = self.import_cancelled(sender) => false,
            result = sender.send(line) => result.is_ok(),
        }
    }

    async fn import_cancelled(&self, sender: &mpsc::Sender<Value>) {
        while !self.closing.load(Ordering::Relaxed) {
            tokio::select! {
                _ = sender.closed() => return,
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }

    async fn download_deepseek_export(
        &self,
        staged: File,
        metadata: authorization::deepseek_account::Metadata,
        config: Config,
        sender: &mpsc::Sender<Value>,
    ) -> Result<(File, Option<u64>), Error> {
        use authorization::deepseek_account::ChatHistoryOptions;

        let mut access = self
            .authorization
            .open_deepseek_chat_export(metadata)
            .await
            .map_err(|_| {
                Error::new(
                    "account-request-failed",
                    "The signed-in DeepSeek account is unavailable.",
                )
            })?
            .ok_or_else(|| {
                Error::new(
                    "signed-out",
                    "Sign in to DeepSeek before importing from your account.",
                )
            })?;
        let mut file = tokio::fs::File::from_std(staged);
        let (cancel, mut read_cancel) = watch::channel(false);
        let download = access.download(
            &mut file,
            ChatHistoryOptions {
                max_bytes: config.max_upload_bytes,
                poll_interval_ms: config.export_poll_interval_ms,
                wait_timeout_ms: config.export_wait_timeout_ms,
            },
            &mut read_cancel,
            |line| {
                let _ = sender.try_send(line);
            },
        );
        let result = tokio::select! {
            _ = self.import_cancelled(sender) => {
                cancel.send_replace(true);
                return Err(cancelled());
            }
            result = download => result.map_err(|error| Error::new(error.reason, error.message))?,
        };
        file.flush().await.map_err(|_| Error::staging())?;
        Ok((
            file.into_std().await,
            result.reused.then_some(result.exported_at),
        ))
    }
}

fn cancelled() -> Error {
    Error::new("cancelled", "The DeepSeek chat import was cancelled.")
}

fn storage_failure() -> Error {
    Error::new(
        "session-write-failed",
        "The Host could not store the imported session in its workspace.",
    )
}

fn read_conversation(
    archive: &mut Archive<File>,
    profile: &Path,
    row: &super::super::deepseek_import_archive::IndexItem,
    config: Config,
    limits: super::super::request_image::Config,
) -> (Option<String>, Result<Converted, Error>) {
    let raw = match archive.read_conversation(&row.id) {
        Ok(raw) => raw,
        Err(error) => return (None, Err(Error::new(error.reason, error.message))),
    };
    let title = raw["title"].as_str().map(|text| {
        let end = text.floor_char_boundary(config.max_title_bytes.min(text.len()));
        text[..end].to_owned()
    });
    let result = convert::convert(
        raw,
        &row.id,
        row.inserted_at,
        config.max_title_bytes,
        |file| imported_image(archive, profile, &row.id, limits, file),
    )
    .map_err(|error| Error::new(error.reason, error.message));
    (title, result)
}

fn imported_image(
    archive: &mut Archive<File>,
    profile: &Path,
    conversation: &str,
    limits: super::super::request_image::Config,
    file: &FileEntry,
) -> Option<Value> {
    if !file.is_image {
        return None;
    }
    let path = file.export_path.as_deref()?;
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    let mime = attachments::Mime::parse(match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    })?;
    let bytes = archive
        .read_image(conversation, path, limits.max_image_bytes as u64)
        .ok()??;
    let reference =
        attachments::publish_image_bytes(profile, bytes, mime, Some(&file.file_name), limits)
            .ok()?;
    Some(json!({"type":"image","attachment":reference}))
}

fn commit(
    profile: &Path,
    settings: &Settings,
    workspace_id: &str,
    path: &str,
    id: &str,
    converted: Converted,
) -> Result<(SessionState, workspace::Item), Error> {
    let mut registry = workspace::Owned::open(profile).map_err(|_| Error::workspace())?;
    let item = registry.select(workspace_id).ok_or_else(Error::workspace)?;
    if item.path() != path
        || workspace::canonical_directory(Path::new(path))
            .as_deref()
            .ok()
            != Some(path)
    {
        return Err(Error::workspace());
    }
    let snapshot = settings.snapshot();
    let preset = workspace_config::permission(settings, path, snapshot.permission_default())
        .map_err(|_| storage_failure())?;
    let mut header = Header::new(id.into(), path.into(), converted.created_at);
    header.agent_preset =
        workspace_config::agent_preset(settings, path, snapshot.new_session_preset())
            .map_err(|_| storage_failure())?;
    let store = Store::open(profile).map_err(|_| storage_failure())?;
    let time = converted
        .events
        .last()
        .and_then(|event| event["time"].as_u64())
        .unwrap_or(converted.created_at);
    let (writer, policy) = store
        .create_seeded(
            &header,
            time,
            &converted.events,
            &permission_rows(preset, "default"),
        )
        .map_err(|_| storage_failure())?;
    drop(writer);
    let mut events = converted.events;
    events.extend(policy);
    let state = SessionState::recover(&header, &events).map_err(|_| storage_failure())?;
    let attached = match registry.attach(workspace_id, id, path) {
        Ok(Some(item)) => item,
        Ok(None) => item,
        Err(_) => {
            // An atomic registry rename may have committed before its directory flush failed.
            let saved = workspace::Owned::open(profile).map_err(|_| storage_failure())?;
            if let Some(item) = saved
                .select(workspace_id)
                .filter(|_| saved.session_root(id, path).is_some())
            {
                return Ok((state, item));
            }
            store
                .delete_session(profile, id)
                .map_err(|_| storage_failure())?;
            return Err(storage_failure());
        }
    };
    Ok((state, attached))
}
