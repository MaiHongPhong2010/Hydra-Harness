//! Device directory projections for the native HTTPS authentication issuer.

use super::super::remote_pairings::PendingDevice;
use super::super::web_auth::{Auth, BrowserLogin, DeviceError, DeviceLogout, Kind, Peer};
use super::*;
use std::collections::BTreeSet;

const WEB_ISSUER: &str = "hydra/web-auth";

#[derive(Default)]
pub(super) struct Directory {
    sessions: HashMap<String, WebPresence>,
    rows: BTreeMap<DeviceId, Row>,
}

struct WebPresence {
    device: DeviceId,
    active: usize,
    revoked: watch::Sender<bool>,
}

impl Directory {
    pub(super) fn leave(&mut self, peer: &str) {
        if let Some(session) = self.sessions.get_mut(peer) {
            session.active = session.active.saturating_sub(1);
        }
    }

    pub(super) fn close(&mut self) {
        for session in self.sessions.values() {
            session.revoked.send_replace(true);
        }
    }

    fn sync(&mut self, logins: &[BrowserLogin]) {
        let known: HashMap<_, _> = logins
            .iter()
            .map(|login| (login.id.as_str(), login))
            .collect();
        let mut movements = Vec::new();
        self.sessions.retain(|id, session| {
            let Some(login) = known.get(id.as_str()) else {
                session.revoked.send_replace(true);
                return false;
            };
            let device = DeviceId(login.device_id.clone());
            if session.device != device {
                movements.push((session.device.clone(), device.clone()));
                session.device = device;
            }
            true
        });
        for (previous, device) in movements {
            if let Some(prior) = self.rows.get(&previous) {
                let details = prior.details.clone();
                let observed = prior.observed_gateway;
                let last_login_at = prior.last_login_at;
                let target = self.rows.entry(device).or_insert_with(|| Row {
                    details: Details::default(),
                    observed_gateway: false,
                    last_login_at,
                    detached_at: None,
                });
                target.details.merge(details);
                target.observed_gateway |= observed;
                target.last_login_at = target.last_login_at.max(last_login_at);
            }
        }
        let devices: BTreeSet<_> = logins
            .iter()
            .map(|login| DeviceId(login.device_id.clone()))
            .collect();
        self.rows.retain(|id, _| devices.contains(id));
        for login in logins {
            if let Some(row) = self.rows.get_mut(&DeviceId(login.device_id.clone())) {
                row.last_login_at = row.last_login_at.max(login.last_login_at);
            }
        }
    }

    fn interactive(&self, peer: &Peer) -> Result<DeviceId, Error> {
        self.sessions
            .get(peer.id())
            .filter(|session| session.active > 0)
            .map(|session| session.device.clone())
            .ok_or_else(report_unavailable)
    }

    fn make_room(
        &mut self,
        config: Config,
        login: &BrowserLogin,
        local_sessions: usize,
    ) -> Result<(), Error> {
        if !self.sessions.contains_key(&login.id)
            && self.sessions.len() + local_sessions >= config.max_sessions
        {
            self.sessions.retain(|_, session| session.active > 0);
            if self.sessions.len() + local_sessions >= config.max_sessions {
                return Err(capacity());
            }
        }
        let device = DeviceId(login.device_id.clone());
        if !self.rows.contains_key(&device) && self.rows.len() >= config.max_devices {
            let oldest = self
                .rows
                .iter()
                .filter(|(id, _)| {
                    !self
                        .sessions
                        .values()
                        .any(|session| &session.device == *id && session.active > 0)
                })
                .min_by_key(|(_, row)| row.last_login_at)
                .map(|(id, _)| id.clone())
                .ok_or_else(capacity)?;
            self.rows.remove(&oldest);
        }
        self.rows.entry(device).or_insert_with(|| Row {
            details: Details::default(),
            observed_gateway: true,
            last_login_at: login.last_login_at,
            detached_at: None,
        });
        Ok(())
    }
}

impl Hub {
    /// Bind the actual HTTPS browser credential without creating a parallel bearer login.
    pub fn bind_web(&self, auth: &Auth, peer: &Peer) -> Result<Value, Error> {
        let _gate = self.web_gate.lock().unwrap();
        let (_, logins) = snapshot(auth, peer)?;
        let mut state = self.state.lock().unwrap();
        state.web.sync(&logins);
        Ok(json!({"token":null,"hostId":state.host_id.0}))
    }

