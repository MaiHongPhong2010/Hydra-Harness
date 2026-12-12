//! Authenticated local browser identities and connection presence owned by one Host.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;
use unicode_general_category::{get_general_category, GeneralCategory};
use uuid::Uuid;

const PROFILE_SOURCE: &str = "browser-profile";
const ISSUER: &str = "hydra/local-browser";

#[path = "rust_host_device_hub_web.rs"]
mod web;

/// Capacity and refresh policy for the local browser issuer and device directory.
#[derive(Clone, Copy, Debug)]
pub(super) struct Config {
    pub max_devices: usize,
    pub max_sessions: usize,
    pub session_idle_timeout: Duration,
    pub poll_interval_ms: u64,
    pub browser_profile_recognition: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_devices: 256,
            max_sessions: 512,
            session_idle_timeout: Duration::from_secs(24 * 60 * 60),
            poll_interval_ms: 2000,
            browser_profile_recognition: true,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct ConfigDocument {
    max_devices: usize,
    max_sessions: usize,
    session_idle_timeout_ms: u64,
    poll_interval_ms: u64,
    browser_profile_recognition: bool,
}

impl Default for ConfigDocument {
    fn default() -> Self {
        let config = Config::default();
        Self {
            max_devices: config.max_devices,
            max_sessions: config.max_sessions,
            session_idle_timeout_ms: config.session_idle_timeout.as_millis() as u64,
            poll_interval_ms: config.poll_interval_ms,
            browser_profile_recognition: config.browser_profile_recognition,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        json!(ConfigDocument::default())
    }

    pub fn schema() -> Value {
        json!({
            "maxDevices":{"type":"number","min":1,"step":1},
            "maxSessions":{"type":"number","min":1,"step":1},
            "sessionIdleTimeoutMs":{"type":"number","min":1,"step":1},
            "pollIntervalMs":{"type":"number","min":100,"max":60000,"step":1},
            "browserProfileRecognition":{"type":"boolean"}
        })
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let document: ConfigDocument = serde_json::from_value(value.clone()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid device-hub settings")
        })?;
        Self {
            max_devices: document.max_devices,
            max_sessions: document.max_sessions,
            session_idle_timeout: Duration::from_millis(document.session_idle_timeout_ms),
            poll_interval_ms: document.poll_interval_ms,
            browser_profile_recognition: document.browser_profile_recognition,
        }
        .validate()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.message))
    }

    fn validate(self) -> Result<Self, Error> {
        if self.max_devices == 0
            || self.max_sessions == 0
            || self.session_idle_timeout.is_zero()
            || !(100..=60_000).contains(&self.poll_interval_ms)
        {
            return Err(failure(
                400,
                "device-hub/invalid-config",
                "Invalid device directory limits.",
            ));
        }
        Ok(self)
    }
}

/// Public failures contain no credential material or browser evidence.
#[derive(Debug, Clone, Copy)]
pub(super) struct Error {
    pub status: u16,
    pub code: &'static str,
    pub message: &'static str,
}

fn failure(status: u16, code: &'static str, message: &'static str) -> Error {
    Error {
        status,
        code,
        message,
    }
}

fn unauthorized() -> Error {
    failure(
        401,
        "device-hub/unbound",
        "This browser has no active device login.",
    )
}

/// Shared device state for one Host lifetime. The issuer checks admission before binding.
#[derive(Clone)]
pub(super) struct Hub {
    state: Arc<Mutex<State>>,
    web_gate: Arc<Mutex<()>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new(Config::default()).expect("valid default device directory configuration")
    }
}

#[derive(Clone, Eq, PartialEq, Hash, Ord, PartialOrd)]
struct DeviceId(String);

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
struct Credential([u8; 32]);

struct State {
    config: Config,
    host_id: DeviceId,
    sessions: HashMap<Credential, Login>,
    rows: BTreeMap<DeviceId, Row>,
    web: web::Directory,
}

struct Login {
    device: DeviceId,
    recognized: bool,
    active: usize,
    last_used: Instant,
    revoked: watch::Sender<bool>,
}

