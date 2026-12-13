//! Session-scoped receipt authority for streamed attachments.

use super::*;
use crate::{attachments::StagedAttachment, file_store::FileReference};
use tokio::sync::Semaphore;

pub(super) struct FileUploads {
    sessions: Mutex<HashMap<String, SessionUploads>>,
    slots: Arc<Semaphore>,
}

struct SessionUploads {
    generation: Uuid,
    cancel: watch::Sender<bool>,
    staged: HashMap<String, StagedUpload>,
}

struct StagedUpload {
    attachment: StagedAttachment,
    bound: Option<BoundUpload>,
}

struct BoundUpload {
    rpc_id: String,
    message_id: String,
}

pub(crate) struct FileUploadPermit {
    pub profile: PathBuf,
    _owner: Arc<fs::File>,
    pub cancel: watch::Receiver<bool>,
    pub max_bytes: u64,
    session: String,
    generation: Uuid,
    _slot: OwnedSemaphorePermit,
}

impl FileUploads {
    pub(super) fn new() -> Self {
        Self {
            sessions: Mutex::default(),
            slots: Arc::new(Semaphore::new(4)),
        }
    }

    pub(super) fn close(&self) {
        self.slots.close();
        self.sessions.lock().unwrap().clear();
    }

    pub(super) fn retire_session(&self, id: &str) {
        self.sessions.lock().unwrap().remove(id);
    }

    pub(super) fn resolve<'a>(
        &self,
        session: &str,
        rpc_id: &str,
        receipts: impl Iterator<Item = &'a str>,
    ) -> Result<HashMap<String, StagedAttachment>, Value> {
        let sessions = self.sessions.lock().unwrap();
        let uploads = sessions.get(session);
        receipts
            .map(|receipt| {
                let staged = uploads
                    .and_then(|uploads| uploads.staged.get(receipt))
                    .ok_or_else(file_not_staged)?;
                if staged
                    .bound
                    .as_ref()
                    .is_some_and(|bound| bound.rpc_id != rpc_id)
                {
                    return Err(media_error(attachments::Error(
                        "FILE_RECEIPT_IN_USE",
                        "This attachment receipt is already bound to another prompt.",
                    )));
                }
                Ok((receipt.to_owned(), staged.attachment.clone()))
            })
            .collect()
    }

    pub(super) fn bind(
        &self,
        session: &str,
        rpc_id: &str,
        message_id: &str,
        receipts: &HashMap<String, StagedAttachment>,
    ) {
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(uploads) = sessions.get_mut(session) {
            for receipt in receipts.keys() {
                let staged = uploads
                    .staged
                    .get_mut(receipt)
                    .expect("checked under disk lock");
                if staged.bound.is_none() {
                    staged.bound = Some(BoundUpload {
                        rpc_id: rpc_id.to_owned(),
                        message_id: message_id.to_owned(),
                    });
                }
            }
        }
    }

    pub(super) fn retire_unqueued(&self, session: &str, inbox: &Inbox) {
        let mut sessions = self.sessions.lock().unwrap();
        let Some(uploads) = sessions.get_mut(session) else {
            return;
        };
        uploads.staged.retain(|_, staged| {
            staged.bound.as_ref().is_none_or(|bound| {
                let (kind, reference) = match &staged.attachment {
                    StagedAttachment::File(file) => ("file", json!(file)),
                    StagedAttachment::Image { attachment, .. } => ("image", json!(attachment)),
                };
                inbox.pending().any(|message| {
                    message["id"] == bound.message_id
                        && message["content"].as_array().is_some_and(|parts| {
                            parts.iter().any(|part| part["type"] == kind && part["attachment"] == reference)
                        })
                })
            })
        });
    }
}