    /// List every durable browser device, then bounded applicants from the caller-held pairing snapshot.
    pub fn list_web(
        &self,
        auth: &Auth,
        peer: &Peer,
        pending: &[PendingDevice],
    ) -> Result<Value, Error> {
        let _gate = self.web_gate.lock().unwrap();
        let (current, logins) = snapshot(auth, peer)?;
        let mut state = self.state.lock().unwrap();
        state.web.sync(&logins);
        let mut devices = BTreeMap::<DeviceId, (u64, bool)>::new();
        for login in logins {
            devices
                .entry(DeviceId(login.device_id))
                .and_modify(|(last_login_at, recognized)| {
                    *last_login_at = (*last_login_at).max(login.last_login_at);
                    *recognized |= login.recognized;
                })
                .or_insert((login.last_login_at, login.recognized));
        }
        let mut known: BTreeSet<_> = devices.keys().map(|id| id.0.clone()).collect();
        let mut devices: Vec<_> = devices.into_iter().map(|(id, (last_login_at, recognized))| {
            let active = state.web.sessions.values().any(|session| session.device == id && session.active > 0);
            let row = state.web.rows.get(&id);
            let (source, status) = if active {
                ("dsh/gateway", "live")
            } else if recognized || row.is_some_and(|row| row.observed_gateway) {
                ("dsh/gateway", "disconnected")
            } else {
                ("dsh/admission", "preparing")
            };
            let details = row.map(|row| &row.details);
            let mut value = json!({"id":id.0,"kind":details.map_or("browser", Details::kind),"secure":true,
                "states":[{"source":source,"status":status}],"lastLoginAt":last_login_at});
            if let Some(details) = details { details.apply(value.as_object_mut().unwrap()); }
            value
        }).collect();
        let mut appended = 0;
        for applicant in pending {
            if appended >= state.config.max_devices {
                break;
            }
            if !known.insert(applicant.id.clone()) {
                continue;
            }
            let mut value = json!({"id":applicant.id,"kind":if applicant.mobile {"phone"} else {"browser"},"secure":true,
                "states":[{"source":"dsh/admission","status":"pending"}]});
            if let Some(platform) = applicant.platform {
                value
                    .as_object_mut()
                    .unwrap()
                    .insert("platform".into(), json!(platform));
            }
            devices.push(value);
            appended += 1;
        }
        Ok(
            json!({"hostId":state.host_id.0,"currentDeviceId":current.recognized.then_some(current.device_id),
            "devices":devices,"pollIntervalMs":state.config.poll_interval_ms}),
        )
    }

    /// Hold one actual browser login online until this tab's stream is dropped.
    pub fn presence_web(&self, auth: &Auth, peer: &Peer) -> Result<Presence, Error> {
        let _gate = self.web_gate.lock().unwrap();
        let (login, logins) = snapshot(auth, peer)?;
        let mut state = self.state.lock().unwrap();
        state.web.sync(&logins);
        let config = state.config;
        let local_sessions = state.sessions.len();
        state.web.make_room(config, &login, local_sessions)?;
        let session = state
            .web
            .sessions
            .entry(login.id.clone())
            .or_insert_with(|| WebPresence {
                device: DeviceId(login.device_id.clone()),
                active: 0,
                revoked: watch::channel(false).0,
            });
        session.active = session.active.checked_add(1).ok_or_else(capacity)?;
        let revoked = session.revoked.subscribe();
        Ok(Presence {
            frame: json!({"hostId":state.host_id.0,"recognition":(config.browser_profile_recognition && !login.recognized).then_some(PROFILE_SOURCE)}),
            revoked,
            owner: Arc::downgrade(&self.state),
            credential: PresenceKey::Web(peer.id().to_owned()),
        })
    }

    /// Accept validated display details only while this browser has an actual presence stream.
    pub fn report_browser_details_web(
        &self,
        auth: &Auth,
        peer: &Peer,
        raw: &Value,
    ) -> Result<Value, Error> {
        let _gate = self.web_gate.lock().unwrap();
        let (_, logins) = snapshot(auth, peer)?;
        let details = Details::parse(raw)?;
        let mut state = self.state.lock().unwrap();
        state.web.sync(&logins);
        let device = state.web.interactive(peer)?;
        state
            .web
            .rows
            .get_mut(&device)
            .ok_or_else(report_unavailable)?
            .details
            .merge(details);
        Ok(Value::Null)
    }