struct Row {
    details: Details,
    observed_gateway: bool,
    last_login_at: u64,
    detached_at: Option<Instant>,
}

/// One live stream. Dropping the guard withdraws only this tab's presence.
pub(super) struct Presence {
    pub frame: Value,
    pub revoked: watch::Receiver<bool>,
    owner: Weak<Mutex<State>>,
    credential: PresenceKey,
}

enum PresenceKey {
    Local(Credential),
    Web(String),
}

impl Drop for Presence {
    fn drop(&mut self) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let mut state = owner.lock().unwrap();
        match &self.credential {
            PresenceKey::Local(credential) => {
                if let Some(login) = state.sessions.get_mut(credential) {
                    login.active = login.active.saturating_sub(1);
                    login.last_used = Instant::now();
                }
            }
            PresenceKey::Web(peer) => state.web.leave(peer),
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for login in self.sessions.values() {
            login.revoked.send_replace(true);
        }
        self.web.close();
    }
}

impl Hub {
    /// Construct a directory with deployment-owned capacity and expiry limits.
    pub fn new(config: Config) -> Result<Self, Error> {
        let config = config.validate()?;
        Ok(Self {
            state: Arc::new(Mutex::new(State {
                config,
                host_id: DeviceId(Uuid::new_v4().to_string()),
                sessions: HashMap::new(),
                rows: BTreeMap::new(),
                web: web::Directory::default(),
            })),
            web_gate: Arc::new(Mutex::new(())),
        })
    }

    /// Issue an opaque credential after the HTTP owner has admitted a local browser.
    pub fn bind(&self) -> Result<Value, Error> {
        let mut state = self.state.lock().unwrap();
        state.expire();
        if state.sessions.len() >= state.config.max_sessions {
            return Err(failure(
                429,
                "device-hub/capacity",
                "The browser login limit has been reached.",
            ));
        }
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let credential = Credential::parse(&token)?;
        let device = DeviceId(Uuid::new_v4().to_string());
        let last_login_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64;
        state.rows.insert(
            device.clone(),
            Row {
                details: Details::default(),
                observed_gateway: false,
                last_login_at,
                detached_at: None,
            },
        );
        let (revoked, _) = watch::channel(false);
        state.sessions.insert(
            credential,
            Login {
                device,
                recognized: false,
                active: 0,
                last_used: Instant::now(),
                revoked,
            },
        );
        Ok(json!({"token":token,"hostId":state.host_id.0}))
    }

    /// Read the directory for the authenticated caller and refresh its idle deadline.
    pub fn list(&self, token: &str) -> Result<Value, Error> {
        let credential = Credential::parse(token)?;
        let mut state = self.state.lock().unwrap();
        state.expire();
        let login = state.authenticate(credential)?;
        let current = login.recognized.then(|| login.device.0.clone());
        let devices: Vec<_> = state
            .rows
            .iter()
            .map(|(id, row)| {
                let bindings: Vec<_> = state
                    .sessions
                    .values()
                    .filter(|login| &login.device == id)
                    .collect();
                let status = if row.observed_gateway {
                    if bindings.iter().any(|login| login.active > 0) {
                        "live"
                    } else {
                        "disconnected"
                    }
                } else if bindings.is_empty() {
                    "unknown"
                } else {
                    "preparing"
                };
                let source = if row.observed_gateway {
                    "dsh/gateway"
                } else {
                    "dsh/admission"
                };
                let mut value = json!({"id":id.0,"kind":row.details.kind(),"secure":false,
                "states":[{"source":source,"status":status}],"lastLoginAt":row.last_login_at});
                row.details.apply(value.as_object_mut().unwrap());
                value
            })
            .collect();
        Ok(json!({"hostId":state.host_id.0,"currentDeviceId":current,
            "devices":devices,"pollIntervalMs":state.config.poll_interval_ms}))
    }

