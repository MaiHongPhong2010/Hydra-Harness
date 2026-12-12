//! Web Action Card decisions and their next-request receipts.

use super::*;
use crate::{action_card_plugins, action_cards};
use serde_json::Map;

#[path = "rust_host_creator_runtime.rs"]
mod creator_runtime;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    session_id: String,
    card_id: String,
    verb: String,
    payload: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CardAddress {
    session_id: String,
    card_id: String,
}

fn refused(reason: &'static str) -> Value {
    ok(json!({"status":"refused","reason":reason}))
}

fn settled(decision: &action_cards::Decision) -> Value {
    ok(json!({"status":"settled","decision":decision}))
}

impl Chat {
    pub(crate) fn action_cards_available(&self) -> bool {
        self.surface == Surface::Web && self.native_plugins.enabled(NativePlugin::ActionCards)
    }

    pub(super) fn action_card_root(&self, id: &str) -> bool {
        self.live
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|live| live.header.as_ref().is_none_or(ordinary_header))
    }

    pub(crate) async fn action_card_plugin_info(&self, args: &Value) -> Value {
        if !self.action_cards_available() {
            return refused("unavailable");
        }
        let Ok(address) = serde_json::from_value::<CardAddress>(args.clone()) else {
            return bad_request("invalid recommendation lookup");
        };
        if !valid_card_address(&address.session_id, &address.card_id) {
            return bad_request("invalid Action Card identity");
        }
        let _disk = self.disk.lock().await;
        let writer = match self.action_card_writer_locked(&address.session_id).await {
            Ok(writer) => writer,
            Err(response) => return response,
        };
        let name = {
            let writer = writer.lock().unwrap();
            writer
                .context
                .action_cards
                .proposal(&address.card_id)
                .filter(|proposal| proposal.action == action_card_plugins::ACTION)
                .and_then(|proposal| action_card_plugins::details_name(&proposal.details))
                .map(str::to_owned)
        };
        let Some(name) = name else {
            return refused("unknown");
        };
        let registry = Arc::clone(&self.native_plugins);
        let settings = Arc::clone(&self.settings);
        match tokio::task::spawn_blocking(move || {
            action_card_plugins::describe(&registry, &settings, &name)
        })
        .await
        {
            Ok(Ok(info)) => ok(info),
            _ => internal("could not read the plugin catalog"),
        }
    }

    pub(crate) async fn action_card_act(
        self: &Arc<Self>,
        args: &Value,
        local_origin: bool,
    ) -> Value {
        if !self.action_cards_available() {
            return refused("unavailable");
        }
        let Ok(request) = serde_json::from_value::<Request>(args.clone()) else {
            return bad_request("invalid Action Card request");
        };
        if !valid_card_address(&request.session_id, &request.card_id) {
            return bad_request("invalid Action Card identity");
        }
        if request.verb != "dismiss" && !local_origin {
            return refused("access-denied");
        }
        let chat = Arc::clone(self);
        self.managed(async move {
            let _disk = chat.disk.lock().await;
            let id = request.session_id;
            let writer = match chat.action_card_writer_locked(&id).await {
                Ok(writer) => writer,
                Err(response) => return response,
            };
            let (proposal, prior) = {
                let writer = writer.lock().unwrap();
                let cards = &writer.context.action_cards;
                let Some(proposal) = cards.proposal(&request.card_id) else {
                    return refused("unknown");
                };
                (proposal.clone(), cards.decision(&request.card_id).cloned())
            };
            if proposal.action == crate::creation_card::ACTION {
                return chat
                    .creator_act_locked(
                        &id,
                        &writer,
                        proposal,
                        prior,
                        request.verb,
                        request.payload,
                    )
                    .await;
            }
            if !matches!(request.verb.as_str(), "dismiss" | "enable")
                || request.payload.is_some_and(|payload| !payload.is_empty())
            {
                return refused("unavailable");
            }
            if let Some(prior) = prior
                .as_ref()
                .filter(|prior| !matches!(prior.phase.as_str(), "failed" | "unconfirmed"))
            {
                return settled(prior);
            }
            let reconciling = prior.is_some_and(|prior| prior.phase == "unconfirmed");
            let mut decision = action_cards::Decision {
                card_id: proposal.card_id,
                action: proposal.action,
                phase: "dismissed".into(),
                data: None,
            };
            let enable = request.verb == "enable";
            let name = (decision.action == action_card_plugins::ACTION)
                .then(|| action_card_plugins::details_name(&proposal.details))
                .flatten();
            if enable && name.is_none() {
                return refused("unavailable");
            }
            if let Some(name) = name.filter(|_| enable || reconciling).map(str::to_owned) {
                let registry = Arc::clone(&chat.native_plugins);
                let settings = Arc::clone(&chat.settings);
                let repeats = name == NativePlugin::Repeat.module();
                match tokio::task::spawn_blocking(move || {
                    if enable {
                        return action_card_plugins::enable(&registry, &settings, &name).map(Some);
                    }
                    let info = action_card_plugins::describe(&registry, &settings, &name)?;
                    Ok(
                        (info["enabled"] == true).then(|| action_card_plugins::EnableOutcome {
                            phase: "enabled",
                            data: if info["restartRequired"] == true {
                                json!({"application":"restart-required"})
                            } else {
                                json!({})
                            },
                            changed: false,
                        }),
                    )
                })
                .await
                {
                    Ok(Ok(Some(outcome))) => {
                        decision.phase = if reconciling && outcome.phase == "already-enabled" {
                            "enabled"
                        } else {
                            outcome.phase
                        }
                        .into();
                        decision.data = outcome
                            .data
                            .as_object()
                            .filter(|data| !data.is_empty())
                            .cloned();
                        if outcome.changed {
                            if repeats {
                                chat.reset_repeat_guards();
                            }
                            let _ = chat
                                .host
                                .send(remote_event("settings/updated", json!(["plugins"])));
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) if error.kind() == io::ErrorKind::InvalidInput => {
                        return refused("unavailable");
                    }
                    _ => return ok(json!({"status":"unconfirmed","reason":"operation-error"})),
                }
            }
            let event = (
                action_cards::DECISION,
                json!(decision),
                json!({"ignorable":true}),
            );
            match chat.commit_locked(&id, &writer, vec![event]).await {
                Ok(_) => settled(&decision),
                Err(_) if request.verb == "enable" => {
                    ok(json!({"status":"unconfirmed","reason":"record-failed"}))
                }
                Err(_) => internal("could not record the Action Card decision"),
            }
        })
        .await
    }

    async fn action_card_writer_locked(&self, id: &str) -> Result<Arc<Mutex<Writer>>, Value> {
        if self.mutation_refusal(id).is_some() {
            return Err(refused("not-live-root"));
        }
        let live_root = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .map(|live| live.header.as_ref().is_none_or(ordinary_header));
        let profile = self.profile.clone();
        let target = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let admitted = tokio::task::spawn_blocking(move || -> io::Result<bool> {
            let _owner = owner;
            if workspace::Owned::open(&profile)?
                .archived_sessions()
                .contains(&target)
            {
                return Ok(false);
            }
            if let Some(root) = live_root {
                return Ok(root);
            }
            Ok(Store::open(&profile)?
                .artifacts(Some(&target))?
                .pop()
                .is_some_and(|artifact| ordinary_header(&artifact.header)))
        })
        .await;
        match admitted {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return Err(refused("not-live-root")),
            _ => return Err(internal("could not inspect the Action Card session")),
        }
        match self.title_writer_locked(id).await {
            Ok(Some(writer)) => Ok(writer),
            Ok(None) => Err(refused("not-live-root")),
            Err(_) => Err(internal("could not open the Action Card session")),
        }
    }

    pub(super) async fn record_action_card_status(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<()> {
        if !self.action_cards_available() || !self.action_card_root(id) || *cancel.borrow() {
            return Ok(());
        }
        let _disk = self.disk.lock().await;
        let notice = {
            let writer = writer.lock().unwrap();
            let cards = &writer.context.action_cards;
            cards
                .through()
                .map(|through| status_notice(through, cards.pending()))
        };
        if let Some((through, text)) = notice {
            let data = json!({
                "id":Uuid::new_v4().to_string(),
                "role":"user",
                "content":[{"type":"text","text":text}],
                "source":{"kind":"action-cards","form":"notice","through":through}
            });
            self.commit_locked_with_time(
                id,
                writer,
                vec![("user/message", data, json!({"surfaceOp":"append"}))],
                None,
                Some(cancel.clone()),
            )
            .await?;
        }
        Ok(())
    }
}

fn ordinary_header(header: &Header) -> bool {
    header.origin.is_none() && header.delegation_depth() == 0
}

fn valid_card_address(session: &str, card: &str) -> bool {
    valid_id(session) && !card.is_empty() && card.len() <= 256
}

fn status_notice(through: u64, pending: Vec<action_cards::PendingStatus>) -> (u64, String) {
    let plugin_guidance = pending
        .iter()
        .any(|change| change.decision.action == action_card_plugins::ACTION);
    let creator_guidance = pending
        .iter()
        .any(|change| change.decision.action == crate::creation_card::ACTION);
    let cards: Vec<_> = pending
        .into_iter()
        .map(|change| {
            debug_assert!(change.seq <= through);
            let decision = change.decision;
            let mut status = json!({"action":decision.action,"phase":decision.phase});
            if let Some(proposal) = change.proposal {
                status["title"] = json!(proposal.title);
            }
            if let Some(data) = decision.data.filter(|_| {
                matches!(
                    decision.action.as_str(),
                    action_card_plugins::ACTION | crate::creation_card::ACTION
                )
            }) {
                for name in ["application", "errorCode"] {
                    if let Some(value) = data.get(name) {
                        status[name] = value.clone();
                    }
                }
            }
            status
        })
        .collect();
    let guidance = if plugin_guidance {
        "Plugin cards: a restart-required result applies after restarting Hydra. Failed or unconfirmed changes can be retried from the card. Do not offer a dismissed plugin again in this conversation.\n"
    } else {
        ""
    };
    let creator = if creator_guidance {
        "Creator cards: work starts only from the user's card action. Installed records describe profile selection. Application is unconfirmed until activation is acknowledged. Failed, cancelled or interrupted work can be retried from the existing card.\n"
    } else {
        ""
    };
    (
        through,
        format!(
            "Latest status of action cards from user actions and background work. These are status facts, not a request to start or retry work. Use these receipts instead of the earlier proposal when describing progress.\n{guidance}{creator}Continue with the user’s current request.\n{}",
            json!(cards),
        ),
    )
}