    /// Persist the validated profile-derived device identity through the credential issuer.
    pub fn report_recognition_web(
        &self,
        auth: &Auth,
        peer: &Peer,
        raw: &Value,
    ) -> Result<Value, Error> {
        let _gate = self.web_gate.lock().unwrap();
        let (_, logins) = snapshot(auth, peer)?;
        let object = raw
            .as_object()
            .filter(|fields| fields.len() == 2)
            .ok_or_else(invalid_profile)?;
        if object.get("source").and_then(Value::as_str) != Some(PROFILE_SOURCE) {
            return Err(recognition_unavailable());
        }
        let key = object
            .get("evidence")
            .and_then(Value::as_str)
            .filter(|key| profile_key(key))
            .ok_or_else(invalid_profile)?;
        {
            let mut state = self.state.lock().unwrap();
            state.web.sync(&logins);
            if !state.config.browser_profile_recognition {
                return Err(recognition_unavailable());
            }
            state.web.interactive(peer)?;
        }
        let device = recognized_device_id(key);
        auth.recognize_browser(peer, &device.0)
            .map_err(device_error)?;
        let (_, logins) = snapshot(auth, peer)?;
        self.state.lock().unwrap().web.sync(&logins);
        Ok(Value::Null)
    }

    /// Persist issuer revocation before withdrawing another device's rows and streams.
    pub fn request_logout_web(
        &self,
        auth: &Auth,
        peer: &Peer,
        raw: &Value,
    ) -> Result<Value, Error> {
        let _gate = self.web_gate.lock().unwrap();
        snapshot(auth, peer)?;
        let device = raw
            .as_object()
            .filter(|object| object.len() == 1)
            .and_then(|object| object.get("deviceId"))
            .and_then(Value::as_str)
            .filter(|id| Uuid::parse_str(id).is_ok())
            .ok_or_else(|| {
                failure(
                    400,
                    "device-hub/invalid-device",
                    "A device UUID is required.",
                )
            })?;
        match auth.logout_device(peer, device).map_err(device_error)? {
            DeviceLogout::Current => Err(failure(
                409,
                "device-hub/current-device",
                "A device cannot request its own remote logout.",
            )),
            DeviceLogout::Unrecognized => Err(failure(
                403,
                "device-hub/device-required",
                "Identify this browser before managing another device.",
            )),
            DeviceLogout::NotFound => Ok(json!({"status":"rejected","reason":"not-found"})),
            DeviceLogout::Revoked { .. } => {
                let (_, logins) = snapshot(auth, peer)?;
                self.state.lock().unwrap().web.sync(&logins);
                Ok(
                    json!({"status":"completed","deviceId":device,"issuers":[{"issuer":WEB_ISSUER,"state":"revoked"}]}),
                )
            }
        }
    }
}

fn snapshot(auth: &Auth, peer: &Peer) -> Result<(BrowserLogin, Vec<BrowserLogin>), Error> {
    if peer.kind() != Kind::Browser || !peer.active() {
        return Err(unauthorized());
    }
    let current = auth.bind_browser(peer).map_err(storage_error)?;
    let logins = auth.browser_logins(peer).map_err(storage_error)?;
    if !peer.active() {
        return Err(unauthorized());
    }
    Ok((current, logins))
}

fn storage_error(error: io::Error) -> Error {
    if error.kind() == io::ErrorKind::PermissionDenied {
        unauthorized()
    } else {
        failure(
            500,
            "device-hub/issuer-unavailable",
            "The browser credential directory is unavailable.",
        )
    }
}

fn device_error(error: DeviceError) -> Error {
    match error {
        DeviceError::Unauthorized => unauthorized(),
        DeviceError::Invalid => invalid_profile(),
        DeviceError::Conflict => failure(
            409,
            "device-hub/recognition-conflict",
            "This login already identifies another device.",
        ),
        DeviceError::Storage(error) => storage_error(error),
    }
}

