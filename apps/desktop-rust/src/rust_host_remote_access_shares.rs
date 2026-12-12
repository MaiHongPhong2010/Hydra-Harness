//! Optional local HTTPS share issuer backed by the reusable RemoteAccess registry.
//!
//! The Host authenticates owner creation/revocation and verifies the secure listener
//! and request origin before calling these methods. A one-use proof exchanges for
//! an independent, host-only viewer cookie. Neither credential carries an owner
//! identity. This provider does not implement the experimental Liveshare relay.

use super::remote_access::{
    Action, Binding, Policy, PolicyError, Principal, Registration, Registry, Resource,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hyper::header::HeaderValue;
use hyper::{header, http::uri::Authority, HeaderMap, StatusCode};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::{runtime::Handle, sync::watch};

pub(super) const COOKIE_NAME: &str = "hydra-remote-view";
const PRINCIPAL_KIND: &str = "share-viewer";
const MAX_COOKIE_BYTES: usize = 16 * 1024;

type Digest = [u8; 32];

/// Explicit owner response fields; credentials have no Debug or Serialize implementation.
pub(super) struct Invitation {
    id: String,
    proof: String,
}

impl Invitation {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn proof(&self) -> &str {
        &self.proof
    }
}

/// Owner roster fields exclude both invitation and browser credentials.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ShareView {
    pub id: String,
    pub session_id: String,
    pub state: &'static str,
    pub expires_in_ms: u64,
}

/// A fresh viewer cookie and the issuer-fixed identity it admits.
pub(super) struct Cookie {
    header: HeaderValue,
    peer: Peer,
}

impl Cookie {
    pub fn header(&self) -> &HeaderValue {
        &self.header
    }
    pub fn peer(&self) -> &Peer {
        &self.peer
    }
}

struct Session {
    principal: Principal,
    expires: Instant,
    revoked: watch::Sender<bool>,
}

impl Session {
    fn active(&self) -> bool {
        Instant::now() < self.expires && !*self.revoked.borrow()
    }

    async fn ended(&self) {
        let mut changes = self.revoked.subscribe();
        loop {
            if !self.active() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep_until(self.expires.into()) => return,
                changed = changes.changed() => if changed.is_err() { return; },
            }
        }
    }

    fn close(&self) {
        self.revoked.send_replace(true);
    }
}

#[derive(Clone)]
pub(super) struct Peer {
    session: Arc<Session>,
}

impl Peer {
    pub fn principal(&self) -> &Principal {
        &self.session.principal
    }
    pub fn active(&self) -> bool {
        self.session.active()
    }
    pub async fn ended(&self) {
        self.session.ended().await;
    }
}

struct Record {
    authority: String,
    resource: Resource,
    session: Arc<Session>,
    proof: Option<Digest>,
    cookie: Option<Digest>,
}

struct Shared {
    records: Mutex<BTreeMap<String, Record>>,
    registry: Registry,
    changes: watch::Sender<()>,
}

struct SharePolicy {
    shared: Weak<Shared>,
    actions: BTreeSet<Action>,
}

impl Policy for SharePolicy {
    fn bindings(&self, principal: &Principal) -> Result<Vec<Binding>, PolicyError> {
        if principal.kind() != PRINCIPAL_KIND {
            return Ok(Vec::new());
        }
        let Some(shared) = self.shared.upgrade() else {
            return Ok(Vec::new());
        };
        let Some(subject) = principal.subject() else {
            return Ok(Vec::new());
        };
        let records = shared.records.lock().map_err(|_| PolicyError)?;
        let Some(record) = records.get(subject) else {
            return Ok(Vec::new());
        };
        if record.cookie.is_none()
            || !record.session.active()
            || record.session.principal != *principal
        {
            return Ok(Vec::new());
        }
        Ok(vec![Binding {
            resource: record.resource.clone(),
            actions: self.actions.clone(),
            condition: None,
        }])
    }
}

/// One scoped policy registration and a bounded set of pending/issued local grants.
/// Dropping the service revokes every Peer and removes the policy registration.
pub(super) struct Shares {
    shared: Arc<Shared>,
    _registration: Registration,
    lifetime: Duration,
    capacity: usize,
}

