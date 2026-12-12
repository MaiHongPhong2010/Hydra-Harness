//! Commit personalization preferences and instruction context through the Chat writer.

use super::super::personalization;
use super::*;

impl Chat {
    pub(super) fn record_instruction_touches(&self, id: &str, paths: Vec<PathBuf>) {
        let mut live = self.live.lock().unwrap();
        let Some(session) = live.get_mut(id) else {
            return;
        };
        for path in paths {
            if !session.instruction_touches.contains(&path) {
                session.instruction_touches.push(path);
            }
        }
    }

    pub(super) fn clear_instruction_touches(&self, id: &str) {
        if let Some(session) = self.live.lock().unwrap().get_mut(id) {
            session.instruction_touches.clear();
        }
    }

    /// Caller owns disk; the prepared state is applied only by the ensuing append.
    pub(super) async fn prepare_personalization_locked(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        step: u64,
        instructions_only: bool,
    ) -> io::Result<personalization::Prepared> {
        let profile = self.profile.clone();
        let settings = Arc::clone(&self.settings);
        let (state, visible, top_level) = {
            let writer = writer.lock().unwrap();
            (
                writer.context.personalization.clone(),
                writer.context.visible_events(),
                writer.top_level,
            )
        };
        let (cwd, touches) = {
            let live = self.live.lock().unwrap();
            let session = live
                .get(id)
                .expect("pre-step preparation owns an attached session");
            (
                PathBuf::from(&session.cwd),
                session.instruction_touches.clone(),
            )
        };
        let enabled = personalization::Enabled {
            personalization: !instructions_only
                && self.native_plugins.enabled(NativePlugin::Personalization),
            instructions: self.native_plugins.enabled(NativePlugin::Instructions),
            project_access: false,
        };
        let session = id.to_owned();
        let use_cwd = self.surface != Surface::Web;
        tokio::task::spawn_blocking(move || {
            let mut enabled = enabled;
            enabled.project_access =
                fs_tools::session_root(&profile, &session, &cwd.to_string_lossy(), use_cwd)?
                    .is_some();
            let registry = workspace::Owned::open(&profile)?;
            let root = registry
                .session_root(&session, &cwd.to_string_lossy())
                .map(PathBuf::from);
            personalization::prepare(
                &profile,
                &cwd,
                root.as_deref(),
                &settings.snapshot().personalization(),
                &state,
                &visible,
                step,
                top_level,
                &touches,
                enabled,
            )
        })
        .await?
    }

    /// Reconcile after history replacement before the next request in the same open step.
    pub(super) async fn reconcile_instructions_locked(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        generation: &mut u64,
    ) -> io::Result<()> {
        let _disk = self.disk.lock().await;
        if writer.lock().unwrap().context.generation == *generation {
            return Ok(());
        }
        let prepared = self
            .prepare_personalization_locked(id, writer, 0, true)
            .await?;
        let mut rows: Vec<_> = prepared
            .records
            .into_iter()
            .map(|(kind, data)| row(kind, data))
            .collect();
        rows.extend(
            prepared
                .contexts
                .into_iter()
                .map(|message| ("user/message", message, json!({"surfaceOp":"append"}))),
        );
        if !rows.is_empty() {
            self.commit_locked(id, writer, rows).await?;
        }
        *generation = writer.lock().unwrap().context.generation;
        Ok(())
    }

    pub async fn personalization_rpc(self: &Arc<Self>, method: &str, payload: &Value) -> Value {
        if matches!(method, "settings.listMemories" | "settings.removeMemory")
            && !self.native_plugins.enabled(NativePlugin::Personalization)
        {
            return internal("local memories are unavailable");
        }
        let chat = Arc::clone(self);
        let method = method.to_owned();
        let payload = payload.clone();
        self.managed(async move {
            let _disk = chat.disk.lock().await;
            let profile = chat.profile.clone();
            let owner = Arc::clone(&chat.owner);
            match tokio::task::spawn_blocking(move || {
                let _owner = owner;
                let result = match method.as_str() {
                    "settings.readInstructions" | "settings.writeInstructions" => {
                        let target = match personalization::Target::parse(&payload) {
                            Ok(target) => target,
                            Err(error) => return error.response(),
                        };
                        let root = if let Some(id) = target.workspace_id.as_deref() {
                            let registry = match workspace::Owned::open(&profile) {
                                Ok(registry) => registry,
                                Err(_) => {
                                    return internal("workspace instructions are unavailable")
                                }
                            };
                            let Some(workspace) = registry.select(id) else {
                                return workspace_settings_missing(id);
                            };
                            Some(PathBuf::from(workspace.path()))
                        } else {
                            None
                        };
                        if method == "settings.writeInstructions" {
                            personalization::write_instructions(&profile, root.as_deref(), &payload)
                        } else {
                            personalization::read_instructions(&profile, root.as_deref(), &payload)
                        }
                    }
                    "settings.listMemories" => personalization::list_memories(&profile, &payload),
                    "settings.removeMemory" => personalization::remove_memory(&profile, &payload),
                    _ => unreachable!("registered personalization RPC"),
                };
                match result {
                    Ok(value) => ok(value),
                    Err(error) => error.response(),
                }
            })
            .await
            {
                Ok(result) => result,
                Err(_) => internal("personalization documents are unavailable"),
            }
        })
        .await
    }