    /// Hold one authenticated browser tab online until its guard is dropped or revoked.
    pub fn presence(&self, token: &str) -> Result<Presence, Error> {
        let credential = Credential::parse(token)?;
        let mut state = self.state.lock().unwrap();
        state.expire();
        let recognition = state.config.browser_profile_recognition;
        let login = state.authenticate(credential)?;
        login.active = login
            .active
            .checked_add(1)
            .ok_or_else(|| failure(429, "device-hub/capacity", "Too many presence streams."))?;
        let device = login.device.clone();
        let source = (recognition && !login.recognized).then_some(PROFILE_SOURCE);
        let revoked = login.revoked.subscribe();
        state
            .rows
            .get_mut(&device)
            .expect("bound device exists")
            .observed_gateway = true;
        Ok(Presence {
            frame: json!({"hostId":state.host_id.0,"recognition":source}),
            revoked,
            owner: Arc::downgrade(&self.state),
            credential: PresenceKey::Local(credential),
        })
    }

    /// Apply validated page descriptions to the caller's device while its presence is live.
    pub fn report_browser_details(&self, token: &str, raw: &Value) -> Result<Value, Error> {
        let credential = Credential::parse(token)?;
        let mut state = self.state.lock().unwrap();
        state.expire();
        let device = state.interactive(credential)?.device.clone();
        let details = Details::parse(raw)?;
        let row = state.rows.get_mut(&device).expect("bound device exists");
        row.details.merge(details);
        Ok(Value::Null)
    }

    /// Associate this login with its origin-local profile key without retaining that key.
    pub fn report_recognition(&self, token: &str, raw: &Value) -> Result<Value, Error> {
        let credential = Credential::parse(token)?;
        let mut state = self.state.lock().unwrap();
        state.expire();
        let recognition = state.config.browser_profile_recognition;
        let login = state.interactive(credential)?;
        let object = raw
            .as_object()
            .filter(|value| value.len() == 2)
            .ok_or_else(invalid_profile)?;
        if object.get("source").and_then(Value::as_str) != Some(PROFILE_SOURCE) {
            return Err(failure(
                409,
                "device-hub/recognition-unavailable",
                "This recognition source is unavailable.",
            ));
        }
        let key = object
            .get("evidence")
            .and_then(Value::as_str)
            .ok_or_else(invalid_profile)?;
        if !profile_key(key) {
            return Err(invalid_profile());
        }
        let device = recognized_device_id(key);
        if !recognition {
            return Err(failure(
                409,
                "device-hub/recognition-unavailable",
                "Browser profile recognition is disabled.",
            ));
        }
        if login.recognized && login.device != device {
            return Err(failure(
                409,
                "device-hub/recognition-conflict",
                "This login already identifies another device.",
            ));
        }
        if login.device == device {
            return Ok(Value::Null);
        }
        let previous = login.device.clone();
        login.device = device.clone();
        login.recognized = true;
        let retired = state
            .rows
            .remove(&previous)
            .expect("provisional login owns a row");
        match state.rows.get_mut(&device) {
            Some(row) => {
                row.details.merge(retired.details);
                row.observed_gateway |= retired.observed_gateway;
                row.last_login_at = row.last_login_at.max(retired.last_login_at);
                row.detached_at = None;
            }
            None => {
                state.rows.insert(device, retired);
            }
        }
        Ok(Value::Null)
    }

    /// Revoke the local issuer's logins for another device and terminate all of its presence streams.
    pub fn request_logout(&self, token: &str, raw: &Value) -> Result<Value, Error> {
        let credential = Credential::parse(token)?;
        let mut state = self.state.lock().unwrap();
        state.expire();
        let caller = state.authenticate(credential)?;
        let target = raw
            .as_object()
            .filter(|object| object.len() == 1)
            .and_then(|object| object.get("deviceId"))
            .and_then(Value::as_str)
            .filter(|id| Uuid::parse_str(id).is_ok())
            .map(|id| DeviceId(id.into()))
            .ok_or_else(|| {
                failure(
                    400,
                    "device-hub/invalid-device",
                    "A device UUID is required.",
                )
            })?;
        if !caller.recognized {
            return Err(failure(
                403,
                "device-hub/device-required",
                "Identify this browser before managing another device.",
            ));
        }
        if caller.device == target {
            return Err(failure(
                409,
                "device-hub/current-device",
                "A device cannot request its own remote logout.",
            ));
        }
        let credentials: Vec<_> = state
            .sessions
            .iter()
            .filter_map(|(key, login)| (login.device == target).then_some(*key))
            .collect();
        if credentials.is_empty() {
            return Ok(
                json!({"status":"rejected","reason":if state.rows.contains_key(&target) { "no-known-issuer" } else { "not-found" }}),
            );
        }
        for credential in credentials {
            state.remove_login(credential);
        }
        state.rows.remove(&target);
        Ok(json!({"status":"completed","deviceId":target.0,
            "issuers":[{"issuer":ISSUER,"state":"revoked"}]}))
    }

