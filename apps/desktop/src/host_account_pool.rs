//! Request-local account selection and serialized refresh shared by models and account usage.

use reqwest::RequestBuilder;
use serde_json::{json, Value};
use std::{
    io,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::{broadcast, watch};

use super::{
    accounts,
    credentials::Credentials,
    oauth_chatgpt::{self, Config},
    profile::Settings,
};

pub(super) struct Pool {
    credentials: Arc<Credentials>,
    settings: Arc<Settings>,
    host: broadcast::Sender<Value>,
    stop: watch::Sender<bool>,
    active: RwLock<()>,
    cursor: Mutex<usize>,
    sockets: Arc<super::codex::Runtime>,
}

pub(super) struct Lease {
    token: String,
    account: String,
    pub identity: String,
    pub sockets: Arc<super::codex::Runtime>,
}

impl Lease {
    pub fn websocket_headers(&self, headers: &mut reqwest::header::HeaderMap) -> io::Result<()> {
        for (name, value) in [
            ("authorization", format!("Bearer {}", self.token)),
            ("chatgpt-account-id", self.account.clone()),
            ("originator", "pi".to_owned()),
        ] {
            headers.insert(
                name,
                value
                    .parse()
                    .map_err(|_| io::Error::other("invalid account request header"))?,
            );
        }
        Ok(())
    }

    pub fn connection_key(&self, endpoint: &str, model: &str) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(
            json!([endpoint, model, self.identity, self.token])
                .to_string()
                .as_bytes(),
        )
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
    }
    pub fn headers(&self, request: RequestBuilder) -> RequestBuilder {
        request
            .bearer_auth(&self.token)
            .header("chatgpt-account-id", &self.account)
            .header("originator", "pi")
    }
}

struct CancelOnDrop(watch::Sender<bool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

struct Control {
    stop: watch::Receiver<bool>,
    cancel: watch::Receiver<bool>,
    deadline: tokio::time::Instant,
}

impl Control {
    fn check(&self) -> io::Result<()> {
        if *self.stop.borrow() || *self.cancel.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "account operation stopped",
            ));
        }
        if tokio::time::Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "account operation expired",
            ));
        }
        Ok(())
    }

    fn wait<T>(
        &mut self,
        future: impl std::future::Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        self.check()?;
        tokio::runtime::Handle::current().block_on(async {
            tokio::select! {
                biased;
                _=self.stop.wait_for(|value|*value) => Err(io::Error::new(io::ErrorKind::Interrupted,"account operation stopped")),
                _=self.cancel.wait_for(|value|*value) => Err(io::Error::new(io::ErrorKind::Interrupted,"account operation cancelled")),
                result=tokio::time::timeout_at(self.deadline,future) => result.map_err(|_|io::Error::new(io::ErrorKind::TimedOut,"account operation expired"))?,
            }
        })
    }
}