impl Shares {
    pub fn new(registry: &Registry, lifetime: Duration, capacity: usize) -> io::Result<Self> {
        if lifetime.is_zero() || capacity == 0 || Instant::now().checked_add(lifetime).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid local share limits",
            ));
        }
        let runtime = Handle::try_current()
            .map_err(|_| io::Error::other("local shares require a Tokio runtime"))?;
        let (changes, _) = watch::channel(());
        let shared = Arc::new(Shared {
            records: Mutex::new(BTreeMap::new()),
            registry: registry.clone(),
            changes,
        });
        let actions = ["session/history", "session/list", "event:session/events"]
            .into_iter()
            .map(|value| Action::new(value).expect("fixed share action"))
            .collect();
        let policy = SharePolicy {
            shared: Arc::downgrade(&shared),
            actions,
        };
        let registration = registry
            .register(PRINCIPAL_KIND, Arc::new(policy))
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "share-viewer policy already registered",
                )
            })?;
        runtime.spawn(expire(Arc::downgrade(&shared)));
        Ok(Self {
            shared,
            _registration: registration,
            lifetime,
            capacity,
        })
    }

    /// Live grants across this Host's aliases, newest first with stable ID ties.
    /// Reading the roster neither consumes invitations nor extends their lifetime.
    pub fn list(&self) -> Vec<ShareView> {
        let now = Instant::now();
        let Ok(records) = self.shared.records.lock() else {
            return Vec::new();
        };
        let mut views: Vec<_> = records
            .iter()
            .filter(|(_, record)| record.session.active())
            .map(|(id, record)| {
                (
                    record.session.expires,
                    ShareView {
                        id: id.clone(),
                        session_id: record.resource.id().expect("share session resource").into(),
                        state: if record.cookie.is_some() {
                            "redeemed"
                        } else {
                            "pending"
                        },
                        expires_in_ms: record
                            .session
                            .expires
                            .saturating_duration_since(now)
                            .as_millis()
                            .min(u64::MAX as u128) as u64,
                    },
                )
            })
            .collect();
        views.sort_by(|(left_expiry, left), (right_expiry, right)| {
            right_expiry
                .cmp(left_expiry)
                .then_with(|| left.id.cmp(&right.id))
        });
        views.into_iter().map(|(_, view)| view).collect()
    }

    /// Host must verify ownership of this Session before creating its invitation.
    /// Expiry begins now and does not extend when the invitation is redeemed.
    pub fn create(&self, session_id: &str, authority: &str) -> Result<Invitation, StatusCode> {
        let resource = Resource::session(session_id).map_err(|_| StatusCode::BAD_REQUEST)?;
        let authority = canonical_authority(authority).ok_or(StatusCode::BAD_REQUEST)?;
        let proof = random_token()?;
        let id = uuid::Uuid::new_v4().to_string();
        let principal = Principal::delegated(PRINCIPAL_KIND, &id)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let expires = Instant::now()
            .checked_add(self.lifetime)
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
        let (revoked, _) = watch::channel(false);
        let session = Arc::new(Session {
            principal,
            expires,
            revoked,
        });
        let expired = {
            let mut records = self
                .shared
                .records
                .lock()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let expired = prune(&mut records);
            if records.len() >= self.capacity {
                drop(records);
                finish_removed(&self.shared, expired);
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            if records.contains_key(&id) {
                drop(records);
                finish_removed(&self.shared, expired);
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            }
            records.insert(
                id.clone(),
                Record {
                    authority,
                    resource,
                    session: session.clone(),
                    proof: Some(hash(&proof)),
                    cookie: None,
                },
            );
            expired
        };
        finish_removed(&self.shared, expired);
        self.shared.changes.send_replace(());
        Ok(Invitation { id, proof })
    }

    /// Atomically consumes one proof without accepting caller-supplied principals.
    /// The Host must enforce HTTPS, origin and request-source policy first.
    pub fn redeem(&self, proof: &str, authority: &str) -> Result<Cookie, StatusCode> {
        if !valid_token(proof) {
            return Err(StatusCode::GONE);
        }
        let authority = canonical_authority(authority).ok_or(StatusCode::BAD_REQUEST)?;
        let proof = hash(proof);
        let token = random_token()?;
        let token_hash = hash(&token);
        let peer = {
            let mut records = self
                .shared
                .records
                .lock()
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let Some(record) = records
                .values_mut()
                .find(|record| record.proof == Some(proof))
            else {
                return Err(StatusCode::GONE);
            };
            if record.authority != authority {
                return Err(StatusCode::FORBIDDEN);
            }
            if !record.session.active() {
                return Err(StatusCode::GONE);
            }
            // Construct the header before committing the one-time exchange.
            let remaining = record
                .session
                .expires
                .saturating_duration_since(Instant::now())
                .as_secs()
                .max(1);
            let mut header = HeaderValue::from_str(&format!("{COOKIE_NAME}={token}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={remaining}"))
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            header.set_sensitive(true);
            // Recheck the monotonic deadline immediately before issuing the credential.
            if !record.session.active() {
                return Err(StatusCode::GONE);
            }
            record.proof = None;
            record.cookie = Some(token_hash);
            Cookie {
                header,
                peer: Peer {
                    session: record.session.clone(),
                },
            }
        };
        self.shared.registry.invalidate();
        Ok(peer)
    }

    /// Duplicate cookie names or an absent/expired credential never admit a Peer.
    pub fn authenticate(&self, headers: &HeaderMap, authority: &str) -> Option<Peer> {
        let authority = canonical_authority(authority)?;
        let token = cookie_token(headers)?;
        let token = hash(&token);
        let records = self.shared.records.lock().ok()?;
        let record = records.values().find(|record| {
            record.cookie == Some(token) && record.authority == authority && record.session.active()
        })?;
        Some(Peer {
            session: record.session.clone(),
        })
    }

    /// Owner-authorized revocation also closes every previously admitted stream.
    pub fn revoke(&self, id: &str) -> bool {
        let removed = self
            .shared
            .records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id);
        let present = removed.is_some();
        finish_removed(&self.shared, removed.into_iter().collect());
        present
    }
}

