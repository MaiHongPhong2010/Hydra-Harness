//! Bounded browser-owned requests for approval by the native Host owner.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hyper::{header::HeaderValue, StatusCode};
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io,
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

const CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const COMPARISON_KEY: &[u8] = b"hydra-native-browser-pairing-owner";

/// Expiration, retained request capacity and admission intervals for one Host.
#[derive(Clone, Copy)]
pub(super) struct Config {
    pub lifetime: Duration,
    pub max_entries: usize,
    pub create_interval: Duration,
    pub poll_interval: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lifetime: Duration::from_millis(300_000),
            max_entries: 32,
            create_interval: Duration::from_millis(1000),
            poll_interval: Duration::from_millis(2000),
        }
    }
}

/// Approval and collection state, retained until this request is evicted after expiry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Pending,
    Approved,
    Denied,
    Cancelled,
    Expired,
    Collected,
}

/// A Host-owner view that contains no owner credential or minted cookie.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct View {
    /// Server-issued review identity for this request generation.
    pub id: String,
    pub code: String,
    pub source_ip: IpAddr,
    pub state: State,
    pub remaining_ms: u64,
    pub poll_interval_ms: u64,
}

/// The applicant's public status omits internal identity and network metadata.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Applicant {
    pub state: State,
    pub code: String,
    pub remaining_ms: u64,
    pub poll_interval_ms: u64,
}

impl View {
    /// Project the fields a requesting browser can display while waiting.
    pub fn applicant(&self) -> Applicant {
        Applicant {
            state: self.state,
            code: self.code.clone(),
            remaining_ms: self.remaining_ms,
            poll_interval_ms: self.poll_interval_ms,
        }
    }
}

/// A collection response keeps its private cookie outside serializable status values.
pub(super) struct Collection {
    pub view: View,
    pub cookie: Option<HeaderValue>,
}

/// Typed admission failures contain no owner secret, signing key or minted cookie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Invalid,
    NotFound,
    Collision,
    Exhausted,
    RateLimited { retry_after: Duration },
    Mint(StatusCode),
    Unavailable,
}

/// First-observed public browser hints for a pending device.
#[derive(Clone, Copy, Default)]
pub(super) struct DeviceHints {
    pub platform: Option<&'static str>,
    pub mobile: bool,
}

/// A provisional device identity shared with the issued browser login after collection.
pub(super) struct PendingDevice {
    pub id: String,
    pub platform: Option<&'static str>,
    pub mobile: bool,
}

struct Entry {
    id: String,
    review_id: String,
    device_id: String,
    hints: DeviceHints,
    owner: [u8; 32],
    code: String,
    source_ip: IpAddr,
    authority: String,
    created: Instant,
    expires: Instant,
    next_poll: Instant,
    state: State,
    cookie: Option<HeaderValue>,
}

impl Entry {
    fn expire(&mut self, now: Instant) {
        if now >= self.expires {
            self.state = State::Expired;
            self.cookie = None;
        }
    }

    fn view(&self, now: Instant, config: Config) -> View {
        View {
            id: self.review_id.clone(),
            code: self.code.clone(),
            source_ip: self.source_ip,
            state: self.state,
            remaining_ms: millis(self.expires.saturating_duration_since(now)),
            poll_interval_ms: millis(config.poll_interval),
        }
    }

    fn collection(&self, now: Instant, config: Config) -> Collection {
        Collection {
            view: self.view(now, config),
            cookie: self.cookie.clone(),
        }
    }

    fn owned(&self, owner: &[u8; 32], authority: &str) -> bool {
        let key = hmac::Key::new(hmac::HMAC_SHA256, COMPARISON_KEY);
        let expected = hmac::sign(&key, &self.owner);
        self.authority == authority && hmac::verify(&key, owner, expected.as_ref()).is_ok()
    }
}

#[derive(Default)]
struct Store {
    entries: BTreeMap<String, Entry>,
    next_create: Option<Instant>,
}

/// Shared approval state with one atomic owner for minting and cookie replay.
pub(super) struct Pairings {
    config: Config,
    store: Mutex<Store>,
}

