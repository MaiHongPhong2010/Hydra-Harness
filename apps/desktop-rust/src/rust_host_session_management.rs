//! Owned session search cuts and serialized conversation-tree deletion.

use super::super::session_queries;
use super::*;

struct SearchCancellation(Arc<AtomicBool>);

impl Drop for SearchCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct Deleting {
    chat: Arc<Chat>,
    ids: HashSet<String>,
}

impl Drop for Deleting {
    fn drop(&mut self) {
        self.chat
            .deleting
            .lock()
            .unwrap()
            .retain(|id| !self.ids.contains(id));
    }
}

struct Metadata {
    header: Header,
    conversation: Option<String>,
}

impl Chat {
    pub async fn search_sessions(self: &Arc<Self>, payload: &Value) -> Value {
        let Some(query) = session_queries::Query::parse(payload) else {
            return bad_request("session.search requires a nonempty query of at most 500 UTF-16 code units without NUL");
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let _cancellation = SearchCancellation(Arc::clone(&cancelled));
        let disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) {
            return internal("Host is shutting down");
        }
        let profile = self.profile.clone();
        let owner = Arc::clone(&self.owner);
        let capture_cancel = Arc::clone(&cancelled);
        let captured = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let mut snapshots = Vec::new();
            for artifact in store.artifacts(None)? {
                session_queries::check_cancelled(&capture_cancel)?;
                if artifact.header.cwd.is_some() {
                    snapshots.push((artifact.header.id.clone(), store.snapshot(artifact)?));
                }
            }
            Ok(snapshots)
        })
        .await;
        drop(disk);
        let snapshots = match captured {
            Ok(Ok(snapshots)) => snapshots,
            _ => return internal("session search could not capture the visible session corpus"),
        };
        let owner = Arc::clone(&self.owner);
        let result = tokio::task::spawn_blocking(move || -> io::Result<Value> {
            let _owner = owner;
            let corpus = snapshots.into_iter().map(|(id, snapshot)| {
                session_queries::check_cancelled(&cancelled)?;
                Ok((id, snapshot.read()?))
            });
            session_queries::search(query, corpus, &cancelled)
        })
        .await;
        match result {
            Ok(Ok(value)) => ok(value),
            Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {
                failure("cancelled", "session search was aborted", json!({}))
            }
            _ => internal("session search could not read a committed conversation surface"),
        }
    }

    pub async fn delete_session(self: &Arc<Self>, payload: &Value) -> Value {
        let Some(id) = payload["sessionId"].as_str().filter(|id| valid_id(id)) else {
            return bad_request("session.delete requires a session ID");
        };
        let chat = Arc::clone(self);
        let id = id.to_owned();
        self.managed(async move { chat.delete_conversation(id).await })
            .await
    }

    async fn delete_conversation(self: &Arc<Self>, requested: String) -> Value {
        let disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) {
            return internal("Host is shutting down");
        }
        let profile = self.profile.clone();
        let owner = Arc::clone(&self.owner);
        let metadata = tokio::task::spawn_blocking(move || -> io::Result<Vec<Metadata>> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let mut result = Vec::new();
            for artifact in store.artifacts(None)? {
                let log = store.read_owned(&artifact)?;
                let conversation = log
                    .events
                    .iter()
                    .rev()
                    .find(|event| {
                        event["type"] == "session/revision"
                            && event["data"]["sessionId"] == artifact.header.id
                    })
                    .and_then(|event| event["data"]["conversationId"].as_str())
                    .map(str::to_owned);
                result.push(Metadata {
                    header: artifact.header,
                    conversation,
                });
            }
            Ok(result)
        })
        .await;
        let metadata = match metadata {
            Ok(Ok(metadata)) => metadata,
            _ => return internal("could not inspect the session deletion set"),
        };
        if metadata.iter().any(|item| {
            item.header.id == requested && item.header.origin.as_deref() == Some("subagent")
        }) {
            return failure(
                "agent-busy",
                "session is owned by a subagent runtime",
                json!({"sessionId":requested,"reason":"subagent-owned"}),
            );
        }
        let ids = deletion_ids(&requested, &metadata);
        {
            let live = self.live.lock().unwrap();
            let mut deleting = self.deleting.lock().unwrap();
            if ids.iter().any(|id| {
                deleting.contains(id)
                    || self.versions.busy(id)
                    || live
                        .get(id)
                        .is_some_and(|session| session.activity.is_some())
            }) {
                return failure(
                    "agent-busy",
                    "session is busy; retry after its current operation",
                    json!({"reason":"deleting"}),
                );
            }
            deleting.extend(ids.iter().cloned());
        }
        for id in &ids {
            self.file_uploads.retire_session(id);
        }
        let _deleting = Deleting {
            chat: Arc::clone(self),
            ids: ids.clone(),
        };
        drop(disk);
        for id in &ids {
            self.title_jobs.retire(id).await;
        }
        if self.drain_subagent_sessions(&ids).await.is_err() {
            return internal("could not drain the session's subagent runtimes");
        }
        for id in &ids {
            if self.jobs.retire_owner(id).await.is_err() {
                return internal("could not stop the session's background processes");
            }
        }
        let _disk = self.disk.lock().await;
        {
            let mut live = self.live.lock().unwrap();
            if ids.iter().any(|id| {
                live.get(id)
                    .is_some_and(|session| session.activity.is_some())
            }) {
                return failure(
                    "agent-busy",
                    "session is busy; retry after its current operation",
                    json!({"reason":"deleting"}),
                );
            }
            for id in &ids {
                live.remove(id);
            }
        }
        for id in &ids {
            self.plan.forget(id);
        }
        self.job_wakes
            .lock()
            .unwrap()
            .retain(|id, _| !ids.contains(id));
        self.selections
            .lock()
            .unwrap()
            .retain(|id, _| !ids.contains(id));
        self.approvals.lock().unwrap().retain(|_, pending| {
            !pending.frame["sessionId"]
                .as_str()
                .is_some_and(|id| ids.contains(id))
        });
        let mut ordered: Vec<_> = ids.into_iter().filter(|id| *id != requested).collect();
        ordered.sort_by(|left, right| {
            let depth = |id: &str| {
                metadata
                    .iter()
                    .find(|item| item.header.id == id)
                    .map_or(0, |item| item.header.delegation_depth())
            };
            depth(right).cmp(&depth(left)).then_with(|| left.cmp(right))
        });
        ordered.push(requested.clone());
        for id in &ordered {
            let profile = self.profile.clone();
            let owner = Arc::clone(&self.owner);
            let selected = id.clone();
            let result = tokio::task::spawn_blocking(move || -> io::Result<_> {
                let _owner = owner;
                Store::open(&profile)?.delete_session(&profile, &selected)?;
                Ok(workspace::Owned::open(&profile)
                    .and_then(|mut registry| registry.remove_session(&selected)))
            })
            .await;
            let updates = match result {
                Ok(Ok(updates)) => updates,
                Ok(Err(error)) => {
                    eprintln!(
                        "hydra: private session deletion failed (kind: {:?}, OS code: {:?})",
                        error.kind(),
                        error.raw_os_error()
                    );
                    return internal("could not delete the private session data");
                }
                Err(_) => return internal("could not delete the private session data"),
            };
            if let Some(office) = &self.office {
                office.release(id).await;
            }
            let _ = self
                .host
                .send(json!({"type":"host/session-removed","sessionId":id,"deleted":true}));
            let (workspaces, archived) =
                match updates {
                    Ok(updates) => updates,
                    Err(_) => return internal(
                        "session data was deleted but workspace membership could not be updated",
                    ),
                };
            for workspace in workspaces {
                self.workspace_changed(&workspace, None);
            }
            if let Some(archived) = archived {
                let _ = self.host.send(
                    json!({"type":"host/archived-sessions-changed","archivedSessionIds":archived}),
                );
            }
        }
        ok(json!({"deleted":true,"sessionIds":ordered}))
    }
}