    /// Revoke the caller's local credential and close every stream admitted with it.
    pub fn sign_out(&self, token: &str) -> Result<Value, Error> {
        let credential = Credential::parse(token)?;
        let mut state = self.state.lock().unwrap();
        state.expire();
        state.authenticate(credential)?;
        state.remove_login(credential);
        state.prune();
        Ok(Value::Null)
    }
}

impl Credential {
    fn parse(token: &str) -> Result<Self, Error> {
        if token.len() != 64
            || !token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(unauthorized());
        }
        Ok(Self(Sha256::digest(token.as_bytes()).into()))
    }
}

impl State {
    fn authenticate(&mut self, credential: Credential) -> Result<&mut Login, Error> {
        let login = self
            .sessions
            .get_mut(&credential)
            .ok_or_else(unauthorized)?;
        login.last_used = Instant::now();
        Ok(login)
    }

    fn interactive(&mut self, credential: Credential) -> Result<&mut Login, Error> {
        let login = self.authenticate(credential)?;
        if login.active == 0 {
            return Err(failure(
                409,
                "device-hub/browser-report-unavailable",
                "Browser reports require active presence.",
            ));
        }
        Ok(login)
    }

    fn remove_login(&mut self, credential: Credential) {
        if let Some(login) = self.sessions.remove(&credential) {
            login.revoked.send_replace(true);
            if !self
                .sessions
                .values()
                .any(|other| other.device == login.device)
            {
                self.rows
                    .get_mut(&login.device)
                    .expect("bound device exists")
                    .detached_at = Some(Instant::now());
            }
        }
    }

    fn expire(&mut self) {
        let expired: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|(credential, login)| {
                (login.active == 0 && login.last_used.elapsed() >= self.config.session_idle_timeout)
                    .then_some(*credential)
            })
            .collect();
        for credential in expired {
            self.remove_login(credential);
        }
        self.prune();
    }

    fn prune(&mut self) {
        let mut detached: Vec<_> = self
            .rows
            .iter()
            .filter_map(|(id, row)| row.detached_at.map(|time| (time, id.clone())))
            .collect();
        detached.sort_by_key(|(time, _)| *time);
        for (_, id) in detached
            .iter()
            .take(detached.len().saturating_sub(self.config.max_devices))
        {
            self.rows.remove(id);
        }
    }
}

fn invalid_profile() -> Error {
    failure(
        400,
        "device-hub/invalid-profile",
        "A lowercase browser profile UUIDv4 is required.",
    )
}

fn profile_key(key: &str) -> bool {
    Uuid::parse_str(key).is_ok_and(|id| {
        id.get_version_num() == 4
            && id.get_variant() == uuid::Variant::RFC4122
            && id.to_string() == key
    })
}

fn recognized_device_id(key: &str) -> DeviceId {
    let mut hash = Sha256::new();
    hash.update(b"dsh-device-hub/browser-profile\0");
    hash.update(key.as_bytes());
    let digest = hash.finalize();
    let mut bytes: [u8; 16] = digest[..16]
        .try_into()
        .expect("SHA256 has sixteen prefix bytes");
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    DeviceId(Uuid::from_bytes(bytes).to_string())
}