impl Pairings {
    /// Validate the Host's explicit retention and rate limits before accepting requests.
    pub fn new(config: Config) -> io::Result<Self> {
        let now = Instant::now();
        if config.max_entries == 0
            || config.lifetime.is_zero()
            || config.create_interval.is_zero()
            || config.poll_interval.is_zero()
            || [
                config.lifetime,
                config.create_interval,
                config.poll_interval,
            ]
            .iter()
            .any(|duration| {
                now.checked_add(*duration).is_none() || duration.as_millis() > u64::MAX as u128
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid remote pairing limits",
            ));
        }
        Ok(Self {
            config,
            store: Mutex::new(Store::default()),
        })
    }

    /// Create a new browser-owned request, or replay the exact existing request without extending expiry.
    #[cfg(test)]
    pub fn create(
        &self,
        id: &str,
        secret: &str,
        source: IpAddr,
        authority: &str,
    ) -> Result<View, Error> {
        self.create_with_hints(id, secret, source, authority, DeviceHints::default())
    }

    /// Capture a request's initial browser hints while preserving every replayed generation.
    pub fn create_with_hints(
        &self,
        id: &str,
        secret: &str,
        source: IpAddr,
        authority: &str,
        hints: DeviceHints,
    ) -> Result<View, Error> {
        if authority.is_empty() {
            return Err(Error::Invalid);
        }
        let owner = applicant_digest(id, secret)?;
        let mut store = self.store.lock().unwrap();
        let now = Instant::now();
        if let Some(entry) = store.entries.get_mut(id) {
            if !entry.owned(&owner, authority) {
                return Err(Error::Collision);
            }
            entry.expire(now);
            return Ok(entry.view(now, self.config));
        }
        if let Some(next_create) = store.next_create.filter(|next_create| *next_create > now) {
            return Err(limited(next_create, now));
        }
        let evict = if store.entries.len() >= self.config.max_entries {
            Some(
                store
                    .entries
                    .values()
                    .filter(|entry| entry.expires <= now)
                    .min_by_key(|entry| entry.created)
                    .map(|entry| entry.id.clone())
                    .ok_or(Error::Exhausted)?,
            )
        } else {
            None
        };
        let code = display_code(&store)?;
        let entry = Entry {
            id: id.to_owned(),
            review_id: uuid::Uuid::new_v4().to_string(),
            device_id: uuid::Uuid::new_v4().to_string(),
            hints,
            owner,
            code,
            source_ip: normalized(source),
            authority: authority.to_owned(),
            created: now,
            expires: now
                .checked_add(self.config.lifetime)
                .ok_or(Error::Invalid)?,
            next_poll: now
                .checked_add(self.config.poll_interval)
                .ok_or(Error::Invalid)?,
            state: State::Pending,
            cookie: None,
        };
        let view = entry.view(now, self.config);
        if let Some(evict) = evict {
            store.entries.remove(&evict);
        }
        store.next_create = now.checked_add(self.config.create_interval);
        store.entries.insert(id.to_owned(), entry);
        Ok(view)
    }

    /// Poll an owned request, minting once after approval and replaying its exact cookie until expiry.
    /// An eligible issuer commit is delivered once if its write crosses the deadline.
    pub fn poll(
        &self,
        id: &str,
        secret: &str,
        authority: &str,
        mint: impl FnOnce(&str, Instant) -> Result<HeaderValue, StatusCode>,
    ) -> Result<Collection, Error> {
        let owner = applicant_digest(id, secret)?;
        let mut store = self.store.lock().unwrap();
        let now = Instant::now();
        let entry = store
            .entries
            .get_mut(id)
            .filter(|entry| entry.owned(&owner, authority))
            .ok_or(Error::NotFound)?;
        entry.expire(now);
        if entry.state == State::Expired {
            return Ok(entry.collection(now, self.config));
        }
        if entry.next_poll > now {
            return Err(limited(entry.next_poll, now));
        }
        entry.next_poll = now
            .checked_add(self.config.poll_interval)
            .ok_or(Error::Invalid)?;
        if entry.state == State::Approved {
            match mint(&entry.device_id, entry.expires) {
                Ok(cookie) => {
                    entry.cookie = Some(cookie);
                    entry.state = State::Collected;
                    return Ok(entry.collection(Instant::now(), self.config));
                }
                Err(StatusCode::GONE) => {
                    entry.cookie = None;
                    entry.state = State::Expired;
                }
                Err(status) => return Err(Error::Mint(status)),
            }
        }
        let now = Instant::now();
        entry.expire(now);
        Ok(entry.collection(now, self.config))
    }

    /// Withdraw an uncollected owned request, preserving denial and an already collected cookie.
    pub fn cancel(&self, id: &str, secret: &str, authority: &str) -> Result<Collection, Error> {
        let owner = applicant_digest(id, secret)?;
        let mut store = self.store.lock().unwrap();
        let now = Instant::now();
        let entry = store
            .entries
            .get_mut(id)
            .filter(|entry| entry.owned(&owner, authority))
            .ok_or(Error::NotFound)?;
        entry.expire(now);
        if matches!(entry.state, State::Pending | State::Approved) {
            entry.state = State::Cancelled;
        }
        Ok(entry.collection(now, self.config))
    }

    /// Return bounded Host-owner views without secret credentials or cookie material.
    pub fn list(&self) -> Vec<View> {
        let mut store = self.store.lock().unwrap();
        let now = Instant::now();
        store
            .entries
            .values_mut()
            .map(|entry| {
                entry.expire(now);
                entry.view(now, self.config)
            })
            .collect()
    }

    /// Read active provisional devices in creation order while collection is excluded.
    /// The callback runs under the pool lock and must not call back into this pool.
    pub fn with_pending<R>(&self, read: impl FnOnce(&[PendingDevice]) -> R) -> R {
        let mut store = self.store.lock().unwrap();
        let now = Instant::now();
        let mut pending: Vec<_> = store
            .entries
            .values_mut()
            .filter_map(|entry| {
                entry.expire(now);
                matches!(entry.state, State::Pending | State::Approved).then_some(entry)
            })
            .collect();
        pending.sort_by_key(|entry| entry.created);
        let devices: Vec<_> = pending
            .into_iter()
            .map(|entry| PendingDevice {
                id: entry.device_id.clone(),
                platform: entry.hints.platform,
                mobile: entry.hints.mobile,
            })
            .collect();
        read(&devices)
    }

    /// Decide one server-issued review generation while retaining every later terminal outcome.
    pub fn decide(&self, review_id: &str, approved: bool) -> Result<View, Error> {
        let mut store = self.store.lock().unwrap();
        let now = Instant::now();
        let entry = store
            .entries
            .values_mut()
            .find(|entry| entry.review_id == review_id)
            .ok_or(Error::NotFound)?;
        entry.expire(now);
        if entry.state == State::Pending {
            entry.state = if approved {
                State::Approved
            } else {
                State::Denied
            };
        }
        Ok(entry.view(now, self.config))
    }
}