impl Chat {
    pub(crate) async fn begin_file_upload(&self, session: &str) -> Result<FileUploadPermit, Value> {
        if !valid_id(session) {
            return Err(bad_request("expected a session ID"));
        }
        let slot = Arc::clone(&self.file_uploads.slots)
            .try_acquire_owned()
            .map_err(|_| {
                failure(
                    "agent-busy",
                    "File upload capacity is busy.",
                    json!({"sessionId":session}),
                )
            })?;
        let _disk = self.disk.lock().await;
        if let Some(refusal) = self.mutation_refusal_internal(session, true) {
            return Err(refusal);
        }
        let live = self.live.lock().unwrap().get(session).map(|live| {
            live.header
                .as_ref()
                .is_some_and(|header| header.origin.as_deref() == Some("subagent"))
        });
        let subagent = if let Some(subagent) = live {
            subagent
        } else {
            let profile = self.profile.clone();
            let owner = Arc::clone(&self.owner);
            let id = session.to_owned();
            tokio::task::spawn_blocking(move || -> io::Result<Option<bool>> {
                let _owner = owner;
                Ok(Store::open(&profile)?
                    .artifacts(Some(&id))?
                    .pop()
                    .filter(|artifact| artifact.header.id == id)
                    .map(|artifact| artifact.header.origin.as_deref() == Some("subagent")))
            })
            .await
            .map_err(|_| internal("could not inspect the upload session"))?
            .map_err(|_| internal("could not inspect the upload session"))?
            .ok_or_else(|| session_not_found(session))?
        };
        if subagent || self.subagents.descriptor(session).is_some() {
            return Err(failure(
                "subagent/attachment-invalid",
                "Subagent conversations do not accept file uploads.",
                json!({"reason":"SUBAGENT_FILE_UNSUPPORTED"}),
            ));
        }
        let mut sessions = self.file_uploads.sessions.lock().unwrap();
        let uploads = sessions
            .entry(session.to_owned())
            .or_insert_with(|| SessionUploads {
                generation: Uuid::new_v4(),
                cancel: watch::channel(false).0,
                staged: HashMap::new(),
            });
        Ok(FileUploadPermit {
            profile: self.profile.clone(),
            _owner: Arc::clone(&self.owner),
            cancel: uploads.cancel.subscribe(),
            max_bytes: (usize::MAX as u64).min(crate::file_store::MAX_FILE_BYTES),
            session: session.to_owned(),
            generation: uploads.generation,
            _slot: slot,
        })
    }

    pub(crate) async fn finish_file_upload(
        &self,
        permit: &FileUploadPermit,
        attachment: StagedAttachment,
    ) -> Value {
        let _disk = self.disk.lock().await;
        if let Some(refusal) = self.mutation_refusal_internal(&permit.session, true) {
            return refusal;
        }
        let mut sessions = self.file_uploads.sessions.lock().unwrap();
        let Some(uploads) = sessions
            .get_mut(&permit.session)
            .filter(|uploads| uploads.generation == permit.generation)
        else {
            return session_not_found(&permit.session);
        };
        let receipt = Uuid::new_v4().to_string();
        let result = ok(match &attachment {
            StagedAttachment::File(file) => json!({"receiptId":receipt,"file":file}),
            StagedAttachment::Image { attachment, .. } => {
                json!({"receiptId":receipt,"image":attachment})
            }
        });
        uploads.staged.insert(receipt, StagedUpload { attachment, bound: None });
        result
    }

    pub(super) async fn read_file_upload(
        &self,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<Option<io::Result<String>>> {
        let args = serde_json::from_str::<Value>(arguments).unwrap_or(Value::Null);
        let Some(path) = args["file_path"]
            .as_str()
            .map(Path::new)
            .filter(|path| path.starts_with(self.profile.join("attachments/v1/files")))
        else {
            return Ok(None);
        };
        let refused = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "File is not an admitted attachment of this session.",
            )
        };
        if *cancel.borrow() || self.file_access(session).await.is_none() {
            return Ok(Some(Err(refused())));
        }
        let events = self.tool_events(session, writer).await?;
        let visible = super::super::session_events::selected(&events)?;
        let reference = visible
            .into_iter()
            .filter(|event| event["type"] == "user/message")
            .flat_map(|event| event["data"]["content"].as_array().into_iter().flatten())
            .filter(|part| part["type"] == "file")
            .filter_map(|part| FileReference::from_value(&part["attachment"]).ok())
            .find(|reference| reference.matches_path(&self.profile, path));
        let Some(reference) = reference else {
            return Ok(Some(Err(refused())));
        };
        let profile = self.profile.clone();
        let owner = Arc::clone(&self.owner);
        let arguments = arguments.to_owned();
        let cancel = cancel.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            if *cancel.borrow() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "File read cancelled.",
                ));
            }
            fs_tools::read_uploaded_file(&profile, &reference, &arguments)
        })
        .await?;
        Ok(Some(result))
    }
}

fn file_not_staged() -> Value {
    media_error(attachments::Error(
        "FILE_NOT_STAGED",
        "This attachment receipt is no longer staged for this session.",
    ))
}
