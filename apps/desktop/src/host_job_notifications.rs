//! Shared Chat ownership for shell processes and durable background completion notices.

use super::*;

struct NoticeDelivery<'a> {
    runtime: &'a jobs::Runtime,
    owner: &'a str,
    notices: Vec<jobs::Notice>,
    committed: bool,
}

impl Drop for NoticeDelivery<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.runtime.release_notices(self.owner, &self.notices);
        }
    }
}

impl Chat {
    pub(super) fn start_job_notifications(self: &Arc<Self>) {
        let mut updates = self.jobs.subscribe();
        let weak = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            let mut sent = HashMap::new();
            while updates.changed().await.is_ok() {
                let Some(chat) = weak.upgrade() else { break };
                if chat.closing.load(Ordering::Relaxed) {
                    break;
                }
                chat.publish_job_lists(&mut sent);
                if chat.deliver_job_notices().await.is_err() {
                    let _ = chat.host.send(json!({"type":"host/agent-error",
                        "message":"Unable to persist a background job notification"}));
                }
            }
        });
        *self.job_notifications.lock().unwrap() = Some(task);
    }

    pub(super) fn job_snapshot(&self, session: &str) -> Option<Value> {
        let jobs = self.jobs.list(session);
        jobs.as_array()
            .is_some_and(|jobs| !jobs.is_empty())
            .then(|| json!({"type":"session/jobs","sessionId":session,"jobs":jobs}))
    }

    fn publish_job_lists(&self, sent: &mut HashMap<String, Value>) {
        let live = self.live.lock().unwrap();
        sent.retain(|session, _| live.contains_key(session));
        for session in live.keys() {
            if let Some(frame) = self.job_snapshot(session) {
                if sent.get(session) != Some(&frame) {
                    let _ = self.mux.send(frame.clone());
                    sent.insert(session.clone(), frame);
                }
            } else if sent.remove(session).is_some() {
                let _ = self
                    .mux
                    .send(json!({"type":"session/jobs","sessionId":session,"jobs":[]}));
            }
        }
    }

    pub(super) fn reset_job_wakes(&self, session: &str, messages: &[Value]) {
        if messages
            .iter()
            .any(|message| message["source"]["kind"] == "user")
        {
            self.job_wakes.lock().unwrap().remove(session);
        }
    }

    async fn deliver_job_notices(self: &Arc<Self>) -> io::Result<()> {
        let config = self.settings.snapshot().jobs();
        self.jobs.configure(config.clone());
        let sessions: Vec<_> = self.live.lock().unwrap().keys().cloned().collect();
        for id in sessions {
            let disk = self.disk.lock().await;
            if self.closing.load(Ordering::Relaxed) {
                return Ok(());
            }
            if self.deleting.lock().unwrap().contains(&id) || self.versions.busy(&id) {
                continue;
            }
            let (idle, maintenance) = {
                let live = self.live.lock().unwrap();
                let Some(session) = live.get(&id) else {
                    continue;
                };
                (
                    session.activity.is_none(),
                    session
                        .activity
                        .as_ref()
                        .is_some_and(|activity| activity.maintenance),
                )
            };
            if maintenance {
                continue;
            }
            let notices = self.jobs.claim_notices(&id);
            if notices.is_empty() {
                continue;
            }
            let mut delivery = NoticeDelivery {
                runtime: &self.jobs,
                owner: &id,
                notices,
                committed: false,
            };
            let spent = self
                .job_wakes
                .lock()
                .unwrap()
                .get(&id)
                .copied()
                .unwrap_or(0);
            let wake = idle
                && config.completion_delivery == jobs::Delivery::Wakeup
                && spent < config.max_consecutive_wakes;
            let message = json!({"id":Uuid::new_v4().to_string(),"role":"user",
                "content":delivery.notices.iter().map(|notice| json!({"type":"text","text":notice.text})).collect::<Vec<_>>(),
                "source":{"kind":"plugin","plugin":"tool-jobs","form":"notice",
                    "summary":delivery.notices.iter().map(|notice| notice.summary.as_str()).collect::<Vec<_>>().join("; "),
                    "rpcId":Uuid::new_v4().to_string()}});
            if self.subagents.resident(&id).is_some() {
                drop(disk);
                let result = self
                    .subagent_notice(id.clone(), message, Target::NextStep, wake)
                    .await;
                if result["ok"] != true {
                    return Err(io::Error::other(
                        "subagent background completion admission failed",
                    ));
                }
                if wake {
                    *self
                        .job_wakes
                        .lock()
                        .unwrap()
                        .entry(id.clone())
                        .or_default() += 1;
                }
                self.jobs.ack_notices(&id, &delivery.notices);
                delivery.committed = true;
                self.settle_subagent_tree(&id).await?;
                continue;
            }
            if wake {
                drop(disk);
                let result = self
                    .admit_prompt(
                        id.clone(),
                        Target::NextStep,
                        message,
                        Prepared::new(Vec::new())
                            .expect("empty attachment batch")
                            .objects,
                        None,
                        None,
                    )
                    .await;
                if result["ok"] == true {
                    *self
                        .job_wakes
                        .lock()
                        .unwrap()
                        .entry(id.clone())
                        .or_default() += 1;
                } else {
                    return Err(io::Error::other("background completion admission failed"));
                }
            } else {
                let Some(writer) = self.title_writer_locked(&id).await? else {
                    continue;
                };
                let splice = self.live.lock().unwrap()[&id]
                    .inbox
                    .append(Target::NextStep, message);
                self.commit_locked(&id, &writer, vec![inbox_row(&splice)])
                    .await?;
            }
            self.jobs.ack_notices(&id, &delivery.notices);
            delivery.committed = true;
        }
        Ok(())
    }

    pub(super) async fn shell_root(&self, id: &str) -> io::Result<PathBuf> {
        let cwd = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .ok_or_else(|| io::Error::other("shell session is unavailable"))?
            .cwd
            .clone();
        let profile = self.profile.clone();
        let id = id.to_owned();
        let use_cwd = self.surface != Surface::Web;
        tokio::task::spawn_blocking(move || {
            fs_tools::session_root(&profile, &id, &cwd, use_cwd)?
                .ok_or_else(|| io::Error::other("Session has no accessible workspace root"))
        })
        .await?
    }

    pub(super) async fn shell_offer(
        &self,
        id: &str,
        settings: &super::super::profile::Snapshot,
    ) -> Option<bool> {
        if !self.native_plugins.enabled(NativePlugin::Shell) || self.shell_root(id).await.is_err() {
            return None;
        }
        Some(
            settings.shell().enable_run_in_background
                && self.native_plugins.enabled(NativePlugin::Jobs),
        )
    }

    pub(super) async fn shell_call(
        &self,
        id: &str,
        settings: &super::super::profile::Snapshot,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<shell::Output> {
        let request = shell::Request::parse(arguments)?;
        let disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) || *cancel.borrow() {
            return Err(io::Error::other("Tool call canceled"));
        }
        let root = self.shell_root(id).await?;
        let directory = self
            .session_working_directory(id)
            .ok_or_else(|| io::Error::other("shell working directory is unavailable"))?;
        let config = settings.shell();
        let mode = self.session_policy(id).sandbox();
        let mut resolved = shell::resolve(
            &config,
            &root,
            Path::new(&directory),
            &self.profile,
            id,
            request,
            mode,
        )?;
        super::super::shell_sandbox::wrap(&mut resolved.spec, mode, &root)?;
        if *cancel.borrow() {
            return Err(io::Error::other("Tool call canceled"));
        }
        if resolved.background {
            if !self.native_plugins.enabled(NativePlugin::Jobs) {
                return Err(io::Error::other("background job controller is unavailable"));
            }
            self.jobs.configure(self.settings.snapshot().jobs());
            let job = self.jobs.start(
                id,
                shell::name(),
                &resolved.label,
                config.max_output_bytes,
                || super::super::process::spawn(resolved.spec),
            )?;
            drop(disk);
            if *cancel.borrow() {
                self.jobs.discard(id, job).await?;
                return Err(io::Error::other("Tool call canceled"));
            }
            return Ok(shell::Output {
                text: format!("started background job {job}"),
                value: json!({"kind":"background","jobId":job.to_string()}),
                aborted: false,
                failed: false,
            });
        }
        let (run, process) = self
            .shell
            .spawn(resolved.spec, config.max_retained_runs)
            .await?;
        drop(disk);
        let result = shell::run(process, resolved.timeout, cancel, resolved.mode).await;
        self.shell.consumed(run).await;
        if let Some(session) = self.live.lock().unwrap().get_mut(id) {
            *session.observations.lock().unwrap() = Observations::default();
        }
        if !*cancel.borrow()
            && result
                .as_ref()
                .is_ok_and(|output| !output.aborted && !output.failed)
        {
            self.record_instruction_touches(id, resolved.changed_paths);
        }
        let _ = self
            .host
            .send(remote_event("file-review/changed", json!([id])));
        result
    }
}
