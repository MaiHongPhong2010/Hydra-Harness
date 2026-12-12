//! Authority-bound local Web credentials with durable browser revocation.

use super::{credentials::Credentials, remote_access::Principal};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hyper::header::HeaderValue;
use hyper::{header, http::uri::Authority, HeaderMap, StatusCode};
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

const RECORD: &str = "web-auth/local";
const MAX_AGE: u64 = 30 * 24 * 60 * 60;
const MAX_API_PEERS: usize = 128;
const MAX_COOKIE_BYTES: usize = 16 * 1024;
const MAX_CREDENTIAL_BYTES: usize = 2048;
const MAX_REVOCATIONS: usize = 16 * 1024;
const MAX_BROWSER_LOGINS: usize = 512;

/// Browser logins survive a Host restart, while API credentials belong to their issuing Host.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Browser,
    Api,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    #[serde(rename = "type")]
    record_type: String,
    key: String,
    revoked: BTreeMap<String, u64>,
    #[serde(
        default,
        rename = "browserLogins",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    browser_logins: BTreeMap<String, BrowserRecord>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BrowserRecord {
    audience: String,
    device_id: String,
    recognized: bool,
    last_login_at: u64,
    expires: u64,
}

#[derive(Clone, Copy)]
struct PairedBrowserIssue<'a> {
    device_id: &'a str,
    deadline: Instant,
}

/// Durable HTTPS login identity projected without its signed cookie.
#[derive(Clone, Debug)]
pub(super) struct BrowserLogin {
    pub id: String,
    pub device_id: String,
    pub recognized: bool,
    pub last_login_at: u64,
}

impl BrowserRecord {
    fn view(&self, id: &str) -> BrowserLogin {
        BrowserLogin {
            id: id.to_owned(),
            device_id: self.device_id.clone(),
            recognized: self.recognized,
            last_login_at: self.last_login_at,
        }
    }
}

/// Browser directory failures never contain cookie or signing-key material.
#[derive(Debug)]
pub(super) enum DeviceError {
    Unauthorized,
    Invalid,
    Conflict,
    Storage(io::Error),
}

impl DeviceError {
    fn into_io(self) -> io::Error {
        match self {
            Self::Unauthorized => io::Error::new(
                io::ErrorKind::PermissionDenied,
                "active HTTPS browser login required",
            ),
            Self::Invalid => io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid browser device identity",
            ),
            Self::Conflict => io::Error::new(
                io::ErrorKind::AlreadyExists,
                "browser recognition is already bound",
            ),
            Self::Storage(error) => error,
        }
    }
}

/// A remote logout preserves the requesting device and reports the target outcome.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DeviceLogout {
    Current,
    Unrecognized,
    NotFound,
    Revoked { logins: usize },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    version: u8,
    id: String,
    audience: String,
    kind: Kind,
    issued: u64,
    expires: u64,
}

struct Session {
    id: String,
    owner: String,
    kind: Kind,
    principal: Principal,
    audience: String,
    issued_at: AtomicU64,
    expires: AtomicU64,
    revoked: watch::Sender<bool>,
    claimed: AtomicBool,
}

impl Session {
    fn active(&self) -> bool {
        !*self.revoked.borrow() && self.expires.load(Ordering::Acquire) > now()
    }
}

/// One admitted peer's identity and cancellation signal.
#[derive(Clone)]
pub(super) struct Peer {
    session: Arc<Session>,
}

impl Peer {
    /// Return the opaque identity used to own this peer's live connection.
    pub fn id(&self) -> &str {
        &self.session.id
    }
    /// Distinguish browser persistence from API connection ownership.
    pub fn kind(&self) -> Kind {
        self.session.kind
    }

    /// Return the access identity fixed by the issuer when it admitted this credential.
    pub fn principal(&self) -> &Principal {
        &self.session.principal
    }

    /// Check revocation and absolute expiry before committing an admitted operation.
    pub fn active(&self) -> bool {
        self.session.active()
    }

    /// Resolve when this credential is revoked or reaches its absolute expiry.
    pub async fn ended(&self) {
        let mut changed = self.session.revoked.subscribe();
        loop {
            if !self.active() {
                return;
            }
            let remaining = self
                .session
                .expires
                .load(Ordering::Acquire)
                .saturating_sub(now());
            tokio::select! {
                result = changed.changed() => { if result.is_err() { return; } },
                _ = tokio::time::sleep(Duration::from_secs(remaining)) => {},
            }
        }
    }
}

#[derive(Default)]
struct Live {
    browser: BTreeMap<String, Weak<Session>>,
    api: BTreeMap<String, Arc<Session>>,
}

/// Profile signing identity and launch-token admission owned by one native Host.
pub(super) struct Auth {
    secure: bool,
    audiences: Vec<String>,
    credentials: Credentials,
    key_bytes: Vec<u8>,
    key: hmac::Key,
    launch: String,
    launch_tag: hmac::Tag,
    owner: String,
    stopped: AtomicBool,
    mutation: Mutex<()>,
    live: Mutex<Live>,
}

impl Auth {
    /// Load the profile signing key and bind cookies to the actual listener transport.
    #[cfg(test)]
    pub fn open(profile: &Path, secure: bool) -> io::Result<Arc<Self>> {
        Self::open_for_authorities(profile, secure, &[])
    }

    /// Limit directory operations to the actual listener's canonical authorities.
    pub fn open_for_authorities(
        profile: &Path,
        secure: bool,
        authorities: &[Authority],
    ) -> io::Result<Arc<Self>> {
        let credentials = Credentials::open(profile)?;
        let mut loaded = None;
        credentials.modify_record(RECORD, |prior| {
            let mut stored = match prior {
                Some(value) => stored(value)?,
                None => Stored {
                    version: 1,
                    record_type: "native-web-auth".into(),
                    key: URL_SAFE_NO_PAD.encode(random::<32>()?),
                    revoked: BTreeMap::new(),
                    browser_logins: BTreeMap::new(),
                },
            };
            stored.revoked.retain(|_, expires| *expires > now());
            prune_browser_logins(&mut stored);
            loaded = Some(URL_SAFE_NO_PAD.decode(&stored.key).map_err(|_| invalid())?);
            Ok(Some(json!({"kind":"grant","payload":stored})))
        })?;
        let key_bytes = loaded.expect("credential modifier initializes signing key");
        let key = hmac::Key::new(hmac::HMAC_SHA256, &key_bytes);
        let launch = URL_SAFE_NO_PAD.encode(random::<32>()?);
        let launch_tag = hmac::sign(&key, launch.as_bytes());
        Ok(Arc::new(Self {
            secure,
            audiences: authorities
                .iter()
                .map(|authority| audience(authority, secure))
                .collect(),
            credentials,
            key_bytes,
            key,
            launch,
            launch_tag,
            owner: hex(&random::<16>()?),
            stopped: AtomicBool::new(false),
            mutation: Mutex::new(()),
            live: Mutex::new(Live::default()),
        }))
    }

    /// Return the launch secret for the trusted launcher handoff.
    pub fn launch_token(&self) -> &str {
        &self.launch
    }

    /// Build the trusted launch URL using the listener origin validated by the caller.
    pub fn launch_url(&self, origin: &str) -> String {
        format!("{origin}/?token={}", self.launch_token())
    }