impl Drop for Shares {
    fn drop(&mut self) {
        let records = {
            let mut records = self
                .shared
                .records
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *records)
        };
        finish_removed(&self.shared, records.into_values().collect());
    }
}

fn prune(records: &mut BTreeMap<String, Record>) -> Vec<Record> {
    let expired: Vec<_> = records
        .iter()
        .filter(|(_, record)| !record.session.active())
        .map(|(id, _)| id.clone())
        .collect();
    expired
        .into_iter()
        .filter_map(|id| records.remove(&id))
        .collect()
}

fn finish_removed(shared: &Shared, removed: Vec<Record>) {
    if removed.is_empty() {
        return;
    }
    for record in removed {
        record.session.close();
    }
    shared.registry.invalidate();
    shared.changes.send_replace(());
}

// One worker serves the bounded pool. It holds no service ownership while asleep.
async fn expire(shared: Weak<Shared>) {
    let mut changes = {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.changes.subscribe()
    };
    loop {
        let Some(current) = shared.upgrade() else {
            return;
        };
        let (removed, deadline) = {
            let Ok(mut records) = current.records.lock() else {
                return;
            };
            let removed = prune(&mut records);
            let deadline = records.values().map(|record| record.session.expires).min();
            (removed, deadline)
        };
        finish_removed(&current, removed);
        drop(current);
        match deadline {
            Some(deadline) => tokio::select! {
                _ = tokio::time::sleep_until(deadline.into()) => {},
                changed = changes.changed() => if changed.is_err() { return; },
            },
            None => {
                if changes.changed().await.is_err() {
                    return;
                }
            }
        }
    }
}

fn random_token() -> Result<String, StatusCode> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn valid_token(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|decoded| decoded.len() == 32)
}

fn hash(value: &str) -> Digest {
    let mut bytes = [0; 32];
    bytes.copy_from_slice(digest::digest(&digest::SHA256, value.as_bytes()).as_ref());
    bytes
}

fn canonical_authority(value: &str) -> Option<String> {
    if value.is_empty()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || b"/@?#\\".contains(&byte))
    {
        return None;
    }
    let parsed: Authority = value.parse().ok()?;
    if parsed.host().is_empty() {
        return None;
    }
    let suffix = parsed.as_str().strip_prefix(parsed.host())?;
    let port = if suffix.is_empty() {
        443
    } else {
        suffix.strip_prefix(':')?.parse::<u16>().ok()?
    };
    Some(format!("{}:{port}", parsed.host().to_ascii_lowercase()))
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    let mut names = BTreeSet::new();
    let mut credential = None;
    let mut bytes = 0usize;
    for header in headers.get_all(header::COOKIE) {
        bytes = bytes.checked_add(header.as_bytes().len())?;
        if bytes > MAX_COOKIE_BYTES {
            return None;
        }
        for pair in header.to_str().ok()?.split(';') {
            let (name, value) = pair.trim().split_once('=')?;
            if name.is_empty() || !names.insert(name) {
                return None;
            }
            if name == COOKIE_NAME {
                if !valid_token(value) {
                    return None;
                }
                credential = Some(value.to_owned());
            }
        }
    }
    credential
}