impl Pool {
    pub fn new(
        credentials: Arc<Credentials>,
        settings: Arc<Settings>,
        host: broadcast::Sender<Value>,
        stop: watch::Sender<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            sockets: super::codex::Runtime::new(stop.clone()),
            credentials,
            settings,
            host,
            stop,
            active: RwLock::new(()),
            cursor: Mutex::new(0),
        })
    }

    pub fn ready(&self) -> io::Result<()> {
        if self.stopped() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "account service stopped",
            ));
        }
        if accounts::read(&self.credentials, accounts::CHATGPT)?.is_empty() {
            return Err(io::Error::other("chatgpt has no connected account"));
        }
        Ok(())
    }

    pub fn stopped(&self) -> bool {
        *self.stop.borrow()
    }

    pub fn ordered(&self) -> io::Result<Vec<String>> {
        self.ready()?;
        let rows = accounts::read(&self.credentials, accounts::CHATGPT)?;
        if rows.is_empty() {
            return Err(io::Error::other("chatgpt has no connected account"));
        }
        let mut cursor = self.cursor.lock().unwrap();
        let start = *cursor % rows.len();
        *cursor = (start + 1) % rows.len();
        Ok(rows[start..]
            .iter()
            .chain(rows[..start].iter())
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect())
    }

    pub fn first(&self) -> io::Result<String> {
        accounts::read(&self.credentials, accounts::CHATGPT)?
            .first()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .ok_or_else(|| io::Error::other("chatgpt has no connected account"))
    }

    /// Identifies a single usable account without rotating, refreshing, or exposing credentials.
    pub fn status_account(&self) -> io::Result<Option<String>> {
        self.ready()?;
        let rows = accounts::read(&self.credentials, accounts::CHATGPT)?;
        status_account(
            &rows,
            &self.settings.snapshot().authorization(),
            oauth_chatgpt::now(),
        )
    }

    pub async fn lease(
        self: &Arc<Self>,
        id: String,
        deadline: tokio::time::Instant,
    ) -> io::Result<Lease> {
        let cancel = watch::channel(false).0;
        let _guard = CancelOnDrop(cancel.clone());
        let pool = Arc::clone(self);
        let task = tokio::task::spawn_blocking(move || {
            let config = pool.settings.snapshot().authorization();
            let mut control = Control {
                stop: pool.stop.subscribe(),
                cancel: cancel.subscribe(),
                deadline,
            };
            let credential = pool.credential(&id, &config, &mut control)?;
            let token = credential["access"]
                .as_str()
                .ok_or_else(|| io::Error::other("account token unavailable"))?
                .to_owned();
            let account = credential["accountId"]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| io::Error::other("account identity unavailable"))?
                .to_owned();
            let identity = json!([
                id,
                accounts::identity(&credential),
                credential.get("hydraNativeAuth")
            ])
            .to_string();
            Ok(Lease {
                token,
                account,
                identity,
                sockets: Arc::clone(&pool.sockets),
            })
        });
        tokio::time::timeout_at(deadline, task)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "account operation expired"))??
    }

    fn credential(&self, id: &str, config: &Config, control: &mut Control) -> io::Result<Value> {
        let _active = self.active.read().unwrap();
        control.check()?;
        let client = config.client()?;
        let mut selected = Value::Null;
        let changed = self
            .credentials
            .modify_record(accounts::CHATGPT, |current| {
                control.check()?;
                let mut rows = accounts::parse(current)?;
                let row = rows
                    .iter_mut()
                    .find(|row| row["id"] == id)
                    .ok_or_else(|| io::Error::other("selected account is unavailable"))?;
                let mut credential = row["credential"].clone();
                if credential["type"] != "oauth" {
                    return Err(io::Error::other("selected account has no OAuth credential"));
                }
                config.check_scope(&credential)?;
                if credential["expires"]
                    .as_f64()
                    .is_some_and(|expires| expires <= oauth_chatgpt::now())
                {
                    credential = control.wait(config.refresh(&client, &credential))?;
                    control.check()?;
                    row["credential"] = credential.clone();
                }
                selected = credential;
                Ok(Some(accounts::record(rows)))
            })?;
        if changed {
            let _=self.host.send(json!({"type":"host/remote-event","event":"credentials/record-updated","args":[accounts::CHATGPT]}));
        }
        Ok(selected)
    }

    pub fn usage(&self, id: &str) -> io::Result<Value> {
        let config = self.settings.snapshot().authorization();
        let (_cancel, cancel) = watch::channel(false);
        let mut control = Control {
            stop: self.stop.subscribe(),
            cancel,
            deadline: tokio::time::Instant::now() + Duration::from_millis(config.usage_timeout_ms),
        };
        let credential = self.credential(id, &config, &mut control)?;
        control.wait(config.usage(&config.client()?, &credential))
    }

    pub async fn shutdown(self: &Arc<Self>) {
        self.stop.send_replace(true);
        self.sockets.shutdown().await;
        let pool = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || {
            let _active = pool.active.write().unwrap();
        })
        .await;
    }
}

fn status_account(rows: &[Value], config: &Config, now: f64) -> io::Result<Option<String>> {
    let [row] = rows else {
        return Err(io::Error::other("request account is not uniquely resolved"));
    };
    let credential = &row["credential"];
    config.check_scope(credential)?;
    if credential["type"] != "oauth"
        || !credential["access"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        || !credential["accountId"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        || !credential["expires"]
            .as_f64()
            .is_some_and(|expires| expires > now)
    {
        return Err(io::Error::other("account credential is unavailable"));
    }
    // Older account records can use an email as their request id; status must not expose it.
    Ok(row["id"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 256
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-:".contains(&byte))
        })
        .map(str::to_owned))
}

#[cfg(test)]
mod status_tests {
    use super::*;

    fn account() -> Value {
        json!({"id":"account-fixture","label":"private@example.test","credential":{
            "type":"oauth","access":"secret-access","refresh":"secret-refresh",
            "accountId":"private-account","expires":2000}})
    }

    #[test]
    fn reports_only_a_single_live_scoped_account_request_id() {
        let config = Config::default();
        let row = account();
        assert_eq!(
            status_account(&[row.clone()], &config, 1000.0).unwrap(),
            Some("account-fixture".into())
        );
        assert!(status_account(&[], &config, 1000.0).is_err());
        assert!(status_account(&[row.clone(), row.clone()], &config, 1000.0).is_err());
        for (field, value) in [
            ("type", json!("api_key")),
            ("expires", json!(1000)),
            ("access", json!("")),
            ("accountId", json!("")),
            ("hydraNativeAuth", json!({"clientId":"different"})),
        ] {
            let mut changed = row.clone();
            changed["credential"][field] = value;
            assert!(
                status_account(&[changed], &config, 1000.0).is_err(),
                "{field}"
            );
        }
        let mut personal = row;
        personal["id"] = json!("private@example.test");
        assert_eq!(status_account(&[personal], &config, 1000.0).unwrap(), None);
    }
}