fn deletion_ids(requested: &str, metadata: &[Metadata]) -> HashSet<String> {
    let conversation = metadata
        .iter()
        .find(|item| item.header.id == requested)
        .and_then(|item| item.conversation.as_deref())
        .unwrap_or(requested);
    let mut ids = HashSet::from([requested.to_owned()]);
    ids.extend(
        metadata
            .iter()
            .filter(|item| {
                item.header.id == conversation || item.conversation.as_deref() == Some(conversation)
            })
            .map(|item| item.header.id.clone()),
    );
    loop {
        let previous = ids.len();
        for item in metadata {
            if item.header.origin.as_deref() == Some("subagent")
                && item
                    .header
                    .parent_session
                    .as_ref()
                    .is_some_and(|parent| ids.contains(parent))
            {
                ids.insert(item.header.id.clone());
            }
        }
        if ids.len() == previous {
            return ids;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletion_closes_revision_conversation_and_subagents_but_not_ordinary_forks() {
        let item =
            |id: &str, parent: Option<&str>, origin: Option<&str>, conversation: Option<&str>| {
                let mut header = Header::new(id.into(), ".".into(), 1);
                header.parent_session = parent.map(str::to_owned);
                header.origin = origin.map(str::to_owned);
                Metadata {
                    header,
                    conversation: conversation.map(str::to_owned),
                }
            };
        let metadata = vec![
            item("root", None, None, None),
            item("revision", Some("root"), None, Some("root")),
            item("child", Some("revision"), Some("subagent"), None),
            item("grandchild", Some("child"), Some("subagent"), None),
            item("fork", Some("root"), None, None),
            item("unrelated", None, None, None),
        ];
        assert_eq!(
            deletion_ids("revision", &metadata),
            HashSet::from([
                "root".into(),
                "revision".into(),
                "child".into(),
                "grandchild".into()
            ])
        );
    }
}