fn recognition_unavailable() -> Error {
    failure(
        409,
        "device-hub/recognition-unavailable",
        "This recognition source is unavailable.",
    )
}
fn report_unavailable() -> Error {
    failure(
        409,
        "device-hub/browser-report-unavailable",
        "Browser reports require active presence.",
    )
}
fn capacity() -> Error {
    failure(
        429,
        "device-hub/capacity",
        "The browser presence limit has been reached.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::{header, http::uri::Authority, HeaderMap};

    fn authority() -> Authority {
        "example.test:8443".parse().unwrap()
    }

    fn browser(auth: &Auth) -> (HeaderMap, Peer) {
        let cookie = auth
            .exchange(
                &authority(),
                &HeaderMap::new(),
                auth.launch_token(),
                Kind::Browser,
            )
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            cookie
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .parse()
                .unwrap(),
        );
        let peer = auth.authenticate(&authority(), &headers).unwrap();
        (headers, peer)
    }

    fn recognize(hub: &Hub, auth: &Auth, peer: &Peer, key: &str) {
        hub.report_recognition_web(auth, peer, &json!({"source":PROFILE_SOURCE,"evidence":key}))
            .unwrap();
    }

    #[test]
    fn actual_browser_presence_and_recognition_use_cookie_identity_without_a_bearer() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), true).unwrap();
        let (_, peer) = browser(&auth);
        let hub = Hub::default();
        assert_eq!(hub.bind_web(&auth, &peer).unwrap()["token"], Value::Null);
        let directory = hub.list_web(&auth, &peer, &[]).unwrap();
        assert_eq!(directory["currentDeviceId"], Value::Null);
        assert_eq!(directory["devices"][0]["states"][0]["status"], "preparing");
        assert_eq!(
            hub.report_browser_details_web(&auth, &peer, &json!({}))
                .unwrap_err()
                .code,
            "device-hub/browser-report-unavailable"
        );
        let first = hub.presence_web(&auth, &peer).unwrap();
        let second = hub.presence_web(&auth, &peer).unwrap();
        assert_eq!(first.frame["recognition"], PROFILE_SOURCE);
        hub.report_browser_details_web(&auth, &peer, &json!({"platform":"macOS","browserName":"Safari","browserVersion":"17.2","formFactor":"desktop"})).unwrap();
        let key = Uuid::new_v4().to_string();
        recognize(&hub, &auth, &peer, &key);
        let value = hub.list_web(&auth, &peer, &[]).unwrap();
        assert_eq!(value["currentDeviceId"], recognized_device_id(&key).0);
        assert_eq!(value["devices"][0]["secure"], true);
        assert_eq!(value["devices"][0]["browser"]["name"], "Safari");
        assert_eq!(value["devices"][0]["states"][0]["status"], "live");
        drop(first);
        assert_eq!(
            hub.list_web(&auth, &peer, &[]).unwrap()["devices"][0]["states"][0]["status"],
            "live"
        );
        drop(second);
        assert_eq!(
            hub.list_web(&auth, &peer, &[]).unwrap()["devices"][0]["states"][0]["status"],
            "disconnected"
        );
        auth.revoke(&peer).unwrap();
        assert_eq!(hub.list_web(&auth, &peer, &[]).unwrap_err().status, 401);
    }

    #[test]
    fn durable_offline_logins_group_after_restart_and_device_logout_revokes_every_cookie() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), true).unwrap();
        let (owner_cookie, owner) = browser(&auth);
        let (target_cookie, target) = browser(&auth);
        let (sibling_cookie, sibling) = browser(&auth);
        let hub = Hub::default();
        let owner_presence = hub.presence_web(&auth, &owner).unwrap();
        let target_presence = hub.presence_web(&auth, &target).unwrap();
        let sibling_presence = hub.presence_web(&auth, &sibling).unwrap();
        recognize(&hub, &auth, &owner, &Uuid::new_v4().to_string());
        let key = Uuid::new_v4().to_string();
        recognize(&hub, &auth, &target, &key);
        recognize(&hub, &auth, &sibling, &key);
        let target_device = recognized_device_id(&key).0;
        assert_eq!(
            hub.list_web(&auth, &owner, &[]).unwrap()["devices"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        drop((owner_presence, target_presence, sibling_presence));
        auth.stop();
        drop(auth);
        let reopened = Auth::open(profile.path(), true).unwrap();
        let owner = reopened.authenticate(&authority(), &owner_cookie).unwrap();
        let cold_hub = Hub::default();
        let cold = cold_hub.list_web(&reopened, &owner, &[]).unwrap();
        assert!(cold["currentDeviceId"].is_string());
        assert_eq!(cold["devices"].as_array().unwrap().len(), 2);
        assert!(cold["devices"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["states"][0]["status"] == "disconnected"));
        let outcome = cold_hub
            .request_logout_web(&reopened, &owner, &json!({"deviceId":target_device}))
            .unwrap();
        assert_eq!(outcome["status"], "completed");
        assert_eq!(outcome["issuers"][0]["issuer"], WEB_ISSUER);
        assert!(reopened
            .authenticate(&authority(), &target_cookie)
            .is_none());
        assert!(reopened
            .authenticate(&authority(), &sibling_cookie)
            .is_none());
        assert!(reopened.authenticate(&authority(), &owner_cookie).is_some());
        assert_eq!(
            cold_hub.list_web(&reopened, &owner, &[]).unwrap()["devices"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn presence_capacity_bounds_runtime_metadata_without_hiding_or_revoking_offline_grants() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), true).unwrap();
        let (_, first) = browser(&auth);
        let (_, second) = browser(&auth);
        let hub = Hub::new(Config {
            max_devices: 1,
            max_sessions: 1,
            ..Config::default()
        })
        .unwrap();
        let presence = hub.presence_web(&auth, &first).unwrap();
        assert_eq!(hub.presence_web(&auth, &second).err().unwrap().status, 429);
        assert_eq!(
            hub.list_web(&auth, &first, &[]).unwrap()["devices"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        drop(presence);
        let _second = hub.presence_web(&auth, &second).unwrap();
        assert_eq!(
            hub.list_web(&auth, &second, &[]).unwrap()["devices"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let state = hub.state.lock().unwrap();
        assert_eq!(state.web.sessions.len(), 1);
        assert_eq!(state.web.rows.len(), 1);
    }

    #[test]
    fn pending_projection_is_bounded_unique_and_follows_the_complete_authenticated_roster() {
        let profile = tempfile::tempdir().unwrap();
        let auth = Auth::open(profile.path(), true).unwrap();
        let (_, owner) = browser(&auth);
        let (_, first) = browser(&auth);
        let (_, second) = browser(&auth);
        let hub = Hub::new(Config {
            max_devices: 2,
            ..Config::default()
        })
        .unwrap();
        let baseline = hub.list_web(&auth, &owner, &[]).unwrap();
        let authenticated = baseline["devices"].as_array().unwrap();
        assert_eq!(authenticated.len(), 3);
        let phone = Uuid::new_v4().to_string();
        let browser = Uuid::new_v4().to_string();
        let overflow = Uuid::new_v4().to_string();
        let pending = [
            PendingDevice {
                id: authenticated[0]["id"].as_str().unwrap().to_owned(),
                platform: Some("android"),
                mobile: true,
            },
            PendingDevice {
                id: phone.clone(),
                platform: Some("ios"),
                mobile: true,
            },
            PendingDevice {
                id: phone.clone(),
                platform: Some("android"),
                mobile: false,
            },
            PendingDevice {
                id: browser.clone(),
                platform: None,
                mobile: false,
            },
            PendingDevice {
                id: overflow,
                platform: Some("linux"),
                mobile: false,
            },
        ];
        let combined = hub.list_web(&auth, &owner, &pending).unwrap();
        let rows = combined["devices"].as_array().unwrap();
        assert_eq!(&rows[..authenticated.len()], authenticated.as_slice());
        assert_eq!(combined["currentDeviceId"], baseline["currentDeviceId"]);
        assert_eq!(rows.len(), authenticated.len() + 2);
        assert_eq!(
            rows[3],
            json!({"id":phone,"kind":"phone","secure":true,"platform":"ios",
            "states":[{"source":"dsh/admission","status":"pending"}]})
        );
        assert_eq!(
            rows[4],
            json!({"id":browser,"kind":"browser","secure":true,
            "states":[{"source":"dsh/admission","status":"pending"}]})
        );
        assert!(first.active() && second.active());
    }
}