    /// Reveal the existing launch URL only to this listener's active HTTPS browser owner.
    pub fn owner_launch_url(&self, owner: &Peer, origin: &str) -> Result<String, StatusCode> {
        let _mutation = self.mutation.lock().unwrap();
        if self.stopped.load(Ordering::Acquire) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        if !self.secure
            || owner.kind() != Kind::Browser
            || !owner.principal().is_owner()
            || owner.session.owner != self.owner
            || !self.browser_audience_allowed(&owner.session.audience, owner)
        {
            return Err(StatusCode::FORBIDDEN);
        }
        if !owner.active()
            || !self
                .live
                .lock()
                .unwrap()
                .browser
                .get(owner.id())
                .and_then(Weak::upgrade)
                .is_some_and(|session| Arc::ptr_eq(&session, &owner.session))
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let target = origin
            .strip_prefix("https://")
            .and_then(|value| value.parse::<Authority>().ok())
            .filter(|authority| !authority.as_str().contains('@'))
            .ok_or(StatusCode::BAD_REQUEST)?;
        if !self.browser_audience_allowed(&audience(&target, true), owner) {
            return Err(StatusCode::FORBIDDEN);
        }
        let snapshot = self.credentials.snapshot();
        let document = snapshot
            .record("web-auth", "local")
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)
            .and_then(|value| stored(value).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR))?;
        self.check_key(&document)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        if document.revoked.contains_key(owner.id())
            || document
                .browser_logins
                .get(owner.id())
                .is_some_and(|login| {
                    login.audience != owner.session.audience || login.expires <= now()
                })
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(self.launch_url(origin))
    }

    /// End this listener's peers and refuse admission while preserving durable browser logins.
    pub fn stop(&self) {
        let _mutation = self.mutation.lock().unwrap();
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut live = self.live.lock().unwrap();
        for session in live
            .api
            .values()
            .cloned()
            .chain(live.browser.values().filter_map(Weak::upgrade))
        {
            session.revoked.send_replace(true);
        }
        live.api.clear();
        live.browser.clear();
    }

    /// Exchange this Host's launch token for an authority-bound cookie.
    pub fn exchange(
        &self,
        authority: &Authority,
        headers: &HeaderMap,
        token: &str,
        kind: Kind,
    ) -> Result<HeaderValue, StatusCode> {
        if token.len() != self.launch.len()
            || hmac::verify(&self.key, token.as_bytes(), self.launch_tag.as_ref()).is_err()
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        self.mint(authority, Some(headers), kind, None)
    }

    /// Issue a fresh HTTPS browser login for a redeemed invitation.
    pub fn issue_invited_browser(&self, authority: &Authority) -> Result<HeaderValue, StatusCode> {
        if !self.secure {
            return Err(StatusCode::FORBIDDEN);
        }
        self.mint(authority, None, Kind::Browser, None)
    }

    /// Commit an approved pairing's provisional device identity before its absolute deadline.
    pub fn issue_paired_browser(
        &self,
        authority: &Authority,
        device_id: &str,
        deadline: Instant,
    ) -> Result<HeaderValue, StatusCode> {
        if !self.secure {
            return Err(StatusCode::FORBIDDEN);
        }
        if !uuid::Uuid::parse_str(device_id).is_ok_and(|id| {
            id.get_version_num() == 4
                && id.get_variant() == uuid::Variant::RFC4122
                && id.to_string() == device_id
        }) {
            return Err(StatusCode::BAD_REQUEST);
        }
        self.mint(
            authority,
            None,
            Kind::Browser,
            Some(PairedBrowserIssue {
                device_id,
                deadline,
            }),
        )
    }

    fn mint(
        &self,
        authority: &Authority,
        headers: Option<&HeaderMap>,
        kind: Kind,
        pairing: Option<PairedBrowserIssue<'_>>,
    ) -> Result<HeaderValue, StatusCode> {
        let _mutation = self.mutation.lock().unwrap();
        if self.stopped.load(Ordering::Acquire) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let now = now();
        let expires = now
            .checked_add(MAX_AGE)
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
        let login_at = now_millis();
        let login_audience = audience(authority, self.secure);
        let renewed = headers
            .filter(|_| kind == Kind::Browser)
            .and_then(|headers| self.authenticate_locked(authority, headers))
            .filter(|peer| peer.kind() == Kind::Browser && peer.principal().is_owner());
        let id = renewed
            .as_ref()
            .map(|peer| peer.id().to_owned())
            .map(Ok)
            .unwrap_or_else(|| random::<16>().map(|bytes| hex(&bytes)))
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let session = renewed.map(|peer| peer.session).unwrap_or_else(|| {
            Arc::new(Session {
                id: id.clone(),
                owner: self.owner.clone(),
                kind,
                principal: Principal::owner(),
                audience: login_audience.clone(),
                issued_at: AtomicU64::new(login_at),
                expires: AtomicU64::new(expires),
                revoked: watch::channel(false).0,
                claimed: AtomicBool::new(false),
            })
        });
        if self.secure && kind == Kind::Browser {
            self.persist_browser(&id, &login_audience, expires, login_at, pairing)?;
        }
        let mut live = self.live.lock().unwrap();
        prune(&mut live);
        match kind {
            Kind::Api => {
                if !live.api.contains_key(&id) && live.api.len() >= MAX_API_PEERS {
                    return Err(StatusCode::TOO_MANY_REQUESTS);
                }
                live.api.insert(id.clone(), Arc::clone(&session));
            }
            Kind::Browser => {
                live.browser.insert(id.clone(), Arc::downgrade(&session));
            }
        }
        session.expires.fetch_max(expires, Ordering::AcqRel);
        session.issued_at.fetch_max(login_at, Ordering::AcqRel);
        session.revoked.send_modify(|_| {});
        drop(live);
        let claims = Claims {
            version: 1,
            id,
            audience: login_audience,
            kind,
            issued: now,
            expires,
        };
        let payload = URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&claims).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?);
        let signature = URL_SAFE_NO_PAD.encode(hmac::sign(&self.key, payload.as_bytes()).as_ref());
        HeaderValue::from_str(&format!(
            "{}={payload}.{signature}; Path=/; HttpOnly; SameSite=Strict; Max-Age={MAX_AGE}{}",
            cookie_name(authority, self.secure),
            if self.secure { "; Secure" } else { "" }
        ))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
    }

    /// Authenticate exactly one target cookie without trusting forwarded authority metadata.
    pub fn authenticate(&self, authority: &Authority, headers: &HeaderMap) -> Option<Peer> {
        let _mutation = self.mutation.lock().unwrap();
        self.authenticate_locked(authority, headers)
    }

    fn authenticate_locked(&self, authority: &Authority, headers: &HeaderMap) -> Option<Peer> {
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let value = cookie(authority, headers, self.secure)?;
        let (payload, signature) = value.split_once('.')?;
        if payload.len() > MAX_CREDENTIAL_BYTES || signature.len() != 43 {
            return None;
        }
        let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
        hmac::verify(&self.key, payload.as_bytes(), &signature).ok()?;
        let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        let now = now();
        if claims.version != 1
            || !valid_id(&claims.id)
            || claims.audience != audience(authority, self.secure)
            || claims.issued > now
            || claims.expires <= now
            || claims.expires <= claims.issued
            || claims.expires - claims.issued != MAX_AGE
        {
            return None;
        }
        let snapshot = self.credentials.snapshot();
        let stored = stored(snapshot.record("web-auth", "local")?).ok()?;
        if URL_SAFE_NO_PAD.decode(&stored.key).ok()?.as_slice() != self.key_bytes
            || stored.revoked.contains_key(&claims.id)
        {
            return None;
        }
        let mut live = self.live.lock().unwrap();
        prune(&mut live);
        let session = match claims.kind {
            Kind::Api => live
                .api
                .get(&claims.id)
                .filter(|session| session.active())
                .cloned()?,
            Kind::Browser => match live.browser.get(&claims.id).and_then(Weak::upgrade) {
                Some(session) if !*session.revoked.borrow() => {
                    let previous = session.expires.fetch_max(claims.expires, Ordering::AcqRel);
                    session
                        .issued_at
                        .fetch_max(claims.issued.saturating_mul(1000), Ordering::AcqRel);
                    if previous < claims.expires {
                        session.revoked.send_modify(|_| {});
                    }
                    session
                }
                Some(_) => return None,
                None => {
                    let session = Arc::new(Session {
                        id: claims.id.clone(),
                        owner: self.owner.clone(),
                        kind: claims.kind,
                        principal: Principal::owner(),
                        audience: claims.audience,
                        issued_at: AtomicU64::new(claims.issued.saturating_mul(1000)),
                        expires: AtomicU64::new(claims.expires),
                        revoked: watch::channel(false).0,
                        claimed: AtomicBool::new(false),
                    });
                    live.browser.insert(claims.id, Arc::downgrade(&session));
                    session
                }
            },
        };
        Some(Peer { session })
    }

    /// Bind an admitted HTTPS browser to its durable login, including pre-directory cookies.
    pub fn bind_browser(&self, peer: &Peer) -> io::Result<BrowserLogin> {
        let _mutation = self.mutation.lock().unwrap();
        self.browser_directory_locked(peer, |stored| {
            Ok(stored.browser_logins[peer.id()].view(peer.id()))
        })
        .map_err(DeviceError::into_io)
    }

    /// List active HTTPS browser logins, including disconnected browsers retained across restart.
    pub fn browser_logins(&self, peer: &Peer) -> io::Result<Vec<BrowserLogin>> {
        let _mutation = self.mutation.lock().unwrap();
        self.browser_directory_locked(peer, |stored| {
            Ok(stored
                .browser_logins
                .iter()
                .filter(|(_, record)| self.browser_audience_allowed(&record.audience, peer))
                .map(|(id, record)| record.view(id))
                .collect())
        })
        .map_err(DeviceError::into_io)
    }

    /// Bind a login's first validated browser-profile identity and retain that choice thereafter.
    pub fn recognize_browser(
        &self,
        peer: &Peer,
        device_id: &str,
    ) -> Result<BrowserLogin, DeviceError> {
        let _mutation = self.mutation.lock().unwrap();
        self.browser_directory_locked(peer, |stored| {
            if !valid_device_id(device_id) {
                return Err(DeviceError::Invalid);
            }
            let record = stored
                .browser_logins
                .get_mut(peer.id())
                .expect("current login was bound");
            if record.recognized && record.device_id != device_id {
                return Err(DeviceError::Conflict);
            }
            record.device_id = device_id.to_owned();
            record.recognized = true;
            Ok(record.view(peer.id()))
        })
    }

    /// Durably revoke every active target-device login before closing its live connections.
    pub fn logout_device(&self, peer: &Peer, device_id: &str) -> Result<DeviceLogout, DeviceError> {
        let _mutation = self.mutation.lock().unwrap();
        let (outcome, revoked) = self.browser_directory_locked(peer, |stored| {
            if !valid_device_id(device_id) {
                return Err(DeviceError::Invalid);
            }
            let current = &stored.browser_logins[peer.id()];
            if !current.recognized {
                return Ok((DeviceLogout::Unrecognized, Vec::new()));
            }
            if current.device_id == device_id {
                return Ok((DeviceLogout::Current, Vec::new()));
            }
            let ids: Vec<_> = stored
                .browser_logins
                .iter()
                .filter(|(_, record)| {
                    record.device_id == device_id
                        && self.browser_audience_allowed(&record.audience, peer)
                })
                .map(|(id, record)| (id.clone(), record.expires))
                .collect();
            if ids.is_empty() {
                return Ok((DeviceLogout::NotFound, Vec::new()));
            }
            let additional = ids
                .iter()
                .filter(|(id, _)| !stored.revoked.contains_key(id))
                .count();
            if stored.revoked.len() + additional > MAX_REVOCATIONS {
                return Err(DeviceError::Storage(invalid()));
            }
            let expires = now()
                .checked_add(MAX_AGE)
                .ok_or_else(|| DeviceError::Storage(invalid()))?;
            for (id, expiry) in &ids {
                stored.revoked.insert(id.clone(), expires.max(*expiry));
                stored.browser_logins.remove(id);
            }
            Ok((DeviceLogout::Revoked { logins: ids.len() }, ids))
        })?;
        let mut live = self.live.lock().unwrap();
        for (id, _) in revoked {
            if let Some(session) = live
                .browser
                .remove(&id)
                .and_then(|session| session.upgrade())
            {
                session.revoked.send_replace(true);
            }
        }
        Ok(outcome)
    }

    fn persist_browser(
        &self,
        id: &str,
        audience: &str,
        expires: u64,
        last_login_at: u64,
        pairing: Option<PairedBrowserIssue<'_>>,
    ) -> Result<(), StatusCode> {
        let mut expired = false;
        let saved = self.credentials.modify_record(RECORD, |prior| {
            if pairing.is_some_and(|issue| Instant::now() >= issue.deadline) {
                expired = true;
                return Err(invalid());
            }
            let mut document = stored(prior.ok_or_else(invalid)?)?;
            self.check_key(&document)?;
            document.revoked.retain(|_, expires| *expires > now());
            prune_browser_logins(&mut document);
            if document.revoked.contains_key(id) {
                return Err(invalid());
            }
            if let Some(issue) = pairing {
                if document.browser_logins.len() >= MAX_BROWSER_LOGINS
                    || document.browser_logins.contains_key(id)
                    || document
                        .browser_logins
                        .values()
                        .any(|login| login.device_id == issue.device_id)
                {
                    return Err(invalid());
                }
                document.browser_logins.insert(
                    id.to_owned(),
                    BrowserRecord {
                        audience: audience.to_owned(),
                        device_id: issue.device_id.to_owned(),
                        recognized: false,
                        last_login_at,
                        expires,
                    },
                );
            } else {
                upsert_browser(&mut document, id, audience, expires, last_login_at)?;
            }
            let grant = json!({"kind":"grant","payload":document});
            if pairing.is_some_and(|issue| Instant::now() >= issue.deadline) {
                expired = true;
                return Err(invalid());
            }
            Ok(Some(grant))
        });
        if expired {
            return Err(StatusCode::GONE);
        }
        saved.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        Ok(())
    }

    fn browser_directory_locked<T>(
        &self,
        peer: &Peer,
        edit: impl FnOnce(&mut Stored) -> Result<T, DeviceError>,
    ) -> Result<T, DeviceError> {
        if !self.secure
            || self.stopped.load(Ordering::Acquire)
            || peer.kind() != Kind::Browser
            || peer.session.owner != self.owner
            || !peer.active()
            || !self.browser_audience_allowed(&peer.session.audience, peer)
            || !self
                .live
                .lock()
                .unwrap()
                .browser
                .get(peer.id())
                .and_then(Weak::upgrade)
                .is_some_and(|session| Arc::ptr_eq(&session, &peer.session))
        {
            return Err(DeviceError::Unauthorized);
        }
        let mut outcome = None;
        let saved = self.credentials.modify_record(RECORD, |prior| {
            let mut document = stored(prior.ok_or_else(invalid)?)?;
            self.check_key(&document)?;
            document.revoked.retain(|_, expires| *expires > now());
            prune_browser_logins(&mut document);
            if document.revoked.contains_key(peer.id()) {
                outcome = Some(Err(DeviceError::Unauthorized));
                return Err(invalid());
            }
            upsert_browser(
                &mut document,
                peer.id(),
                &peer.session.audience,
                peer.session.expires.load(Ordering::Acquire),
                peer.session.issued_at.load(Ordering::Acquire),
            )?;
            match edit(&mut document) {
                Ok(value) => outcome = Some(Ok(value)),
                Err(error) => {
                    outcome = Some(Err(error));
                    return Err(invalid());
                }
            }
            Ok(Some(json!({"kind":"grant","payload":document})))
        });
        match (saved, outcome) {
            (Ok(_), Some(result)) => result,
            (Err(_), Some(Err(error))) => Err(error),
            (Err(error), _) => Err(DeviceError::Storage(error)),
            (Ok(_), None) => unreachable!("the stored directory edit supplies its result"),
        }
    }

    fn browser_audience_allowed(&self, audience: &str, peer: &Peer) -> bool {
        if self.audiences.is_empty() {
            audience == peer.session.audience
        } else {
            self.audiences.iter().any(|allowed| allowed == audience)
        }
    }

    fn check_key(&self, document: &Stored) -> io::Result<()> {
        if URL_SAFE_NO_PAD
            .decode(&document.key)
            .map_err(|_| invalid())?
            != self.key_bytes
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// Expire this authority's host-only credential in the requesting client.
    pub fn clear_cookie(&self, authority: &Authority) -> HeaderValue {
        HeaderValue::from_str(&format!(
            "{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}",
            cookie_name(authority, self.secure),
            if self.secure { "; Secure" } else { "" }
        ))
        .expect("generated cookie name")
    }

    /// Revoke one peer and persist browser revocation before closing its owned streams.
    pub fn revoke(&self, peer: &Peer) -> io::Result<()> {
        let _mutation = self.mutation.lock().unwrap();
        if peer.session.owner != self.owner {
            return Err(invalid());
        }
        if peer.kind() == Kind::Browser {
            self.credentials.modify_record(RECORD, |prior| {
                let mut stored = stored(prior.ok_or_else(invalid)?)?;
                if URL_SAFE_NO_PAD.decode(&stored.key).map_err(|_| invalid())? != self.key_bytes {
                    return Err(invalid());
                }
                stored.revoked.retain(|_, expires| *expires > now());
                if stored.revoked.len() >= MAX_REVOCATIONS
                    && !stored.revoked.contains_key(peer.id())
                {
                    return Err(invalid());
                }
                let expires = now()
                    .checked_add(MAX_AGE)
                    .ok_or_else(invalid)?
                    .max(peer.session.expires.load(Ordering::Acquire));
                stored.revoked.insert(peer.id().to_owned(), expires);
                stored.browser_logins.remove(peer.id());
                Ok(Some(json!({"kind":"grant","payload":stored})))
            })?;
        }
        peer.session.revoked.send_replace(true);
        let mut live = self.live.lock().unwrap();
        live.api.remove(peer.id());
        live.browser.remove(peer.id());
        Ok(())
    }

    /// Give one API credential exactly one active response stream.
    pub fn claim_api(self: &Arc<Self>, peer: &Peer) -> Result<ApiLease, StatusCode> {
        let _mutation = self.mutation.lock().unwrap();
        if self.stopped.load(Ordering::Acquire) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        if peer.session.owner != self.owner || peer.kind() != Kind::Api || !peer.session.active() {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let live = self.live.lock().unwrap();
        if !live
            .api
            .get(peer.id())
            .is_some_and(|session| Arc::ptr_eq(session, &peer.session))
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        if peer.session.claimed.swap(true, Ordering::AcqRel) {
            return Err(StatusCode::CONFLICT);
        }
        Ok(ApiLease {
            auth: Arc::clone(self),
            peer: peer.clone(),
        })
    }
}

impl Drop for Auth {
    fn drop(&mut self) {
        let live = self.live.get_mut().unwrap();
        for session in live
            .api
            .values()
            .cloned()
            .chain(live.browser.values().filter_map(Weak::upgrade))
        {
            session.revoked.send_replace(true);
        }
    }
}

/// Dropping the owning response revokes its process-local API cookie.
pub(super) struct ApiLease {
    auth: Arc<Auth>,
    peer: Peer,
}
impl Drop for ApiLease {
    fn drop(&mut self) {
        let _ = self.auth.revoke(&self.peer);
    }
}

fn prune(live: &mut Live) {
    live.api.retain(|_, session| session.active());
    live.browser.retain(|_, session| session.strong_count() > 0);
}

fn prune_browser_logins(stored: &mut Stored) {
    let now = now();
    stored
        .browser_logins
        .retain(|id, login| login.expires > now && !stored.revoked.contains_key(id));
}

fn upsert_browser(
    stored: &mut Stored,
    id: &str,
    audience: &str,
    expires: u64,
    last_login_at: u64,
) -> io::Result<()> {
    if let Some(login) = stored.browser_logins.get_mut(id) {
        if login.audience != audience {
            return Err(invalid());
        }
        login.expires = login.expires.max(expires);
        login.last_login_at = login.last_login_at.max(last_login_at);
    } else {
        if stored.browser_logins.len() >= MAX_BROWSER_LOGINS {
            return Err(invalid());
        }
        stored.browser_logins.insert(
            id.to_owned(),
            BrowserRecord {
                audience: audience.to_owned(),
                device_id: uuid::Uuid::new_v4().to_string(),
                recognized: false,
                expires,
                last_login_at,
            },
        );
    }
    Ok(())
}

fn valid_device_id(value: &str) -> bool {
    uuid::Uuid::parse_str(value)
        .is_ok_and(|id| id.get_variant() == uuid::Variant::RFC4122 && id.to_string() == value)
}

fn valid_browser_record(record: &BrowserRecord) -> bool {
    let Some(authority) = record
        .audience
        .strip_prefix("https://")
        .and_then(|value| value.parse::<Authority>().ok())
    else {
        return false;
    };
    !authority.host().is_empty()
        && !authority.as_str().contains('@')
        && authority.port_u16().unwrap_or(443) != 0
        && audience(&authority, true) == record.audience
        && valid_device_id(&record.device_id)
        && record.last_login_at > 0
        && record.last_login_at / 1000 < record.expires
        && record.expires - record.last_login_at / 1000 <= MAX_AGE
}

fn stored(value: &Value) -> io::Result<Stored> {
    if value["kind"] != "grant" {
        return Err(invalid());
    }
    let stored: Stored = serde_json::from_value(value["payload"].clone()).map_err(|_| invalid())?;
    if stored.version != 1
        || stored.record_type != "native-web-auth"
        || URL_SAFE_NO_PAD
            .decode(&stored.key)
            .map_err(|_| invalid())?
            .len()
            != 32
        || stored.revoked.len() > MAX_REVOCATIONS
        || stored.revoked.keys().any(|id| !valid_id(id))
        || stored.browser_logins.len() > MAX_BROWSER_LOGINS
        || stored
            .browser_logins
            .iter()
            .any(|(id, record)| !valid_id(id) || !valid_browser_record(record))
    {
        return Err(invalid());
    }
    Ok(stored)
}

fn cookie<'a>(authority: &Authority, headers: &'a HeaderMap, secure: bool) -> Option<&'a str> {
    let name = cookie_name(authority, secure);
    let mut found = None;
    let mut bytes = 0;
    for header in headers.get_all(header::COOKIE) {
        bytes += header.as_bytes().len();
        if bytes > MAX_COOKIE_BYTES {
            return None;
        }
        for part in header.to_str().ok()?.split(';') {
            let part = part.trim();
            let Some((key, value)) = part.split_once('=') else {
                if part == name {
                    return None;
                }
                continue;
            };
            if key.trim() == name && key != name {
                return None;
            }
            if key != name {
                continue;
            }
            if found.is_some() || value.len() > MAX_CREDENTIAL_BYTES {
                return None;
            }
            found = Some(value);
        }
    }
    found
}