#[derive(Clone, Default)]
struct Details {
    platform: Option<String>,
    platform_version: Option<String>,
    model: Option<String>,
    browser_name: Option<String>,
    browser_version: Option<String>,
    form_factor: Option<String>,
}

impl Details {
    fn parse(raw: &Value) -> Result<Self, Error> {
        let invalid = || {
            failure(
                400,
                "device-hub/invalid-browser-report",
                "The browser display fields are invalid.",
            )
        };
        let object = raw.as_object().ok_or_else(invalid)?;
        if object.keys().any(|key| {
            ![
                "platform",
                "osVersion",
                "model",
                "browserName",
                "browserVersion",
                "formFactor",
            ]
            .contains(&key.as_str())
        }) {
            return Err(invalid());
        }
        let field = |name: &str, limit: usize| -> Result<Option<String>, Error> {
            object
                .get(name)
                .map(|value| {
                    let text = value.as_str().ok_or_else(invalid)?;
                    if text.chars().count() > limit
                        || text.trim().is_empty()
                        || text.chars().any(forbidden_character)
                    {
                        return Err(invalid());
                    }
                    Ok(text.trim().to_owned())
                })
                .transpose()
        };
        let platform = field("platform", 128)?;
        let platform_version = field("osVersion", 32)?;
        let model = field("model", 128)?;
        let browser_name = field("browserName", 128)?.map(|name| match name.as_str() {
            "Edge" => "Microsoft Edge".into(),
            "Samsung Internet" => "Samsung Internet for Android".into(),
            _ => name,
        });
        let browser_version = field("browserVersion", 32)?;
        let form_factor = field("formFactor", 16)?;
        if (platform.is_none() && (platform_version.is_some() || model.is_some()))
            || (browser_name.is_none() && browser_version.is_some())
            || [platform_version.as_ref(), browser_version.as_ref()]
                .into_iter()
                .flatten()
                .any(|version| !numeric_version(version))
            || form_factor.as_ref().is_some_and(|value| {
                ![
                    "desktop",
                    "mobile",
                    "tablet",
                    "tv",
                    "xr",
                    "automotive",
                    "watch",
                    "eink",
                ]
                .contains(&value.as_str())
            })
        {
            return Err(invalid());
        }
        Ok(Self {
            platform,
            platform_version,
            model: model.filter(|value| specific_model(value)),
            browser_name,
            browser_version,
            form_factor,
        })
    }

    fn merge(&mut self, incoming: Self) {
        let same_platform = incoming.platform.as_ref().is_none_or(|platform| {
            self.platform.as_ref().is_some_and(|previous| {
                normalized_platform(previous) == normalized_platform(platform)
            })
        });
        if !same_platform {
            self.platform_version = None;
            self.model = None;
        }
        if incoming.platform.is_some() {
            self.platform = incoming.platform;
        }
        if incoming.platform_version.is_some() {
            self.platform_version = incoming.platform_version;
        }
        if incoming.model.is_some() {
            self.model = incoming.model;
        }
        if let Some(name) = incoming.browser_name {
            let keep_previous = self.browser_name.as_deref() == Some(&name)
                && incoming.browser_version.as_ref().is_none_or(|version| {
                    self.browser_version
                        .as_ref()
                        .is_some_and(|previous| previous.starts_with(&format!("{version}.")))
                });
            if !keep_previous {
                self.browser_version = incoming.browser_version;
            }
            self.browser_name = Some(name);
        }
        if incoming.form_factor.is_some() {
            self.form_factor = incoming.form_factor;
        }
    }

    fn kind(&self) -> &str {
        match self.form_factor.as_deref() {
            Some("mobile" | "tablet") => "phone",
            Some("desktop") => "desktop",
            _ => "browser",
        }
    }

    fn apply(&self, output: &mut Map<String, Value>) {
        for (name, value) in [
            ("platform", &self.platform),
            ("platformVersion", &self.platform_version),
            ("model", &self.model),
        ] {
            if let Some(value) = value {
                output.insert(name.into(), json!(value));
            }
        }
        if let Some(name) = &self.browser_name {
            let mut browser = json!({"name":name});
            if let Some(version) = &self.browser_version {
                browser["version"] = json!(version);
            }
            output.insert("browser".into(), browser);
        }
    }
}