    pub(super) async fn memories_command(&self, id: &str, raw: &str) -> Value {
        let _disk = self.disk.lock().await;
        if let Some(refusal) = self.mutation_refusal(id) {
            return refusal;
        }
        let command = Uuid::new_v4().to_string();
        let run = row(
            "command/run",
            json!({"commandId":command,"name":"memories","source":{"kind":"user"}}),
        );
        let (seed, active) = {
            let live = self.live.lock().unwrap();
            let session = live.get(id);
            (
                session.map(Live::seed),
                session.and_then(|session| {
                    session
                        .activity
                        .as_ref()
                        .map(|activity| Arc::clone(&activity.writer))
                }),
            )
        };
        let writer = if let Some(writer) = active {
            writer
        } else {
            let profile = self.profile.clone();
            let session = id.to_owned();
            let owner = Arc::clone(&self.owner);
            let opened = tokio::task::spawn_blocking(move || {
                let _owner = owner;
                open_command_writer(&profile, &session, seed)
            })
            .await;
            let (state, writer, events) = match opened {
                Ok(Ok(Some(opened))) => opened,
                Ok(Ok(None)) => return session_not_found(id),
                _ => return internal("could not open memory controls"),
            };
            let attached = self
                .live
                .lock()
                .unwrap()
                .get(id)
                .map(|session| session.next_seq);
            match attached {
                Some(seq) if seq != state.next_seq => {
                    return internal("session changed before the memory command")
                }
                None => self.attach(id, state),
                _ => {}
            }
            self.publish_committed(id, &events);
            Arc::new(Mutex::new(writer))
        };
        let config = self.settings.snapshot().personalization();
        let (state, top_level) = {
            let writer = writer.lock().unwrap();
            (writer.context.personalization.clone(), writer.top_level)
        };
        let cwd = self
            .session_cwd(id)
            .expect("memory command has an attached session");
        let prepared = personalization::prepare(
            &self.profile,
            Path::new(&cwd),
            None,
            &config,
            &state,
            &[],
            0,
            top_level,
            &[],
            personalization::Enabled {
                personalization: true,
                instructions: false,
                project_access: false,
            },
        );
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(_) => return internal("could not prepare memory controls"),
        };
        let mut rows: Vec<_> = prepared
            .records
            .into_iter()
            .map(|(kind, data)| row(kind, data))
            .collect();
        rows.push(run);
        if self.commit_locked(id, &writer, rows).await.is_err() {
            return internal("could not persist the memory command");
        }
        let state = writer.lock().unwrap().context.personalization.clone();
        let profile = self.profile.clone();
        let raw = raw.to_owned();
        let plan = tokio::task::spawn_blocking(move || {
            personalization::memory_command(&profile, &raw, &state, &config, top_level)
        })
        .await;
        let plan = match plan {
            Ok(Ok(plan)) => plan,
            _ => {
                return self
                    .finish_command(
                        id,
                        &writer,
                        vec![command_done(
                            &command,
                            json!({"kind":"error","text":"Memory controls are unavailable."}),
                        )],
                    )
                    .await
            }
        };
        let mut rows: Vec<_> = plan
            .records
            .into_iter()
            .map(|(kind, data)| row(kind, data))
            .collect();
        rows.push(command_done(&command, plan.result));
        self.finish_command(id, &writer, rows).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn idle_memory_controls_preserve_the_exact_live_agent_and_unadmitted_instruction_touches()
    {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let chat = Chat::open(profile.path().to_owned(), None, true, None, Surface::Web).unwrap();
        let opened = chat.create(&json!({"cwd":work.path()})).await;
        assert_eq!(opened["ok"], true, "{opened}");
        let id = opened["value"]["sessionId"].as_str().unwrap();
        let touch = work.path().join("nested").join("file.txt");
        chat.record_instruction_touches(id, vec![touch.clone()]);
        let observations = Arc::clone(&chat.live.lock().unwrap()[id].observations);
        let result = chat.memories_command(id, "").await;
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["value"]["result"]["kind"], "success");
        {
            let live = chat.live.lock().unwrap();
            assert_eq!(live[id].instruction_touches, [touch]);
            assert!(Arc::ptr_eq(&live[id].observations, &observations));
            let store = Store::open(profile.path()).unwrap();
            let artifact = store.artifacts(Some(id)).unwrap().pop().unwrap();
            assert_eq!(
                live[id].next_seq,
                store.read_owned(&artifact).unwrap().events.len() as u64
            );
        }
        chat.shutdown().await;
    }
}
