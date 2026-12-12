//! Session directory authority and the required model context recorded from it.

use super::super::working_directory;
use super::*;

struct Directory {
    original: String,
    selected: Option<String>,
}

impl Directory {
    fn current(&self) -> &str {
        self.selected.as_deref().unwrap_or(&self.original)
    }

    fn response(&self) -> Value {
        ok(json!({"cwd": self.current(), "original": self.original}))
    }
}

impl Chat {
    /// Return the effective directory of an attached Session without changing its workspace grant.
    pub(super) fn session_working_directory(&self, id: &str) -> Option<String> {
        let (original, writer) = {
            let live = self.live.lock().unwrap();
            let session = live.get(id)?;
            (
                session.cwd.clone(),
                session
                    .activity
                    .as_ref()
                    .map(|active| Arc::clone(&active.writer)),
            )
        };
        Some(
            writer
                .and_then(|writer| writer.lock().unwrap().context.working_directory.clone())
                .unwrap_or(original),
        )
    }

    /// Read or move a local Session directory within the saved workspace authority.
    pub async fn working_directory_rpc(self: &Arc<Self>, payload: &Value, set: bool) -> Value {
        let Some(id) = payload["sessionId"].as_str().filter(|id| valid_id(id)) else {
            return bad_request("expected a Session ID");
        };
        let requested = if set {
            let Some(path) = payload["cwd"].as_str() else {
                return bad_request("expected an absolute working directory");
            };
            Some(path.to_owned())
        } else {
            None
        };
        let id = id.to_owned();
        let chat = Arc::clone(self);
        self.managed(async move {
            let _disk = chat.disk.lock().await;
            if let Some(refusal) = chat.mutation_refusal(&id) {
                return refusal;
            }
            let (seed, active) = {
                let live = chat.live.lock().unwrap();
                let session = live.get(&id);
                (
                    session.map(Live::seed),
                    session.and_then(|session| {
                        session
                            .activity
                            .as_ref()
                            .map(|active| Arc::clone(&active.writer))
                    }),
                )
            };
            let directory = match (&seed, &active) {
                (Some(seed), Some(writer)) => Ok(Some(Directory {
                    original: seed.cwd.clone(),
                    selected: writer.lock().unwrap().context.working_directory.clone(),
                })),
                _ => chat.stored_directory(&id, seed.as_ref()).await,
            };
            let directory = match directory {
                Ok(Some(directory)) => directory,
                Ok(None) => return session_not_found(&id),
                Err(_) => return internal("could not read the Session working directory"),
            };
            let Some(requested) = requested else {
                return directory.response();
            };
            let root = directory.original.clone();
            let selected = match tokio::task::spawn_blocking(move || {
                working_directory::requested(&root, &requested)
            })
            .await
            {
                Ok(Ok(path)) => path,
                Ok(Err(error)) => {
                    let code = match error.kind() {
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
                            "WORKING_DIRECTORY_NOT_FOUND"
                        }
                        _ => "WORKING_DIRECTORY_INVALID",
                    };
                    return json!({"ok":false,"error":{"code":code,"message":error.to_string()}});
                }
                Err(_) => return internal("could not validate the working directory"),
            };
            if selected == directory.current() {
                return directory.response();
            }
            let writer = if let Some(writer) = active {
                writer
            } else {
                let profile = chat.profile.clone();
                let owner = Arc::clone(&chat.owner);
                let session = id.clone();
                match tokio::task::spawn_blocking(move || {
                    let _owner = owner;
                    open_command_writer(&profile, &session, seed)
                })
                .await
                {
                    Ok(Ok(Some((state, writer, events)))) => {
                        chat.attach(&id, state);
                        chat.publish_committed(&id, &events);
                        Arc::new(Mutex::new(writer))
                    }
                    _ => {
                        return internal("could not open the Session working directory for writing")
                    }
                }
            };
            let notice = working_directory::notice(directory.current(), &selected, false);
            let splice = chat.live.lock().unwrap()[&id]
                .inbox
                .append(Target::NextStep, notice);
            let rows = vec![
                row(working_directory::CHANGE, json!({"cwd":selected})),
                inbox_row(&splice),
            ];
            if chat.commit_locked(&id, &writer, rows).await.is_err() {
                return internal("could not save the working directory");
            }
            Directory {
                original: directory.original,
                selected: Some(selected),
            }
            .response()
        })
        .await
    }

    async fn stored_directory(
        &self,
        id: &str,
        seed: Option<&SessionSeed>,
    ) -> io::Result<Option<Directory>> {
        let profile = self.profile.clone();
        let owner = Arc::clone(&self.owner);
        let fallback = seed.map(|seed| seed.cwd.clone());
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let Some(artifact) = store.artifacts(Some(&id))?.pop() else {
                return Ok(fallback.map(|original| Directory {
                    original,
                    selected: None,
                }));
            };
            let transcript = store.read_owned(&artifact)?;
            let original = artifact
                .header
                .cwd
                .ok_or_else(|| io::Error::other("Session working directory was not recorded"))?;
            Ok(Some(Directory {
                original,
                selected: transcript.context.working_directory,
            }))
        })
        .await?
    }

    /// Validate the directory before a model request and persist context when its retained value changes.
    pub(super) async fn record_working_directory_context(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<()> {
        let enabled = self
            .native_plugins
            .enabled(NativePlugin::WorkingDirectoryContext);
        let _disk = self.disk.lock().await;
        let selected = writer.lock().unwrap().context.working_directory.clone();
        if *cancel.borrow() || (!enabled && selected.is_none()) {
            return Ok(());
        }
        let original = self.session_cwd(id).ok_or_else(directory_unavailable)?;
        let resolved = tokio::task::spawn_blocking(move || {
            working_directory::resolve(&original, selected.as_deref())
        })
        .await?
        .map_err(|_| directory_unavailable())?;
        if *cancel.borrow() {
            return Ok(());
        }
        let mut rows = Vec::new();
        if let Some(previous) = resolved.recovered_from {
            rows.push(row(working_directory::CHANGE, json!({"cwd":resolved.path})));
            rows.push((
                "user/message",
                working_directory::notice(&previous, &resolved.path, true),
                json!({"surfaceOp":"append"}),
            ));
        }
        let retained = writer
            .lock()
            .unwrap()
            .context
            .nodes()
            .iter()
            .rev()
            .find(|node| {
                node.event["data"]["source"]["sections"]
                    .as_array()
                    .is_some_and(|sections| {
                        sections
                            .iter()
                            .any(|section| section["name"] == "working-directory:current")
                    })
            })
            .is_some_and(|node| working_directory::matches_snapshot(&node.event, &resolved.path));
        if enabled && !retained {
            rows.push((
                "user/message",
                working_directory::snapshot(&resolved.path),
                json!({"surfaceOp":"append"}),
            ));
        }
        if !rows.is_empty() {
            self.commit_locked_with_time(id, writer, rows, None, Some(cancel.clone()))
                .await?;
        }
        Ok(())
    }
}

fn directory_unavailable() -> io::Error {
    super::super::model_failure::new(
        "WORKING_DIRECTORY_UNAVAILABLE",
        "The Session working directory and its original project are unavailable.",
    )
}
