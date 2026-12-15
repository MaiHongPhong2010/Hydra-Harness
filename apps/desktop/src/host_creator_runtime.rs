//! Own a Creator job from explicit card action through durable profile selection.

use super::*;
use crate::{
    creation_card::{self, Brief},
    plugin_bundles::{self, CreationChange},
};

struct CreatorJob {
    session: String,
    child: String,
    package: String,
    proposal: action_cards::Proposal,
    brief: Brief,
    decision: action_cards::Decision,
}

impl Chat {
    /// The dispatcher owns the profile disk lock while admitting a card transition.
    pub(super) async fn creator_act_locked(
        self: &Arc<Self>,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        proposal: action_cards::Proposal,
        mut previous: Option<action_cards::Decision>,
        verb: String,
        payload: Option<Map<String, Value>>,
    ) -> Value {
        if self.closing.load(Ordering::Relaxed) {
            return refused("unavailable");
        }
        let key = (session.to_owned(), proposal.card_id.clone());
        let running = self.creator_jobs.lock().unwrap().get(&key).cloned();
        if let Some(cancel) = running {
            let Some(decision) = previous else {
                return refused("unavailable");
            };
            if verb == "cancel" && decision.phase == "creating" {
                cancel.send_replace(true);
            }
            return settled(&decision);
        }
        if let Some(prior) = previous.as_mut().filter(|prior| {
            matches!(
                prior.phase.as_str(),
                "creating" | "installing" | "unconfirmed"
            )
        }) {
            let profile = self.profile.clone();
            let name = creator_field(prior, "bundleName").map(str::to_owned);
            let selected = tokio::task::spawn_blocking(move || {
                let installed = plugin_bundles::selected_creations(&profile)?;
                Ok::<_, io::Error>(name.and_then(|name| installed.get(&name).cloned()))
            })
            .await;
            match selected {
                Ok(Ok(Some(digest))) => creator_installed(prior, digest),
                Ok(Ok(None)) => prior.phase = "interrupted".into(),
                _ => return refused("unavailable"),
            }
            if self
                .commit_creator_decision(session, writer, prior)
                .await
                .is_err()
            {
                return internal("could not reconcile the Creator selection");
            }
        }
        match verb.as_str() {
            "undo" | "restore" => {
                let Some(mut prior) = previous else {
                    return refused("unavailable");
                };
                let (expected, target, operation) = if verb == "undo" {
                    ("installed", "removed", CreationChange::Undo)
                } else {
                    ("removed", "installed", CreationChange::Restore)
                };
                if prior.phase != expected {
                    return settled(&prior);
                }
                let Some(name) = creator_field(&prior, "bundleName").map(str::to_owned) else {
                    return refused("unavailable");
                };
                let Some(digest) = creator_field(&prior, "bundleSha256").map(str::to_owned) else {
                    return refused("unavailable");
                };
                let profile = self.profile.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    plugin_bundles::select_creation(&profile, &name, &digest, operation)
                })
                .await;
                if !matches!(outcome, Ok(Ok(_))) {
                    return refused("unavailable");
                }
                prior.phase = target.into();
                creator_fields(&mut prior).insert("application".into(), json!("unconfirmed"));
                self.creator_decision_reply(session, writer, &prior).await
            }
            "dismiss" => {
                if let Some(prior) = previous.as_ref().filter(|prior| {
                    matches!(prior.phase.as_str(), "installed" | "removed" | "dismissed")
                }) {
                    return settled(prior);
                }
                self.creator_decision_reply(
                    session,
                    writer,
                    &action_cards::Decision {
                        card_id: proposal.card_id,
                        action: proposal.action,
                        phase: "dismissed".into(),
                        data: None,
                    },
                )
                .await
            }
            "create" => {
                if let Some(prior) = previous.as_ref().filter(|prior| {
                    !matches!(prior.phase.as_str(), "failed" | "cancelled" | "interrupted")
                }) {
                    return settled(prior);
                }
                let Some(brief) = creation_card::brief(&proposal, payload.as_ref()) else {
                    return refused("invalid-location");
                };
                if brief.slot == "sidebar-right" {
                    return refused("unsupported-location");
                }
                let writable = self
                    .live
                    .lock()
                    .unwrap()
                    .get(session)
                    .is_some_and(|live| live.policy.may_write_workspace());
                if !writable {
                    return refused("access-denied");
                }
                let child = Uuid::new_v4().to_string();
                let package = creation_card::package_name(&child);
                let mut data = Map::from_iter([
                    ("slot".into(), json!(brief.slot)),
                    ("childSessionId".into(), json!(child)),
                    ("bundleName".into(), json!(package)),
                ]);
                if let Some(location) = &brief.custom_location {
                    data.insert("customLocation".into(), json!(location));
                }
                let decision = action_cards::Decision {
                    card_id: proposal.card_id.clone(),
                    action: proposal.action.clone(),
                    phase: "creating".into(),
                    data: Some(data),
                };
                if self
                    .commit_creator_decision(session, writer, &decision)
                    .await
                    .is_err()
                {
                    return internal("could not reserve the Creator job");
                }
                let (cancel, signal) = watch::channel(false);
                self.creator_jobs.lock().unwrap().insert(key, cancel);
                let job = CreatorJob {
                    session: session.into(),
                    child,
                    package,
                    proposal,
                    brief,
                    decision: decision.clone(),
                };
                let chat = Arc::clone(self);
                self.spawn(async move {
                    chat.run_creator_job(job, signal).await;
                })
                .await;
                settled(&decision)
            }
            "cancel" => previous
                .as_ref()
                .map_or_else(|| refused("unavailable"), settled),
            _ => refused("unavailable"),
        }
    }

    async fn run_creator_job(
        self: &Arc<Self>,
        mut job: CreatorJob,
        cancelled: watch::Receiver<bool>,
    ) {
        let result = self.generate_creator(&mut job, &cancelled).await;
        match result {
            Ok(digest) => creator_installed(&mut job.decision, digest),
            Err(_) if *cancelled.borrow() => job.decision.phase = "cancelled".into(),
            Err(code) => {
                job.decision.phase = "failed".into();
                creator_fields(&mut job.decision).insert("errorCode".into(), json!(code));
            }
        }
        let _ = self.record_creator_job(&job, None).await;
    }

    async fn generate_creator(
        self: &Arc<Self>,
        job: &mut CreatorJob,
        cancelled: &watch::Receiver<bool>,
    ) -> Result<String, &'static str> {
        let profile = self.profile.clone();
        let child = job.child.clone();
        let source =
            tokio::task::spawn_blocking(move || creation_card::workspace(&profile, &child))
                .await
                .map_err(|_| "creator-workspace")?
                .map_err(|_| "creator-workspace")?;
        let cwd = source.to_str().ok_or("creator-workspace")?.to_owned();
        let prompt = creation_card::prompt(&job.proposal, &job.brief, &job.package, &source);
        let result = self
            .run_creator_member(
                &job.session,
                job.child.clone(),
                cwd,
                &job.proposal.title,
                &prompt,
                cancelled,
            )
            .await
            .map_err(|_| "creator-stopped")?;
        if result["stopReason"] != "completed" || result["structured"]["ready"] != true {
            return Err("creator-incomplete");
        }
        job.decision.phase = "installing".into();
        self.record_creator_job(job, Some(cancelled)).await?;
        let profile = self.profile.clone();
        let name = job.package.clone();
        tokio::task::spawn_blocking(move || creation_card::install(&profile, &source, &name))
            .await
            .map_err(|_| "creator-installation")?
            .map_err(|_| "creator-installation")
    }

    async fn record_creator_job(
        &self,
        job: &CreatorJob,
        before_install: Option<&watch::Receiver<bool>>,
    ) -> Result<(), &'static str> {
        let _disk = self.disk.lock().await;
        if before_install.is_none() {
            self.creator_jobs
                .lock()
                .unwrap()
                .remove(&(job.session.clone(), job.decision.card_id.clone()));
        }
        if before_install
            .is_some_and(|cancel| *cancel.borrow() || self.closing.load(Ordering::Relaxed))
        {
            return Err("creator-stopped");
        }
        let writer = self
            .action_card_writer_locked(&job.session)
            .await
            .map_err(|_| "creator-owner")?;
        let still_owned = writer
            .lock()
            .unwrap()
            .context
            .action_cards
            .decision(&job.decision.card_id)
            .and_then(|prior| creator_field(prior, "childSessionId"))
            == Some(job.child.as_str());
        if !still_owned {
            return Err("creator-owner");
        }
        self.commit_creator_decision(&job.session, &writer, &job.decision)
            .await
            .map_err(|_| "creator-record")
    }

    async fn creator_decision_reply(
        &self,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        decision: &action_cards::Decision,
    ) -> Value {
        match self
            .commit_creator_decision(session, writer, decision)
            .await
        {
            Ok(()) => settled(decision),
            Err(_) => ok(json!({"status":"unconfirmed","reason":"record-failed"})),
        }
    }

    async fn commit_creator_decision(
        &self,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        decision: &action_cards::Decision,
    ) -> io::Result<()> {
        let event = (
            action_cards::DECISION,
            json!(decision),
            json!({"ignorable":true}),
        );
        self.commit_locked(session, writer, vec![event])
            .await
            .map(|_| ())
    }
}

fn creator_field<'a>(decision: &'a action_cards::Decision, name: &str) -> Option<&'a str> {
    decision.data.as_ref()?.get(name)?.as_str()
}

fn creator_fields(decision: &mut action_cards::Decision) -> &mut Map<String, Value> {
    decision.data.get_or_insert_with(Map::new)
}

fn creator_installed(decision: &mut action_cards::Decision, digest: String) {
    decision.phase = "installed".into();
    let data = creator_fields(decision);
    data.insert("bundleSha256".into(), json!(digest));
    data.insert("application".into(), json!("unconfirmed"));
    data.remove("errorCode");
}