fn cookie_name(authority: &Authority, secure: bool) -> String {
    format!(
        "hydra-web-{}",
        hex(
            &digest::digest(&digest::SHA256, audience(authority, secure).as_bytes()).as_ref()[..12]
        )
    )
}

pub(super) fn audience(authority: &Authority, secure: bool) -> String {
    if secure {
        format!(
            "https://{}:{}",
            authority.host().to_ascii_lowercase(),
            authority.port_u16().unwrap_or(443)
        )
    } else {
        authority.as_str().to_ascii_lowercase()
    }
}
fn valid_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| invalid())?;
    Ok(bytes)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid native Web authentication state",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authority(port: u16) -> Authority {
        format!("127.0.0.1:{port}").parse().unwrap()
    }

    fn headers(cookie: &HeaderValue) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(cookie.to_str().unwrap().split(';').next().unwrap()).unwrap(),
        );
        headers
    }

    fn issue(auth: &Auth, authority: &Authority, kind: Kind) -> HeaderValue {
        auth.exchange(authority, &HeaderMap::new(), auth.launch_token(), kind)
            .unwrap()
    }

    fn signed_headers(auth: &Auth, authority: &Authority, claims: &Claims) -> HeaderMap {
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        let signature = URL_SAFE_NO_PAD.encode(hmac::sign(&auth.key, payload.as_bytes()).as_ref());
        let mut request = HeaderMap::new();
        request.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!(
                "{}={payload}.{signature}",
                cookie_name(authority, auth.secure)
            ))
            .unwrap(),
        );
        request
    }

    #[test]
    fn browser_cookie_survives_restart_and_reexchange_keeps_the_original_identity() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34001);
        let auth = Auth::open(profile.path(), false).unwrap();
        assert_eq!(
            auth.exchange(&authority, &HeaderMap::new(), "incorrect", Kind::Browser),
            Err(StatusCode::UNAUTHORIZED)
        );
        let issued = issue(&auth, &authority, Kind::Browser);
        let original = headers(&issued);
        let peer = auth.authenticate(&authority, &original).unwrap();
        let renewed = auth
            .exchange(&authority, &original, auth.launch_token(), Kind::Browser)
            .unwrap();
        assert_eq!(
            auth.authenticate(&authority, &headers(&renewed))
                .unwrap()
                .id(),
            peer.id()
        );
        let id = peer.id().to_owned();
        drop(peer);
        drop(auth);
        let reopened = Auth::open(profile.path(), false).unwrap();
        assert_eq!(
            reopened.authenticate(&authority, &original).unwrap().id(),
            id
        );
        let serialized = issued.to_str().unwrap();
        assert!(serialized.contains("; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000"));
        assert!(!serialized.contains("Domain="));
        assert!(reopened
            .clear_cookie(&authority)
            .to_str()
            .unwrap()
            .ends_with("Max-Age=0"));
    }

    #[test]
    fn invited_browser_logins_require_https_and_receive_independent_revocable_identities() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34008);
        let http = Auth::open(profile.path(), false).unwrap();
        assert_eq!(
            http.issue_invited_browser(&authority),
            Err(StatusCode::FORBIDDEN)
        );
        let https = Auth::open(profile.path(), true).unwrap();
        let original = issue(&https, &authority, Kind::Browser);
        let first = https.issue_invited_browser(&authority).unwrap();
        let second = https.issue_invited_browser(&authority).unwrap();
        let original_peer = https.authenticate(&authority, &headers(&original)).unwrap();
        let first_peer = https.authenticate(&authority, &headers(&first)).unwrap();
        let second_peer = https.authenticate(&authority, &headers(&second)).unwrap();
        assert_ne!(first_peer.id(), original_peer.id());
        assert_ne!(first_peer.id(), second_peer.id());
        assert_ne!(second_peer.id(), original_peer.id());
        assert_eq!(first_peer.kind(), Kind::Browser);
        assert!(first.to_str().unwrap().ends_with("; Secure"));
        assert!(!first.to_str().unwrap().contains(https.launch_token()));
        https.revoke(&first_peer).unwrap();
        assert!(https.authenticate(&authority, &headers(&first)).is_none());
        assert!(https.authenticate(&authority, &headers(&second)).is_some());
        assert!(https
            .authenticate(&authority, &headers(&original))
            .is_some());
        https.stop();
        assert_eq!(
            https.issue_invited_browser(&authority),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
    }

    #[test]
    fn owner_launch_url_reuses_the_existing_credential_and_checks_live_https_owner_scope() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34028);
        let alias: Authority = "localhost:34028".parse().unwrap();
        let origin = format!("https://{authority}");
        let auth =
            Auth::open_for_authorities(profile.path(), true, &[authority.clone(), alias.clone()])
                .unwrap();
        let cookie = issue(&auth, &alias, Kind::Browser);
        let owner = auth.authenticate(&alias, &headers(&cookie)).unwrap();
        let expected = format!("{origin}/?token={}", auth.launch_token());
        let before = std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap();
        assert!(auth.launch_url(&origin) == expected);
        assert!(auth.owner_launch_url(&owner, &origin).unwrap() == expected);
        assert!(auth.owner_launch_url(&owner, &origin).unwrap() == expected);
        assert!(
            std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap() == before
        );
        assert!(auth.authenticate(&alias, &headers(&cookie)).is_some());
        assert!(matches!(
            auth.owner_launch_url(&owner, "https://example.test:34028"),
            Err(StatusCode::FORBIDDEN)
        ));
        assert!(matches!(
            auth.owner_launch_url(&owner, "http://localhost:34028"),
            Err(StatusCode::BAD_REQUEST)
        ));
        let api_cookie = issue(&auth, &authority, Kind::Api);
        let api = auth
            .authenticate(&authority, &headers(&api_cookie))
            .unwrap();
        assert!(matches!(
            auth.owner_launch_url(&api, &origin),
            Err(StatusCode::FORBIDDEN)
        ));
        let foreign =
            Auth::open_for_authorities(profile.path(), true, &[authority.clone()]).unwrap();
        let foreign_cookie = issue(&foreign, &authority, Kind::Browser);
        let foreign_owner = foreign
            .authenticate(&authority, &headers(&foreign_cookie))
            .unwrap();
        assert!(matches!(
            auth.owner_launch_url(&foreign_owner, &origin),
            Err(StatusCode::FORBIDDEN)
        ));
        auth.revoke(&owner).unwrap();
        assert!(matches!(
            auth.owner_launch_url(&owner, &origin),
            Err(StatusCode::UNAUTHORIZED)
        ));
        auth.stop();
        assert!(matches!(
            auth.owner_launch_url(&owner, &origin),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        ));
        let http = Auth::open(profile.path(), false).unwrap();
        let http_cookie = issue(&http, &authority, Kind::Browser);
        let http_owner = http
            .authenticate(&authority, &headers(&http_cookie))
            .unwrap();
        assert!(http
            .launch_url(&format!("http://{authority}"))
            .starts_with(&format!("http://{authority}/?token=")));
        assert!(matches!(
            http.owner_launch_url(&http_owner, &origin),
            Err(StatusCode::FORBIDDEN)
        ));
    }

    #[test]
    fn expired_pairing_issuance_never_publishes_a_browser_grant() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34026);
        let auth = Auth::open(profile.path(), true).unwrap();
        let device = uuid::Uuid::new_v4().to_string();
        let before = std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap();
        assert_eq!(
            auth.issue_paired_browser(&authority, &device, Instant::now()),
            Err(StatusCode::GONE)
        );
        let held = auth.mutation.lock().unwrap();
        let issuing = Arc::clone(&auth);
        let target = authority.clone();
        let expected = device.clone();
        let deadline = Instant::now() + Duration::from_millis(5);
        let waiting =
            std::thread::spawn(move || issuing.issue_paired_browser(&target, &expected, deadline));
        std::thread::sleep(Duration::from_millis(10));
        drop(held);
        assert_eq!(waiting.join().unwrap(), Err(StatusCode::GONE));
        assert_eq!(
            std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap(),
            before
        );
        assert!(auth.live.lock().unwrap().browser.is_empty());
    }

    #[test]
    fn approved_pairing_preserves_its_provisional_device_across_renewal_and_restart() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34027);
        let auth = Auth::open(profile.path(), true).unwrap();
        let device = uuid::Uuid::new_v4().to_string();
        let deadline = Instant::now() + Duration::from_secs(60);
        let cookie = auth
            .issue_paired_browser(&authority, &device, deadline)
            .unwrap();
        let peer = auth.authenticate(&authority, &headers(&cookie)).unwrap();
        let login = auth.bind_browser(&peer).unwrap();
        assert_eq!(login.device_id, device);
        assert!(!login.recognized);
        assert!(auth
            .issue_paired_browser(&authority, &device, deadline)
            .is_err());
        assert_eq!(auth.browser_logins(&peer).unwrap().len(), 1);
        let renewed = auth
            .exchange(
                &authority,
                &headers(&cookie),
                auth.launch_token(),
                Kind::Browser,
            )
            .unwrap();
        assert_eq!(
            auth.authenticate(&authority, &headers(&renewed))
                .unwrap()
                .id(),
            peer.id()
        );
        assert_eq!(auth.bind_browser(&peer).unwrap().device_id, device);
        drop((peer, auth));
        let auth = Auth::open(profile.path(), true).unwrap();
        let peer = auth.authenticate(&authority, &headers(&cookie)).unwrap();
        assert_eq!(auth.bind_browser(&peer).unwrap().device_id, device);
        assert!(!auth.bind_browser(&peer).unwrap().recognized);
        let profile_device = "01234567-89ab-8cde-8fab-0123456789ab";
        assert_eq!(
            auth.recognize_browser(&peer, profile_device)
                .unwrap()
                .device_id,
            profile_device
        );
        let refreshed = auth
            .exchange(
                &authority,
                &headers(&renewed),
                auth.launch_token(),
                Kind::Browser,
            )
            .unwrap();
        assert_eq!(
            auth.authenticate(&authority, &headers(&refreshed))
                .unwrap()
                .id(),
            peer.id()
        );
        assert_eq!(auth.bind_browser(&peer).unwrap().device_id, profile_device);
        assert!(auth.bind_browser(&peer).unwrap().recognized);
        let qr = auth.issue_invited_browser(&authority).unwrap();
        let qr_peer = auth.authenticate(&authority, &headers(&qr)).unwrap();
        let qr_login = auth.bind_browser(&qr_peer).unwrap();
        assert_ne!(qr_login.device_id, device);
        assert_ne!(qr_login.device_id, profile_device);
        assert!(!qr_login.recognized);
        assert_eq!(
            auth.issue_paired_browser(&authority, profile_device, deadline),
            Err(StatusCode::BAD_REQUEST)
        );
        let http = Auth::open(profile.path(), false).unwrap();
        assert_eq!(
            http.issue_paired_browser(&authority, &device, deadline),
            Err(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn browser_directory_groups_recognized_logins_and_revokes_offline_credentials_after_restart() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34021);
        let auth = Auth::open_for_authorities(profile.path(), true, &[authority.clone()]).unwrap();
        let owner_cookie = issue(&auth, &authority, Kind::Browser);
        let first_cookie = auth.issue_invited_browser(&authority).unwrap();
        let second_cookie = auth.issue_invited_browser(&authority).unwrap();
        let owner = auth
            .authenticate(&authority, &headers(&owner_cookie))
            .unwrap();
        let first = auth
            .authenticate(&authority, &headers(&first_cookie))
            .unwrap();
        let second = auth
            .authenticate(&authority, &headers(&second_cookie))
            .unwrap();
        let owner_device = uuid::Uuid::new_v4().to_string();
        let target_device = "01234567-89ab-8cde-8fab-0123456789ab";
        let provisional = auth.bind_browser(&owner).unwrap();
        assert!(!provisional.recognized);
        assert_eq!(
            auth.bind_browser(&owner).unwrap().device_id,
            provisional.device_id
        );
        assert_eq!(
            auth.logout_device(&owner, target_device).unwrap(),
            DeviceLogout::Unrecognized
        );
        auth.recognize_browser(&owner, &owner_device).unwrap();
        for peer in [&first, &second] {
            assert_eq!(
                auth.recognize_browser(peer, target_device)
                    .unwrap()
                    .device_id,
                target_device
            );
        }
        assert!(matches!(
            auth.recognize_browser(&first, &owner_device),
            Err(DeviceError::Conflict)
        ));
        assert!(matches!(
            auth.recognize_browser(&first, "invalid"),
            Err(DeviceError::Invalid)
        ));
        let renewed = auth
            .exchange(
                &authority,
                &headers(&first_cookie),
                auth.launch_token(),
                Kind::Browser,
            )
            .unwrap();
        assert_eq!(
            auth.authenticate(&authority, &headers(&renewed))
                .unwrap()
                .id(),
            first.id()
        );
        assert_eq!(auth.bind_browser(&first).unwrap().device_id, target_device);
        let unvisited_cookie = auth.issue_invited_browser(&authority).unwrap();
        let unvisited = auth
            .browser_logins(&owner)
            .unwrap()
            .into_iter()
            .find(|login| !login.recognized)
            .unwrap();
        assert_eq!(
            auth.logout_device(&owner, &unvisited.device_id).unwrap(),
            DeviceLogout::Revoked { logins: 1 }
        );
        assert!(auth
            .authenticate(&authority, &headers(&unvisited_cookie))
            .is_none());
        let listed = auth.browser_logins(&owner).unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(
            listed
                .iter()
                .filter(|login| login.device_id == target_device)
                .count(),
            2
        );
        let public = serde_json::to_string(
            &stored(
                auth.credentials
                    .snapshot()
                    .record("web-auth", "local")
                    .unwrap(),
            )
            .unwrap()
            .browser_logins,
        )
        .unwrap();
        assert!(!public.contains(auth.launch_token()));
        assert!(!public.contains(first_cookie.to_str().unwrap()));
        assert!(!public.contains(
            &auth
                .credentials
                .snapshot()
                .record("web-auth", "local")
                .unwrap()["payload"]["key"]
                .as_str()
                .unwrap()
                .to_owned()
        ));
        drop((owner, first, second, auth));

        let auth = Auth::open_for_authorities(profile.path(), true, &[authority.clone()]).unwrap();
        let owner = auth
            .authenticate(&authority, &headers(&owner_cookie))
            .unwrap();
        assert_eq!(auth.browser_logins(&owner).unwrap().len(), 3);
        assert_eq!(
            auth.logout_device(&owner, &owner_device).unwrap(),
            DeviceLogout::Current
        );
        assert_eq!(
            auth.logout_device(&owner, &uuid::Uuid::new_v4().to_string())
                .unwrap(),
            DeviceLogout::NotFound
        );
        assert_eq!(
            auth.logout_device(&owner, target_device).unwrap(),
            DeviceLogout::Revoked { logins: 2 }
        );
        assert!(auth
            .authenticate(&authority, &headers(&first_cookie))
            .is_none());
        assert!(auth.authenticate(&authority, &headers(&renewed)).is_none());
        assert!(auth
            .authenticate(&authority, &headers(&second_cookie))
            .is_none());
        assert_eq!(auth.browser_logins(&owner).unwrap().len(), 1);
        auth.revoke(&owner).unwrap();
        assert!(auth.bind_browser(&owner).is_err());
        drop((owner, auth));
        let auth = Auth::open_for_authorities(profile.path(), true, &[authority.clone()]).unwrap();
        assert!(auth
            .authenticate(&authority, &headers(&owner_cookie))
            .is_none());
        assert!(auth
            .authenticate(&authority, &headers(&first_cookie))
            .is_none());
        assert!(auth
            .credentials
            .snapshot()
            .record("web-auth", "local")
            .unwrap()["payload"]
            .get("browserLogins")
            .is_none());
    }

    #[tokio::test]
    async fn remote_device_logout_closes_live_peers_and_preserves_other_listener_audiences() {
        let profile = tempfile::tempdir().unwrap();
        let primary = authority(34022);
        let alias: Authority = "localhost:34022".parse().unwrap();
        let other = authority(34023);
        let auth =
            Auth::open_for_authorities(profile.path(), true, &[primary.clone(), alias.clone()])
                .unwrap();
        let separate = Auth::open_for_authorities(profile.path(), true, &[other.clone()]).unwrap();
        let owner_cookie = issue(&auth, &primary, Kind::Browser);
        let target_cookie = issue(&auth, &alias, Kind::Browser);
        let separate_cookie = issue(&separate, &other, Kind::Browser);
        let owner = auth
            .authenticate(&primary, &headers(&owner_cookie))
            .unwrap();
        let target = auth.authenticate(&alias, &headers(&target_cookie)).unwrap();
        let separate_peer = separate
            .authenticate(&other, &headers(&separate_cookie))
            .unwrap();
        let owner_device = uuid::Uuid::new_v4().to_string();
        let target_device = uuid::Uuid::new_v4().to_string();
        auth.recognize_browser(&owner, &owner_device).unwrap();
        auth.recognize_browser(&target, &target_device).unwrap();
        separate
            .recognize_browser(&separate_peer, &target_device)
            .unwrap();
        assert_eq!(auth.browser_logins(&owner).unwrap().len(), 2);
        assert_eq!(separate.browser_logins(&separate_peer).unwrap().len(), 1);
        assert_eq!(
            auth.logout_device(&owner, &target_device).unwrap(),
            DeviceLogout::Revoked { logins: 1 }
        );
        tokio::time::timeout(Duration::from_millis(50), target.ended())
            .await
            .unwrap();
        assert!(owner.active());
        assert!(separate_peer.active());
        assert!(separate
            .authenticate(&other, &headers(&separate_cookie))
            .is_some());
        assert_eq!(
            auth.logout_device(&owner, &target_device).unwrap(),
            DeviceLogout::NotFound
        );
        assert!(auth.bind_browser(&separate_peer).is_err());
        auth.stop();
        assert!(auth.browser_logins(&owner).is_err());
    }

    #[test]
    fn browser_directory_bootstraps_legacy_https_cookies_and_rejects_http_and_api_peers() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34024);
        let auth = Auth::open(profile.path(), true).unwrap();
        let cookie = issue(&auth, &authority, Kind::Browser);
        let peer = auth.authenticate(&authority, &headers(&cookie)).unwrap();
        auth.credentials
            .modify_record(RECORD, |prior| {
                let mut value = prior.unwrap().clone();
                value["payload"]
                    .as_object_mut()
                    .unwrap()
                    .remove("browserLogins");
                Ok(Some(value))
            })
            .unwrap();
        assert_eq!(auth.bind_browser(&peer).unwrap().id, peer.id());
        assert_eq!(auth.browser_logins(&peer).unwrap().len(), 1);
        let api_cookie = issue(&auth, &authority, Kind::Api);
        let api = auth
            .authenticate(&authority, &headers(&api_cookie))
            .unwrap();
        assert!(auth.bind_browser(&api).is_err());
        let http = Auth::open(profile.path(), false).unwrap();
        let http_cookie = issue(&http, &authority, Kind::Browser);
        let http_peer = http
            .authenticate(&authority, &headers(&http_cookie))
            .unwrap();
        assert!(http.bind_browser(&http_peer).is_err());
        assert!(auth.bind_browser(&http_peer).is_err());
    }

    #[test]
    fn malformed_or_full_browser_directory_refuses_new_issuance_without_replacing_records() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34025);
        let auth = Auth::open(profile.path(), true).unwrap();
        let original = issue(&auth, &authority, Kind::Browser);
        let peer = auth.authenticate(&authority, &headers(&original)).unwrap();
        auth.credentials
            .modify_record(RECORD, |prior| {
                let mut document = stored(prior.unwrap())?;
                for index in 0..MAX_BROWSER_LOGINS - 1 {
                    upsert_browser(
                        &mut document,
                        &format!("{index:032x}"),
                        &audience(&authority, true),
                        now() + MAX_AGE,
                        now_millis(),
                    )?;
                }
                Ok(Some(json!({"kind":"grant","payload":document})))
            })
            .unwrap();
        assert!(auth.issue_invited_browser(&authority).is_err());
        assert_eq!(
            auth.browser_logins(&peer).unwrap().len(),
            MAX_BROWSER_LOGINS
        );
        assert!(auth
            .exchange(
                &authority,
                &headers(&original),
                auth.launch_token(),
                Kind::Browser
            )
            .is_ok());
        auth.credentials
            .modify_record(RECORD, |prior| {
                let mut value = prior.unwrap().clone();
                value["payload"]["browserLogins"][peer.id()]["deviceId"] = json!("invalid-device");
                Ok(Some(value))
            })
            .unwrap();
        let before = std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap();
        assert!(Auth::open(profile.path(), true).is_err());
        assert!(auth.issue_invited_browser(&authority).is_err());
        assert_eq!(
            std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap(),
            before
        );
    }

    #[test]
    fn audience_port_and_duplicate_cookie_checks_refuse_ambiguous_credentials() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), false).unwrap();
        let first = authority(34002);
        let other = authority(34003);
        let cookie = issue(&auth, &first, Kind::Browser);
        let request = headers(&cookie);
        assert!(auth.authenticate(&other, &request).is_none());
        let signed = request[header::COOKIE]
            .to_str()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1;
        let mut wrong_audience = HeaderMap::new();
        wrong_audience.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{}={signed}", cookie_name(&other, false))).unwrap(),
        );
        assert!(auth.authenticate(&other, &wrong_audience).is_none());
        let mut duplicate = request.clone();
        duplicate.append(header::COOKIE, request[header::COOKIE].clone());
        assert!(auth.authenticate(&first, &duplicate).is_none());
        duplicate = request.clone();
        duplicate.append(
            header::COOKIE,
            HeaderValue::from_str(&cookie_name(&first, false)).unwrap(),
        );
        assert!(auth.authenticate(&first, &duplicate).is_none());
        let mut tampered = request[header::COOKIE].to_str().unwrap().to_owned();
        tampered.push('a');
        duplicate.insert(header::COOKIE, HeaderValue::from_str(&tampered).unwrap());
        assert!(auth.authenticate(&first, &duplicate).is_none());
        assert!(auth.authenticate(&first, &request).is_some());
    }

    #[test]
    fn transport_bound_cookies_reject_renaming_and_https_login_survives_restart() {
        let profile = tempfile::tempdir().unwrap();
        let authority = authority(34443);
        let http = Auth::open(profile.path(), false).unwrap();
        let https = Auth::open(profile.path(), true).unwrap();
        let http_cookie = issue(&http, &authority, Kind::Browser);
        let https_cookie = issue(&https, &authority, Kind::Browser);
        let http_headers = headers(&http_cookie);
        let https_headers = headers(&https_cookie);
        let identity = https
            .authenticate(&authority, &https_headers)
            .unwrap()
            .id()
            .to_owned();
        assert_ne!(
            cookie_name(&authority, false),
            cookie_name(&authority, true)
        );
        assert!(!http_cookie.to_str().unwrap().contains("; Secure"));
        assert!(!http
            .clear_cookie(&authority)
            .to_str()
            .unwrap()
            .contains("; Secure"));
        assert!(https_cookie.to_str().unwrap().ends_with("; Secure"));
        assert!(https
            .clear_cookie(&authority)
            .to_str()
            .unwrap()
            .ends_with("; Secure"));
        assert!(http.authenticate(&authority, &https_headers).is_none());
        assert!(https.authenticate(&authority, &http_headers).is_none());
        for (auth, secure, original) in [
            (&http, false, &https_headers),
            (&https, true, &http_headers),
        ] {
            let value = original[header::COOKIE]
                .to_str()
                .unwrap()
                .split_once('=')
                .unwrap()
                .1;
            let mut renamed = HeaderMap::new();
            renamed.insert(
                header::COOKIE,
                HeaderValue::from_str(&format!("{}={value}", cookie_name(&authority, secure)))
                    .unwrap(),
            );
            assert!(auth.authenticate(&authority, &renamed).is_none());
        }
        drop(https);
        let reopened = Auth::open(profile.path(), true).unwrap();
        assert_eq!(
            reopened
                .authenticate(&authority, &https_headers)
                .unwrap()
                .id(),
            identity
        );
        let peer = reopened.authenticate(&authority, &https_headers).unwrap();
        reopened.revoke(&peer).unwrap();
        assert!(reopened.authenticate(&authority, &https_headers).is_none());
        assert!(http.authenticate(&authority, &http_headers).is_some());
    }

    #[test]
    fn https_default_port_is_canonical_and_http_audience_keeps_its_prior_encoding() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), true).unwrap();
        let implicit: Authority = "LOCALHOST".parse().unwrap();
        let explicit: Authority = "localhost:443".parse().unwrap();
        assert_eq!(audience(&implicit, true), "https://localhost:443");
        assert_eq!(cookie_name(&implicit, true), cookie_name(&explicit, true));
        let issued = issue(&auth, &implicit, Kind::Browser);
        assert!(auth.authenticate(&explicit, &headers(&issued)).is_some());
        assert_eq!(audience(&implicit, false), "localhost");
        assert_eq!(
            audience(&"LOCALHOST:80".parse().unwrap(), false),
            "localhost:80"
        );
        assert_ne!(
            cookie_name(&implicit, false),
            cookie_name(&"localhost:80".parse().unwrap(), false)
        );
    }

    #[tokio::test]
    async fn listener_stop_ends_current_peers_and_preserves_browser_login_for_next_listener() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), true).unwrap();
        let authority = authority(34444);
        let browser_request = headers(&issue(&auth, &authority, Kind::Browser));
        let api_request = headers(&issue(&auth, &authority, Kind::Api));
        let browser = auth.authenticate(&authority, &browser_request).unwrap();
        let api = auth.authenticate(&authority, &api_request).unwrap();
        let lease = auth.claim_api(&api).unwrap();
        auth.stop();
        auth.stop();
        tokio::time::timeout(Duration::from_secs(1), browser.ended())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), api.ended())
            .await
            .unwrap();
        assert!(auth.authenticate(&authority, &browser_request).is_none());
        assert!(auth.authenticate(&authority, &api_request).is_none());
        assert!(matches!(
            auth.claim_api(&api),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        ));
        assert_eq!(
            auth.exchange(
                &authority,
                &HeaderMap::new(),
                auth.launch_token(),
                Kind::Browser
            ),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
        assert_eq!(
            auth.exchange(
                &authority,
                &HeaderMap::new(),
                auth.launch_token(),
                Kind::Api
            ),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
        drop(lease);
        let reopened = Auth::open(profile.path(), true).unwrap();
        assert_eq!(
            reopened
                .authenticate(&authority, &browser_request)
                .unwrap()
                .id(),
            browser.id()
        );
        assert!(reopened.authenticate(&authority, &api_request).is_none());
    }

    #[tokio::test]
    async fn browser_revocation_closes_the_peer_and_remains_effective_after_restart() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), false).unwrap();
        let authority = authority(34004);
        let request = headers(&issue(&auth, &authority, Kind::Browser));
        let peer = auth.authenticate(&authority, &request).unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(5), peer.ended())
            .await
            .is_err());
        auth.revoke(&peer).unwrap();
        tokio::time::timeout(Duration::from_secs(1), peer.ended())
            .await
            .unwrap();
        assert!(auth.authenticate(&authority, &request).is_none());
        let new = auth
            .exchange(&authority, &request, auth.launch_token(), Kind::Browser)
            .unwrap();
        assert_ne!(
            auth.authenticate(&authority, &headers(&new)).unwrap().id(),
            peer.id()
        );
        drop(auth);
        assert!(Auth::open(profile.path(), false)
            .unwrap()
            .authenticate(&authority, &request)
            .is_none());
    }

    #[tokio::test]
    async fn api_credentials_have_one_owning_stream_and_lease_drop_revokes_them() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), false).unwrap();
        let authority = authority(34005);
        let request = headers(&issue(&auth, &authority, Kind::Api));
        let peer = auth.authenticate(&authority, &request).unwrap();
        assert_eq!(peer.kind(), Kind::Api);
        let next_cookie = auth
            .exchange(&authority, &request, auth.launch_token(), Kind::Api)
            .unwrap();
        let next_peer = auth
            .authenticate(&authority, &headers(&next_cookie))
            .unwrap();
        assert_ne!(next_peer.id(), peer.id());
        let next_lease = auth.claim_api(&next_peer).unwrap();
        let lease = auth.claim_api(&peer).unwrap();
        assert!(matches!(auth.claim_api(&peer), Err(StatusCode::CONFLICT)));
        drop(lease);
        tokio::time::timeout(Duration::from_secs(1), peer.ended())
            .await
            .unwrap();
        assert!(auth.authenticate(&authority, &request).is_none());
        assert!(auth
            .authenticate(&authority, &headers(&next_cookie))
            .is_some());
        drop(next_lease);
        assert!(matches!(
            auth.claim_api(&peer),
            Err(StatusCode::UNAUTHORIZED)
        ));
        let next = headers(&issue(&auth, &authority, Kind::Api));
        assert!(auth.authenticate(&authority, &next).is_some());
        drop(auth);
        assert!(Auth::open(profile.path(), false)
            .unwrap()
            .authenticate(&authority, &next)
            .is_none());
    }

    #[tokio::test]
    async fn expired_or_future_signed_claims_are_refused_and_expiry_ends_admitted_peers() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), false).unwrap();
        let authority = authority(34006);
        let request = headers(&issue(&auth, &authority, Kind::Browser));
        let peer = auth.authenticate(&authority, &request).unwrap();
        peer.session
            .expires
            .store(now().saturating_sub(1), Ordering::Release);
        tokio::time::timeout(Duration::from_secs(1), peer.ended())
            .await
            .unwrap();
        for (issued, expires) in [(now() + 10, now() + 10 + MAX_AGE), (1, MAX_AGE + 1)] {
            let claims = Claims {
                version: 1,
                id: hex(&random::<16>().unwrap()),
                audience: audience(&authority, false),
                kind: Kind::Browser,
                issued,
                expires,
            };
            let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
            let signature =
                URL_SAFE_NO_PAD.encode(hmac::sign(&auth.key, payload.as_bytes()).as_ref());
            let mut request = HeaderMap::new();
            request.insert(
                header::COOKIE,
                HeaderValue::from_str(&format!(
                    "{}={payload}.{signature}",
                    cookie_name(&authority, false)
                ))
                .unwrap(),
            );
            assert!(auth.authenticate(&authority, &request).is_none());
        }
    }

    #[test]
    fn logout_with_an_older_cookie_revokes_every_renewal_after_restart() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), false).unwrap();
        let authority = authority(34007);
        let issued = now().saturating_sub(20);
        let old = Claims {
            version: 1,
            id: hex(&random::<16>().unwrap()),
            audience: audience(&authority, false),
            kind: Kind::Browser,
            issued,
            expires: issued + MAX_AGE,
        };
        let latest = Claims {
            version: 1,
            id: old.id.clone(),
            audience: old.audience.clone(),
            kind: Kind::Browser,
            issued: issued + 10,
            expires: old.expires + 10,
        };
        let old_request = signed_headers(&auth, &authority, &old);
        let new_request = signed_headers(&auth, &authority, &latest);
        let first_peer = auth.authenticate(&authority, &old_request).unwrap();
        let later_peer = auth.authenticate(&authority, &new_request).unwrap();
        assert_eq!(
            first_peer.session.expires.load(Ordering::Acquire),
            latest.expires
        );
        assert_eq!(later_peer.id(), first_peer.id());
        auth.authenticate(&authority, &old_request).unwrap();
        assert_eq!(
            first_peer.session.expires.load(Ordering::Acquire),
            latest.expires
        );
        drop(auth);
        let reopened = Auth::open(profile.path(), false).unwrap();
        let presented = reopened.authenticate(&authority, &old_request).unwrap();
        assert_eq!(
            presented.session.expires.load(Ordering::Acquire),
            old.expires
        );
        reopened.revoke(&presented).unwrap();
        let snapshot = reopened.credentials.snapshot();
        let revoked = stored(snapshot.record("web-auth", "local").unwrap()).unwrap();
        assert!(revoked.revoked[&old.id] >= latest.expires);
        assert!(reopened.authenticate(&authority, &new_request).is_none());
        drop(reopened);
        assert!(Auth::open(profile.path(), false)
            .unwrap()
            .authenticate(&authority, &new_request)
            .is_none());
    }

    #[test]
    fn admission_waits_for_revocation_to_finish_before_reading_browser_state() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), false).unwrap();
        let authority = authority(34008);
        let request = headers(&issue(&auth, &authority, Kind::Browser));
        let peer = auth.authenticate(&authority, &request).unwrap();
        let mutation = auth.mutation.lock().unwrap();
        let (started, starting) = std::sync::mpsc::sync_channel(0);
        let (finished, result) = std::sync::mpsc::sync_channel(1);
        let admitting = Arc::clone(&auth);
        let worker = std::thread::spawn(move || {
            started.send(()).unwrap();
            let admitted = admitting.authenticate(&authority, &request).is_some();
            finished.send(admitted).unwrap();
        });
        starting.recv_timeout(Duration::from_secs(5)).unwrap();
        let early = result.recv_timeout(Duration::from_millis(50));
        // Commit the revocation while its mutation guard still prevents fresh admission.
        auth.credentials
            .modify_record(RECORD, |prior| {
                let mut stored = stored(prior.ok_or_else(invalid)?)?;
                stored.revoked.insert(peer.id().to_owned(), now() + MAX_AGE);
                Ok(Some(json!({"kind":"grant","payload":stored})))
            })
            .unwrap();
        peer.session.revoked.send_replace(true);
        auth.live.lock().unwrap().browser.remove(peer.id());
        drop(mutation);
        let admitted = match early {
            Ok(admitted) => Some(admitted),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(error) => panic!("admission worker stopped: {error}"),
        };
        let final_result =
            admitted.unwrap_or_else(|| result.recv_timeout(Duration::from_secs(5)).unwrap());
        worker.join().unwrap();
        assert!(
            admitted.is_none(),
            "admission must wait for the current mutation"
        );
        assert!(
            !final_result,
            "committed revocation must refuse the waiting cookie"
        );
    }

    #[test]
    fn incompatible_grants_fail_without_replacing_other_credentials_or_the_invalid_record() {
        let profile = tempfile::tempdir().unwrap();
        let credentials = Credentials::open(profile.path()).unwrap();
        let wrong = json!({"kind":"grant","payload":{"version":2,"type":"native-web-auth"}});
        credentials
            .modify_record(RECORD, |_| Ok(Some(wrong.clone())))
            .unwrap();
        let before = std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap();
        assert!(Auth::open(profile.path(), false).is_err());
        assert_eq!(
            std::fs::read(profile.path().join(super::super::credentials::FILE)).unwrap(),
            before
        );
    }
}