#[cfg(test)]
mod tests {
    use super::super::remote_access::{Decision, Frame};
    use super::*;

    fn headers(cookie: &Cookie) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let pair = cookie.header().to_str().unwrap().split(';').next().unwrap();
        headers.insert(header::COOKIE, HeaderValue::from_str(pair).unwrap());
        headers
    }
    fn action(value: &str) -> Action {
        Action::new(value).unwrap()
    }

    #[tokio::test]
    async fn one_time_exchange_issues_only_bound_session_permissions() {
        let registry = Registry::default();
        let shares = Shares::new(&registry, Duration::from_secs(60), 2).unwrap();
        let invitation = shares.create("a", "LOCALHOST:443").unwrap();
        assert_eq!(invitation.proof().len(), 43);
        assert_eq!(
            shares.redeem(invitation.proof(), "other:443").err(),
            Some(StatusCode::FORBIDDEN)
        );
        let cookie = shares.redeem(invitation.proof(), "localhost").unwrap();
        assert_eq!(
            shares.redeem(invitation.proof(), "localhost").err(),
            Some(StatusCode::GONE)
        );
        let wire = cookie.header().to_str().unwrap();
        assert!(wire.contains("; Secure; HttpOnly; SameSite=Strict;"));
        assert!(!wire.contains("Domain="));
        assert!(!wire.contains(invitation.proof()));
        assert!(!wire.contains(invitation.id()));
        let peer = shares
            .authenticate(&headers(&cookie), "localhost:443")
            .unwrap();
        assert_eq!(peer.principal().kind(), PRINCIPAL_KIND);
        assert!(!peer.principal().is_owner());
        assert_eq!(peer.principal().subject(), Some(invitation.id()));
        let resource = Resource::session("a").unwrap();
        for name in ["session/history", "session/list", "event:session/events"] {
            assert_eq!(
                registry.decide(
                    peer.principal(),
                    &action(name),
                    std::slice::from_ref(&resource),
                    None
                ),
                Decision::Allow
            );
        }
        assert!(!registry
            .decide(
                peer.principal(),
                &action("session/history"),
                &[Resource::session("b").unwrap()],
                None
            )
            .allowed());
        assert!(!registry
            .decide(
                peer.principal(),
                &action("session/write"),
                &[resource],
                None
            )
            .allowed());
        assert!(!registry
            .decide(peer.principal(), &action("session/list"), &[], None)
            .allowed());
        assert!(shares
            .authenticate(&headers(&cookie), "localhost:444")
            .is_none());
    }

    #[tokio::test]
    async fn ambiguous_cookie_fields_never_authenticate() {
        let shares = Shares::new(&Registry::default(), Duration::from_secs(60), 1).unwrap();
        let invitation = shares.create("a", "localhost").unwrap();
        let cookie = shares.redeem(invitation.proof(), "localhost").unwrap();
        let mut valid = headers(&cookie);
        let pair = valid
            .get(header::COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        valid.append(header::COOKIE, HeaderValue::from_str(&pair).unwrap());
        assert!(shares.authenticate(&valid, "localhost").is_none());
        let mut unrelated_duplicate = headers(&cookie);
        unrelated_duplicate.append(header::COOKIE, HeaderValue::from_static("other=1; other=2"));
        assert!(shares
            .authenticate(&unrelated_duplicate, "localhost")
            .is_none());
        let mut malformed = HeaderMap::new();
        malformed.insert(
            header::COOKIE,
            HeaderValue::from_static("hydra-remote-view=bad"),
        );
        assert!(shares.authenticate(&malformed, "localhost").is_none());
    }

    #[tokio::test]
    async fn revoke_and_service_drop_close_existing_peers_and_remove_grants() {
        let registry = Registry::default();
        let shares = Shares::new(&registry, Duration::from_secs(60), 2).unwrap();
        let invitation = shares.create("a", "localhost").unwrap();
        let cookie = shares.redeem(invitation.proof(), "localhost").unwrap();
        let peer = cookie.peer().clone();
        let mut follow = registry.subscribe(peer.principal().clone());
        assert!(!follow.next().await.unwrap().is_empty());
        assert!(shares.revoke(invitation.id()));
        assert!(!shares.revoke(invitation.id()));
        assert!(!peer.active());
        tokio::time::timeout(Duration::from_secs(1), peer.ended())
            .await
            .unwrap();
        assert!(shares
            .authenticate(&headers(&cookie), "localhost")
            .is_none());
        assert!(matches!(
            follow.next().await.unwrap().as_slice(),
            [Frame::Remove { .. }]
        ));
        let other = shares.create("b", "localhost").unwrap();
        let other = shares.redeem(other.proof(), "localhost").unwrap();
        drop(shares);
        assert!(!other.peer().active());
        assert!(registry
            .snapshot(other.peer().principal())
            .grants
            .is_empty());
        let _replacement = Shares::new(&registry, Duration::from_secs(60), 1).unwrap();
    }

    #[tokio::test]
    async fn expiry_frees_capacity_and_wakes_issued_streams() {
        let registry = Registry::default();
        let shares = Shares::new(&registry, Duration::from_secs(1), 1).unwrap();
        let invitation = shares.create("a", "localhost").unwrap();
        assert_eq!(
            shares.create("b", "localhost").err(),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        let cookie = shares.redeem(invitation.proof(), "localhost").unwrap();
        let peer = cookie.peer().clone();
        tokio::time::timeout(Duration::from_secs(3), peer.ended())
            .await
            .unwrap();
        assert!(!peer.active());
        assert!(shares
            .authenticate(&headers(&cookie), "localhost")
            .is_none());
        assert!(registry.snapshot(peer.principal()).grants.is_empty());
        assert!(shares.list().is_empty());
        assert!(shares.create("b", "localhost").is_ok());
        assert_eq!(
            shares.redeem(invitation.proof(), "localhost").err(),
            Some(StatusCode::GONE)
        );
    }

    #[tokio::test]
    async fn unredeemed_and_foreign_subjects_have_no_grants() {
        let registry = Registry::default();
        let shares = Shares::new(&registry, Duration::from_secs(60), 1).unwrap();
        let invitation = shares.create("a", "localhost").unwrap();
        let principal = Principal::delegated(PRINCIPAL_KIND, invitation.id()).unwrap();
        assert!(registry.snapshot(&principal).grants.is_empty());
        assert!(shares.revoke(invitation.id()));
        assert_eq!(
            shares.redeem(invitation.proof(), "localhost").err(),
            Some(StatusCode::GONE)
        );
        assert!(shares.create("a", "https://localhost").is_err());
        assert!(shares.create("a", "user@localhost").is_err());
        assert!(shares.create("a", "localhost:invalid").is_err());
        assert!(shares.create("a", "localhost/").is_err());
        assert!(Shares::new(&registry, Duration::from_secs(60), 1).is_err());
    }

    #[tokio::test]
    async fn owner_roster_projects_pending_redeemed_and_revoked_without_credentials() {
        let registry = Registry::default();
        let shares = Shares::new(&registry, Duration::from_secs(60), 2).unwrap();
        let first = shares.create("a", "localhost").unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
        let second = shares.create("b", "trusted-alias:8443").unwrap();
        let views = shares.list();
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].id, second.id());
        assert_eq!(views[0].session_id, "b");
        assert_eq!(views[1].id, first.id());
        assert!(views.iter().all(|view| view.state == "pending"
            && view.expires_in_ms > 0
            && view.expires_in_ms <= 60_000));
        let before = views[1].expires_in_ms;
        let _cookie = shares.redeem(first.proof(), "localhost").unwrap();
        let views = shares.list();
        assert_eq!(views[1].state, "redeemed");
        assert!(views[1].expires_in_ms <= before);
        let projection = serde_json::to_value(&views[1]).unwrap();
        let keys: BTreeSet<_> = projection
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from(["id", "sessionId", "state", "expiresInMs"])
        );
        assert!(shares.revoke(first.id()));
        assert_eq!(shares.list().len(), 1);
        assert_eq!(shares.list()[0].id, second.id());
        assert_eq!(shares.list()[0].state, "pending");
    }
}