fn display_code(store: &Store) -> Result<String, Error> {
    for _ in 0..32 {
        let mut random = [0; 5];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| Error::Unavailable)?;
        let bits = random
            .into_iter()
            .fold(0u64, |value, byte| (value << 8) | byte as u64);
        let code: String = (0..8)
            .map(|index| CODE_ALPHABET[((bits >> (index * 5)) & 31) as usize] as char)
            .collect();
        if store.entries.values().all(|entry| entry.code != code) {
            return Ok(code);
        }
    }
    Err(Error::Unavailable)
}

fn applicant_digest(id: &str, secret: &str) -> Result<[u8; 32], Error> {
    if !valid_id(id) {
        return Err(Error::Invalid);
    }
    owner_digest(secret).ok_or(Error::Invalid)
}

fn owner_digest(secret: &str) -> Option<[u8; 32]> {
    if secret.len() != 43 {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(secret).ok()?;
    if decoded.len() != 32 || URL_SAFE_NO_PAD.encode(decoded) != secret {
        return None;
    }
    digest::digest(&digest::SHA256, secret.as_bytes())
        .as_ref()
        .try_into()
        .ok()
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| {
        uuid.get_version_num() == 4
            && uuid.get_variant() == uuid::Variant::RFC4122
            && uuid.to_string() == id
    })
}

