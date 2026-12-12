//! Authorize Platform reads and notification actions against the current grant.

use serde::Deserialize;

use super::{deepseek_account, ok, rejected, Runtime};
use deepseek_account::{AccountError, AccountOperation, Metadata, NotificationEvent};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Method {
    Profile,
    Balance,
    Notifications,
    NotificationContent,
    NotificationEvent,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Self::Profile => "deepseekAccount.profile",
            Self::Balance => "deepseekAccount.balance",
            Self::Notifications => "deepseekAccount.notifications",
            Self::NotificationContent => "deepseekAccount.notificationContent",
            Self::NotificationEvent => "deepseekAccount.notificationEvent",
        }
    }

    pub fn unavailable(self) -> Value {
        ok(if self == Self::NotificationEvent {
            json!(false)
        } else {
            Value::Null
        })
    }

    fn operation(
        self,
        id: Option<String>,
        event: Option<NotificationEvent>,
    ) -> Option<AccountOperation> {
        if id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 65_536)
        {
            return None;
        }
        match (self, id, event) {
            (Self::Profile, None, None) => Some(AccountOperation::Profile),
            (Self::Balance, None, None) => Some(AccountOperation::Balance),
            (Self::Notifications, None, None) => Some(AccountOperation::Notifications),
            (Self::NotificationContent, Some(id), None) => {
                Some(AccountOperation::NotificationContent(id))
            }
            (Self::NotificationEvent, Some(id), Some(event)) => {
                Some(AccountOperation::NotificationEvent(id, event))
            }
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    account_id: String,
    #[serde(default)]
    client: Metadata,
    id: Option<String>,
    event: Option<NotificationEvent>,
}

pub(super) struct CachedProfile {
    revision: String,
    outcome: Value,
    initial: bool,
}

impl CachedProfile {
    pub(super) fn initial(revision: String, outcome: Value) -> Self {
        Self {
            revision,
            outcome,
            initial: true,
        }
    }
}

impl Runtime {
    pub(super) async fn platform_rpc(self: &Arc<Self>, method: Method, payload: Value) -> Value {
        let Ok(request) = serde_json::from_value::<Request>(payload) else {
            return rejected("invalid DeepSeek account request");
        };
        if request.account_id.is_empty() || request.account_id.len() > 256 {
            return rejected("invalid DeepSeek account identifier");
        }
        let Some(operation) = method.operation(request.id, request.event) else {
            return rejected("invalid DeepSeek notification request");
        };
        if self.closing.load(std::sync::atomic::Ordering::Acquire) {
            return method.unavailable();
        }
        let mut changed = self.deepseek_revocation();
        let mut stop = self.stop.subscribe();
        let config = self.settings.snapshot().deepseek_account();
        let credentials = Arc::clone(&self.credentials);
        let issuer = config.platform_origin.clone();
        let account_id = request.account_id.clone();
        let record = tokio::task::spawn_blocking(move || {
            let snapshot = credentials.snapshot();
            let Some(record) = snapshot.record("deepseek-account-platform", "default") else {
                return Ok(None);
            };
            let (_, current_issuer) = deepseek_account::grant(record)?;
            Ok::<_, std::io::Error>(
                (current_issuer == issuer && deepseek_account::revision(record)? == account_id)
                    .then(|| record.clone()),
            )
        })
        .await;
        let record = match record {
            Ok(Ok(Some(record))) => record,
            Ok(Ok(None)) => return method.unavailable(),
            _ => return rejected("DeepSeek account is unavailable"),
        };
        if self.settings.snapshot().deepseek_account() != config {
            return method.unavailable();
        }
        if method == Method::Profile {
            let mut profile = self.deepseek_profile.lock().unwrap();
            if *stop.borrow() || changed.has_changed().unwrap_or(true) {
                return method.unavailable();
            }
            if let Some(initial) = profile
                .as_mut()
                .filter(|profile| profile.initial && profile.revision == request.account_id)
            {
                initial.initial = false;
                return ok(initial.outcome.clone());
            }
        }
        let outcome = tokio::select! {
            biased;
            _ = stop.wait_for(|value| *value) => return method.unavailable(),
            _ = changed.changed() => return method.unavailable(),
            outcome = config.read_account(&record, &request.client, operation) => outcome,
        };
        if changed.has_changed().unwrap_or(true)
            || *stop.borrow()
            || self.settings.snapshot().deepseek_account() != config
        {
            return method.unavailable();
        }
        match outcome {
            Err(AccountError::Expired) => {
                let _ = self.reject_deepseek_account(&request.account_id).await;
                method.unavailable()
            }
            outcome if method == Method::Profile => {
                let mut profile = self.deepseek_profile.lock().unwrap();
                if changed.has_changed().unwrap_or(true) {
                    return method.unavailable();
                }
                match outcome {
                    Ok(value) => {
                        *profile = Some(CachedProfile {
                            revision: request.account_id,
                            outcome: value.clone(),
                            initial: false,
                        });
                        ok(value)
                    }
                    Err(_) => ok(profile
                        .as_ref()
                        .filter(|profile| profile.revision == request.account_id)
                        .map_or_else(
                            || json!({"status":"failed"}),
                            |profile| profile.outcome.clone(),
                        )),
                }
            }
            Ok(value) => ok(value),
            Err(_) if method == Method::Balance => ok(json!({"status":"failed"})),
            Err(_) => rejected("DeepSeek account notifications are unavailable"),
        }
    }
}