fn normalized_platform(value: &str) -> String {
    value.to_lowercase().replace(' ', "")
}

fn numeric_version(value: &str) -> bool {
    value
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn forbidden_character(value: char) -> bool {
    value.is_control() || get_general_category(value) == GeneralCategory::Format
}

fn specific_model(value: &str) -> bool {
    ![
        "k",
        "unknown",
        "generic",
        "android",
        "mobile",
        "tablet",
        "phone",
        "iphone",
        "ipad",
        "ipod",
        "macintosh",
        "macintel",
        "linux",
        "wv",
        "aarch64",
    ]
    .contains(&value.to_lowercase().as_str())
        && !["rv:", "build/", "arm", "x86"]
            .iter()
            .any(|prefix| value.to_lowercase().starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(hub: &Hub) -> String {
        hub.bind().unwrap()["token"].as_str().unwrap().into()
    }

    fn identify(hub: &Hub, token: &str, key: &str) {
        hub.report_recognition(token, &json!({"source":PROFILE_SOURCE,"evidence":key}))
            .unwrap();
    }

    fn current(hub: &Hub, token: &str) -> Value {
        hub.list(token).unwrap()["currentDeviceId"].clone()
    }

    #[test]
    fn profile_ids_match_pinned_source_and_require_canonical_rfc4122_keys() {
        let key = "d86b8e0f-08cb-4a60-91e1-1c3c60e592ea";
        assert!(profile_key(key));
        assert_eq!(
            recognized_device_id(key).0,
            "6b6b169b-f285-83f7-bbb9-2b317667f21f"
        );
        for rejected in [
            "d86b8e0f-08cb-4a60-c1e1-1c3c60e592ea",
            "d86b8e0f-08cb-5a60-91e1-1c3c60e592ea",
            "D86B8E0F-08CB-4A60-91E1-1C3C60E592EA",
        ] {
            assert!(!profile_key(rejected));
        }
    }

    #[test]
    fn login_is_unrecognized_until_live_profile_report_and_presence_counts_tabs() {
        let hub = Hub::default();
        let token = token(&hub);
        assert_eq!(current(&hub, &token), Value::Null);
        assert_eq!(
            hub.report_browser_details(&token, &json!({}))
                .unwrap_err()
                .code,
            "device-hub/browser-report-unavailable"
        );
        let first = hub.presence(&token).unwrap();
        let second = hub.presence(&token).unwrap();
        assert_eq!(first.frame["recognition"], PROFILE_SOURCE);
        identify(&hub, &token, "d86b8e0f-08cb-4a60-91e1-1c3c60e592ea");
        assert!(current(&hub, &token).is_string());
        assert_eq!(
            hub.list(&token).unwrap()["devices"][0]["states"][0]["status"],
            "live"
        );
        drop(first);
        assert_eq!(
            hub.list(&token).unwrap()["devices"][0]["states"][0]["status"],
            "live"
        );
        drop(second);
        assert_eq!(
            hub.list(&token).unwrap()["devices"][0]["states"][0]["status"],
            "disconnected"
        );
    }

    #[test]
    fn matching_profiles_merge_logins_preserve_details_and_refuse_identity_swaps() {
        let hub = Hub::default();
        let first = token(&hub);
        let second = token(&hub);
        let _first = hub.presence(&first).unwrap();
        let _second = hub.presence(&second).unwrap();
        hub.report_browser_details(&first, &json!({"platform":"macOS","osVersion":"14.2","browserName":"Safari","browserVersion":"17.2","formFactor":"desktop"})).unwrap();
        let key = "fba65c85-861a-4f43-9c10-ad7a2e135f26";
        identify(&hub, &first, key);
        identify(&hub, &second, key);
        assert_eq!(current(&hub, &first), current(&hub, &second));
        assert_eq!(
            hub.list(&first).unwrap()["devices"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        hub.report_browser_details(&second, &json!({"platform":"iOS","formFactor":"tablet"}))
            .unwrap();
        let row = hub.list(&first).unwrap()["devices"][0].clone();
        assert_eq!(row["platform"], "iOS");
        assert!(row.get("platformVersion").is_none());
        assert_eq!(row["kind"], "phone");
        assert_eq!(row["browser"]["version"], "17.2");
        assert_eq!(
            hub.report_recognition(
                &first,
                &json!({"source":PROFILE_SOURCE,"evidence":Uuid::new_v4().to_string()})
            )
            .unwrap_err()
            .code,
            "device-hub/recognition-conflict"
        );
    }

    #[test]
    fn logout_revokes_all_target_logins_and_leaves_other_devices_present() {
        let hub = Hub::default();
        let owner = token(&hub);
        let target = token(&hub);
        let sibling = token(&hub);
        let _owner_presence = hub.presence(&owner).unwrap();
        let target_presence = hub.presence(&target).unwrap();
        let sibling_presence = hub.presence(&sibling).unwrap();
        let key = Uuid::new_v4().to_string();
        identify(&hub, &owner, &Uuid::new_v4().to_string());
        identify(&hub, &target, &key);
        identify(&hub, &sibling, &key);
        let target_id = current(&hub, &target);
        assert_eq!(
            hub.request_logout(&owner, &json!({"deviceId":current(&hub,&owner)}))
                .unwrap_err()
                .code,
            "device-hub/current-device"
        );
        let result = hub
            .request_logout(&owner, &json!({"deviceId":target_id}))
            .unwrap();
        assert_eq!(result["status"], "completed");
        assert!(*target_presence.revoked.borrow());
        assert!(*sibling_presence.revoked.borrow());
        assert_eq!(hub.list(&target).unwrap_err().status, 401);
        assert_eq!(hub.list(&sibling).unwrap_err().status, 401);
        assert_eq!(
            hub.list(&owner).unwrap()["devices"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn expiry_is_monotonic_retained_rows_are_bounded_and_active_presence_survives() {
        let hub = Hub::new(Config {
            max_devices: 1,
            session_idle_timeout: Duration::from_secs(60),
            ..Config::default()
        })
        .unwrap();
        let active = token(&hub);
        let _presence = hub.presence(&active).unwrap();
        let idle = token(&hub);
        let older = token(&hub);
        {
            let mut state = hub.state.lock().unwrap();
            for login in state.sessions.values_mut() {
                login.last_used = Instant::now() - Duration::from_secs(61);
            }
        }
        let devices = hub.list(&active).unwrap()["devices"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(devices, 2);
        assert_eq!(hub.list(&idle).unwrap_err().status, 401);
        assert_eq!(hub.list(&older).unwrap_err().status, 401);
        assert_eq!(hub.state.lock().unwrap().sessions.len(), 1);
    }

    #[test]
    fn credential_material_is_hashed_and_rejected_reports_do_not_mutate_directory() {
        let hub = Hub::default();
        let token = token(&hub);
        let _presence = hub.presence(&token).unwrap();
        let before = hub.list(&token).unwrap();
        for invalid in [
            json!({"platform":"iOS\u{202e}"}),
            json!({"osVersion":"18.0"}),
            json!({"browserVersion":"1.0"}),
            json!({"source":"browser"}),
            json!({"platform":"Windows","osVersion":"11 beta"}),
        ] {
            assert_eq!(
                hub.report_browser_details(&token, &invalid)
                    .unwrap_err()
                    .code,
                "device-hub/invalid-browser-report"
            );
        }
        assert_eq!(hub.list(&token).unwrap(), before);
        assert_eq!(hub.list("malformed").unwrap_err().status, 401);
        assert_eq!(
            hub.state.lock().unwrap().sessions.keys().next().unwrap().0,
            Sha256::digest(token.as_bytes()).as_slice()
        );
        hub.sign_out(&token).unwrap();
        assert_eq!(hub.list(&token).unwrap_err().status, 401);
    }
}