fn normalized(source: IpAddr) -> IpAddr {
    match source {
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or(IpAddr::V6(ip), IpAddr::V4),
        ip => ip,
    }
}

fn limited(next: Instant, now: Instant) -> Error {
    Error::RateLimited {
        retry_after: next
            .saturating_duration_since(now)
            .max(Duration::from_millis(1)),
    }
}

fn millis(duration: Duration) -> u64 {
    duration.as_millis().min(u64::MAX as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Barrier,
    };

    const AUTHORITY: &str = "example.test:8443";

    fn identity() -> (String, String) {
        let mut bytes = [0; 32];
        SystemRandom::new().fill(&mut bytes).unwrap();
        (
            uuid::Uuid::new_v4().to_string(),
            URL_SAFE_NO_PAD.encode(bytes),
        )
    }

    fn create(pairings: &Pairings, id: &str, secret: &str) -> View {
        pairings.store.lock().unwrap().next_create = None;
        pairings
            .create(id, secret, "127.0.0.1".parse().unwrap(), AUTHORITY)
            .unwrap()
    }

    fn ready(pairings: &Pairings, id: &str) {
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(id)
            .unwrap()
            .next_poll = Instant::now();
    }

    #[test]
    fn replay_keeps_original_deadline_and_metadata_and_first_decision() {
        let pairings = Pairings::new(Config::default()).unwrap();
        let (id, secret) = identity();
        let initial = pairings
            .create(&id, &secret, "::ffff:127.0.0.1".parse().unwrap(), AUTHORITY)
            .unwrap();
        assert_eq!(initial.source_ip, "127.0.0.1".parse::<IpAddr>().unwrap());
        assert_eq!(initial.code.len(), 8);
        assert!(initial
            .code
            .bytes()
            .all(|symbol| CODE_ALPHABET.contains(&symbol)));
        let expires = pairings.store.lock().unwrap().entries[&id].expires;
        assert!(
            matches!(pairings.poll(&id, &secret, AUTHORITY, |_, _| unreachable!()), Err(Error::RateLimited { retry_after }) if retry_after >= Duration::from_millis(1))
        );
        assert_ne!(initial.id, id);
        assert_eq!(
            pairings.decide(&initial.id, true).unwrap().state,
            State::Approved
        );
        assert_eq!(
            pairings.decide(&initial.id, false).unwrap().state,
            State::Approved
        );
        let replay = pairings
            .create(&id, &secret, "192.0.2.5".parse().unwrap(), AUTHORITY)
            .unwrap();
        assert_eq!(replay.code, initial.code);
        assert_eq!(replay.id, initial.id);
        assert_eq!(replay.source_ip, initial.source_ip);
        assert_eq!(pairings.store.lock().unwrap().entries[&id].expires, expires);
        assert_eq!(
            pairings.cancel(&id, &secret, AUTHORITY).unwrap().view.state,
            State::Cancelled
        );
        assert_eq!(
            pairings.decide(&initial.id, true).unwrap().state,
            State::Cancelled
        );
        assert_eq!(
            pairings
                .create(&id, &secret, "192.0.2.5".parse().unwrap(), AUTHORITY)
                .unwrap()
                .state,
            State::Cancelled
        );
    }

    #[test]
    fn bounded_creation_and_owner_checks_preserve_other_requests() {
        let pairings = Pairings::new(Config {
            max_entries: 2,
            ..Config::default()
        })
        .unwrap();
        let (id, secret) = identity();
        create(&pairings, &id, &secret);
        let (second, second_secret) = identity();
        assert!(matches!(
            pairings.create(
                &second,
                &second_secret,
                "127.0.0.1".parse().unwrap(),
                AUTHORITY
            ),
            Err(Error::RateLimited { .. })
        ));
        create(&pairings, &second, &second_secret);
        assert_ne!(pairings.list()[0].code, pairings.list()[1].code);
        let (third, third_secret) = identity();
        pairings.store.lock().unwrap().next_create = None;
        assert!(matches!(
            pairings.create(
                &third,
                &third_secret,
                "127.0.0.1".parse().unwrap(),
                AUTHORITY
            ),
            Err(Error::Exhausted)
        ));
        assert!(matches!(
            pairings.create(&id, &second_secret, "127.0.0.1".parse().unwrap(), AUTHORITY),
            Err(Error::Collision)
        ));
        assert!(matches!(
            pairings.poll(&id, &second_secret, AUTHORITY, |_, _| unreachable!()),
            Err(Error::NotFound)
        ));
        assert!(matches!(
            pairings.cancel(&id, &secret, "other.test:8443"),
            Err(Error::NotFound)
        ));
        assert_eq!(pairings.list().len(), 2);
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&id)
            .unwrap()
            .expires = Instant::now();
        assert_eq!(
            pairings
                .create(&id, &secret, "127.0.0.1".parse().unwrap(), AUTHORITY)
                .unwrap()
                .state,
            State::Expired
        );
        assert_eq!(
            create(&pairings, &third, &third_secret).state,
            State::Pending
        );
        assert!(matches!(
            pairings.cancel(&id, &secret, AUTHORITY),
            Err(Error::NotFound)
        ));
    }

    #[test]
    fn failed_mint_can_retry_and_collected_cookie_replays_until_fixed_expiry() {
        let pairings = Pairings::new(Config::default()).unwrap();
        let (id, secret) = identity();
        let review = create(&pairings, &id, &secret);
        pairings.decide(&review.id, true).unwrap();
        ready(&pairings, &id);
        assert!(matches!(
            pairings.poll(&id, &secret, AUTHORITY, |_, _| Err(
                StatusCode::SERVICE_UNAVAILABLE
            )),
            Err(Error::Mint(StatusCode::SERVICE_UNAVAILABLE))
        ));
        assert_eq!(pairings.list()[0].state, State::Approved);
        ready(&pairings, &id);
        let cookie = HeaderValue::from_static("private=opaque; HttpOnly");
        let collected = pairings
            .poll(&id, &secret, AUTHORITY, |_, _| Ok(cookie.clone()))
            .unwrap();
        assert_eq!(collected.view.state, State::Collected);
        assert_eq!(collected.cookie, Some(cookie.clone()));
        ready(&pairings, &id);
        assert_eq!(
            pairings
                .poll(&id, &secret, AUTHORITY, |_, _| panic!("minted twice"))
                .unwrap()
                .cookie,
            Some(cookie.clone())
        );
        assert_eq!(
            pairings.cancel(&id, &secret, AUTHORITY).unwrap().cookie,
            Some(cookie)
        );
        let public = serde_json::to_string(&pairings.list()).unwrap();
        assert!(!public.contains(&id));
        assert!(!public.contains(&secret));
        assert!(!public.contains("opaque"));
        assert!(!public.contains(AUTHORITY));
        let applicant = serde_json::to_value(collected.view.applicant()).unwrap();
        assert_eq!(applicant.as_object().unwrap().len(), 4);
        assert!(applicant.get("sourceIp").is_none());
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&id)
            .unwrap()
            .expires = Instant::now();
        let expired = pairings
            .poll(&id, &secret, AUTHORITY, |_, _| panic!("expired mint"))
            .unwrap();
        assert_eq!(expired.view.state, State::Expired);
        assert!(expired.cookie.is_none());
    }

    #[test]
    fn concurrent_collection_calls_mint_at_most_once() {
        let pairings = Arc::new(Pairings::new(Config::default()).unwrap());
        let (id, secret) = identity();
        let review = create(&pairings, &id, &secret);
        pairings.decide(&review.id, true).unwrap();
        ready(&pairings, &id);
        let barrier = Arc::new(Barrier::new(9));
        let count = Arc::new(AtomicUsize::new(0));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let pairings = Arc::clone(&pairings);
                let barrier = Arc::clone(&barrier);
                let count = Arc::clone(&count);
                let id = id.clone();
                let secret = secret.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    pairings
                        .poll(&id, &secret, AUTHORITY, |_, _| {
                            count.fetch_add(1, Ordering::SeqCst);
                            Ok(HeaderValue::from_static("cookie=private"))
                        })
                        .is_ok()
                })
            })
            .collect();
        barrier.wait();
        assert_eq!(
            workers
                .into_iter()
                .filter_map(|worker| worker.join().unwrap().then_some(()))
                .count(),
            1
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn denied_cancellation_and_invalid_identifiers_do_not_change_owned_state() {
        let pairings = Pairings::new(Config::default()).unwrap();
        let (id, secret) = identity();
        let review = create(&pairings, &id, &secret);
        pairings.decide(&review.id, false).unwrap();
        assert_eq!(
            pairings.cancel(&id, &secret, AUTHORITY).unwrap().view.state,
            State::Denied
        );
        assert_eq!(
            pairings.decide(&review.id, true).unwrap().state,
            State::Denied
        );
        for invalid in [
            "12345678-90AB-4CDE-8FAB-1234567890AB",
            "00000000-0000-1000-8000-000000000000",
            "missing",
        ] {
            assert!(matches!(
                pairings.create(invalid, &secret, "127.0.0.1".parse().unwrap(), AUTHORITY),
                Err(Error::Invalid)
            ));
        }
        assert!(matches!(
            pairings.cancel(&id, "invalid", AUTHORITY),
            Err(Error::Invalid)
        ));
        assert_eq!(pairings.list()[0].state, State::Denied);
    }

    #[test]
    fn stale_review_cannot_approve_a_reused_applicant_identity_after_eviction() {
        let pairings = Pairings::new(Config {
            max_entries: 1,
            ..Config::default()
        })
        .unwrap();
        let (id, secret) = identity();
        let original = create(&pairings, &id, &secret);
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&id)
            .unwrap()
            .expires = Instant::now();
        let (other, other_secret) = identity();
        create(&pairings, &other, &other_secret);
        assert!(matches!(
            pairings.decide(&original.id, true),
            Err(Error::NotFound)
        ));
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&other)
            .unwrap()
            .expires = Instant::now();
        let replacement = create(&pairings, &id, &secret);
        assert_ne!(replacement.id, original.id);
        assert_eq!(
            pairings
                .create(&id, &secret, "192.0.2.5".parse().unwrap(), AUTHORITY)
                .unwrap()
                .id,
            replacement.id
        );
        assert!(matches!(
            pairings.decide(&original.id, true),
            Err(Error::NotFound)
        ));
        assert!(matches!(pairings.decide(&id, true), Err(Error::NotFound)));
        assert_eq!(pairings.list()[0].state, State::Pending);
        assert_eq!(
            pairings.decide(&replacement.id, true).unwrap().state,
            State::Approved
        );
    }

    #[test]
    fn provisional_devices_keep_first_hints_and_withdraw_on_every_terminal_transition() {
        let pairings = Pairings::new(Config::default()).unwrap();
        let (id, secret) = identity();
        let review = pairings
            .create_with_hints(
                &id,
                &secret,
                "127.0.0.1".parse().unwrap(),
                AUTHORITY,
                DeviceHints {
                    platform: Some("Android"),
                    mobile: true,
                },
            )
            .unwrap();
        let pending = pairings.with_pending(|pending| {
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].platform, Some("Android"));
            assert!(pending[0].mobile);
            pending[0].id.clone()
        });
        assert!(valid_id(&pending));
        assert_ne!(pending, id);
        assert_ne!(pending, review.id);
        pairings
            .create_with_hints(
                &id,
                &secret,
                "192.0.2.1".parse().unwrap(),
                AUTHORITY,
                DeviceHints {
                    platform: Some("Windows"),
                    mobile: false,
                },
            )
            .unwrap();
        pairings.decide(&review.id, true).unwrap();
        let (second, second_secret) = identity();
        let second_review = create(&pairings, &second, &second_secret);
        pairings.with_pending(|rows| {
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].id, pending);
            assert_eq!(rows[0].platform, Some("Android"));
            assert!(rows[0].mobile);
        });
        ready(&pairings, &id);
        pairings
            .poll(&id, &secret, AUTHORITY, |device, deadline| {
                assert_eq!(device, pending);
                assert!(deadline > Instant::now());
                Ok(HeaderValue::from_static("issued=once"))
            })
            .unwrap();
        assert_eq!(pairings.with_pending(|rows| rows.len()), 1);
        pairings.decide(&second_review.id, false).unwrap();
        assert_eq!(pairings.with_pending(|rows| rows.len()), 0);
        let (cancelled, cancelled_secret) = identity();
        let cancel_review = create(&pairings, &cancelled, &cancelled_secret);
        pairings.decide(&cancel_review.id, true).unwrap();
        pairings
            .cancel(&cancelled, &cancelled_secret, AUTHORITY)
            .unwrap();
        assert_eq!(pairings.with_pending(|rows| rows.len()), 0);
        let (expired, expired_secret) = identity();
        create(&pairings, &expired, &expired_secret);
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&expired)
            .unwrap()
            .expires = Instant::now();
        assert_eq!(pairings.with_pending(|rows| rows.len()), 0);
    }

    #[test]
    fn reused_applicant_gets_a_new_provisional_device_after_expired_eviction() {
        let pairings = Pairings::new(Config {
            max_entries: 1,
            ..Config::default()
        })
        .unwrap();
        let (id, secret) = identity();
        create(&pairings, &id, &secret);
        let first = pairings.with_pending(|rows| rows[0].id.clone());
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&id)
            .unwrap()
            .expires = Instant::now();
        let (other, other_secret) = identity();
        create(&pairings, &other, &other_secret);
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&other)
            .unwrap()
            .expires = Instant::now();
        create(&pairings, &id, &secret);
        let replacement = pairings.with_pending(|rows| rows[0].id.clone());
        assert_ne!(first, replacement);
    }

    #[test]
    fn committed_mint_crossing_deadline_delivers_once_and_expired_mint_is_normalized() {
        let pairings = Pairings::new(Config::default()).unwrap();
        let (id, secret) = identity();
        let review = create(&pairings, &id, &secret);
        pairings.decide(&review.id, true).unwrap();
        ready(&pairings, &id);
        let deadline = Instant::now() + Duration::from_millis(200);
        pairings
            .store
            .lock()
            .unwrap()
            .entries
            .get_mut(&id)
            .unwrap()
            .expires = deadline;
        let collected = pairings
            .poll(&id, &secret, AUTHORITY, |_, observed_deadline| {
                assert_eq!(observed_deadline, deadline);
                std::thread::sleep(
                    deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
                );
                Ok(HeaderValue::from_static("committed=once"))
            })
            .unwrap();
        assert_eq!(collected.view.state, State::Collected);
        assert!(collected.cookie.is_some());
        assert_eq!(
            pairings.store.lock().unwrap().entries[&id].expires,
            deadline
        );
        let replay = pairings
            .poll(&id, &secret, AUTHORITY, |_, _| panic!("committed twice"))
            .unwrap();
        assert_eq!(replay.view.state, State::Expired);
        assert!(replay.cookie.is_none());
        let (expired, expired_secret) = identity();
        let review = create(&pairings, &expired, &expired_secret);
        pairings.decide(&review.id, true).unwrap();
        ready(&pairings, &expired);
        let refused = pairings
            .poll(&expired, &expired_secret, AUTHORITY, |_, _| {
                Err(StatusCode::GONE)
            })
            .unwrap();
        assert_eq!(refused.view.state, State::Expired);
        assert!(refused.cookie.is_none());
        assert_eq!(pairings.with_pending(|rows| rows.len()), 0);
    }
}
