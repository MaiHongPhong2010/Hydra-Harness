//! One-use, expiring HTTPS invitations owned by one native Host.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hyper::Uri;
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::Serialize;
use std::{
    io,
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_QR_URL_BYTES: usize = 2331;
const DIGEST_COMPARISON_KEY: &[u8] = b"hydra-native-remote-ticket-digest";

/// A newly created invitation whose credential is returned only in its URL.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ticket {
    pub id: String,
    pub url: String,
    pub lifetime_ms: u64,
}

/// State of the requested invitation in the Host's single invitation slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Pending,
    Used,
    Expired,
    Cancelled,
    Replaced,
}

struct Invitation {
    id: String,
    digest: Option<[u8; 32]>,
    expires: Instant,
    state: State,
}

impl Invitation {
    fn expire(&mut self, now: Instant) {
        if self.state == State::Pending && now >= self.expires {
            self.digest = None;
            self.state = State::Expired;
        }
    }
}

/// A fixed-lifetime invitation slot shared by every client of one Host.
pub(super) struct Tickets {
    lifetime: Duration,
    current: Mutex<Option<Invitation>>,
}

impl Tickets {
    /// Configure the lifetime used for each new invitation without extending pending ones.
    pub fn new(lifetime: Duration) -> Self {
        Self {
            lifetime,
            current: Mutex::new(None),
        }
    }

    /// Replace the current invitation with a new one for the advertised HTTPS origin.
    pub fn create(&self, origin: &str) -> io::Result<Ticket> {
        let uri: Uri = origin.parse().map_err(|_| invalid())?;
        if uri.scheme_str() != Some("https")
            || uri.authority().is_none_or(|authority| {
                authority.host().is_empty()
                    || authority.as_str().contains('@')
                    || authority.port().is_some_and(|port| port.as_u16() == 0)
            })
            || uri
                .path_and_query()
                .is_some_and(|path| !matches!(path.path(), "" | "/") || path.query().is_some())
            || origin.contains('#')
        {
            return Err(invalid());
        }
        let lifetime_ms = self
            .lifetime
            .as_millis()
            .try_into()
            .map_err(|_| invalid())?;
        let mut random = [0; 32];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| invalid())?;
        let token = URL_SAFE_NO_PAD.encode(random);
        let url = format!("{}/?login=qr#{token}", origin.trim_end_matches('/'));
        if url.len() > MAX_QR_URL_BYTES {
            return Err(invalid());
        }
        let credential = credential_digest(&token).expect("generated credential is canonical");
        let id = uuid::Uuid::new_v4().to_string();
        let mut current = self.current.lock().unwrap();
        let expires = Instant::now()
            .checked_add(self.lifetime)
            .ok_or_else(invalid)?;
        *current = Some(Invitation {
            id: id.clone(),
            digest: Some(credential),
            expires,
            state: State::Pending,
        });
        Ok(Ticket {
            id,
            url,
            lifetime_ms,
        })
    }

    /// Observe the current state, reporting a replaced slot for every other ID.
    pub fn state(&self, id: &str) -> State {
        let mut current = self.current.lock().unwrap();
        let Some(invitation) = current.as_mut().filter(|invitation| invitation.id == id) else {
            return State::Replaced;
        };
        invitation.expire(Instant::now());
        invitation.state
    }

    /// Cancel the matching pending invitation without affecting a replacement.
    pub fn cancel(&self, id: &str) {
        let mut current = self.current.lock().unwrap();
        let Some(invitation) = current.as_mut().filter(|invitation| invitation.id == id) else {
            return;
        };
        invitation.expire(Instant::now());
        if invitation.state == State::Pending {
            invitation.digest = None;
            invitation.state = State::Cancelled;
        }
    }

    /// Atomically consume a matching canonical credential while its invitation is pending.
    pub fn consume(&self, token: &str) -> bool {
        let Some(candidate) = credential_digest(token) else {
            return false;
        };
        let mut current = self.current.lock().unwrap();
        let Some(invitation) = current.as_mut() else {
            return false;
        };
        invitation.expire(Instant::now());
        let Some(expected) = invitation.digest else {
            return false;
        };
        let key = hmac::Key::new(hmac::HMAC_SHA256, DIGEST_COMPARISON_KEY);
        let expected = hmac::sign(&key, &expected);
        if hmac::verify(&key, &candidate, expected.as_ref()).is_err() {
            return false;
        }
        invitation.digest = None;
        invitation.state = State::Used;
        true
    }
}

fn credential_digest(token: &str) -> Option<[u8; 32]> {
    if token.len() != 43 {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(token).ok()?;
    if decoded.len() != 32 || URL_SAFE_NO_PAD.encode(&decoded) != token {
        return None;
    }
    digest::digest(&digest::SHA256, token.as_bytes())
        .as_ref()
        .try_into()
        .ok()
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid remote invitation configuration",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn token(ticket: &Ticket) -> &str {
        ticket.url.split_once('#').unwrap().1
    }

    #[test]
    fn replacement_and_stale_cancellation_preserve_one_current_invitation() {
        let tickets = Tickets::new(Duration::from_secs(120));
        let first = tickets.create("https://example.test:8443").unwrap();
        assert_eq!(first.lifetime_ms, 120_000);
        assert!(first
            .url
            .starts_with("https://example.test:8443/?login=qr#"));
        assert_eq!(tickets.state(&first.id), State::Pending);
        let second = tickets.create("https://example.test:8443/").unwrap();
        assert_ne!(first.id, second.id);
        tickets.cancel(&first.id);
        assert_eq!(tickets.state(&first.id), State::Replaced);
        assert_eq!(tickets.state("unknown"), State::Replaced);
        assert!(!tickets.consume(token(&first)));
        assert!(tickets.consume(token(&second)));
        assert_eq!(tickets.state(&second.id), State::Used);
        assert!(!tickets.consume(token(&second)));
        tickets.cancel(&second.id);
        assert_eq!(tickets.state(&second.id), State::Used);
        let third = tickets.create("https://example.test:8443").unwrap();
        assert_eq!(tickets.state(&second.id), State::Replaced);
        tickets.cancel(&third.id);
        assert_eq!(tickets.state(&third.id), State::Cancelled);
        assert!(!tickets.consume(token(&third)));
    }

    #[test]
    fn expiration_is_fixed_and_never_exposes_the_credential_in_status() {
        let tickets = Tickets::new(Duration::from_secs(120));
        let ticket = tickets.create("https://example.test").unwrap();
        let expires = tickets.current.lock().unwrap().as_ref().unwrap().expires;
        assert_eq!(tickets.state(&ticket.id), State::Pending);
        assert_eq!(
            tickets.current.lock().unwrap().as_ref().unwrap().expires,
            expires
        );
        tickets.current.lock().unwrap().as_mut().unwrap().expires = Instant::now();
        assert_eq!(tickets.state(&ticket.id), State::Expired);
        assert!(!tickets.consume(token(&ticket)));
        let status = serde_json::to_string(&tickets.state(&ticket.id)).unwrap();
        assert_eq!(status, "\"expired\"");
        assert!(!status.contains(token(&ticket)));
        assert!(tickets
            .current
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .digest
            .is_none());
    }

    #[test]
    fn concurrent_consumers_accept_exactly_one_and_reject_noncanonical_tokens() {
        let tickets = Arc::new(Tickets::new(Duration::from_secs(120)));
        let ticket = tickets.create("https://example.test").unwrap();
        for invalid in [
            "",
            "not-a-ticket",
            &format!("{}=", token(&ticket)),
            &"a".repeat(43),
        ] {
            assert!(!tickets.consume(invalid));
        }
        let barrier = Arc::new(Barrier::new(9));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let tickets = Arc::clone(&tickets);
                let barrier = Arc::clone(&barrier);
                let token = token(&ticket).to_owned();
                std::thread::spawn(move || {
                    barrier.wait();
                    tickets.consume(&token)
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
        assert_eq!(tickets.state(&ticket.id), State::Used);
    }

    #[test]
    fn invalid_origins_and_oversized_qr_urls_preserve_the_existing_slot() {
        let tickets = Tickets::new(Duration::from_secs(120));
        let ticket = tickets.create("https://example.test").unwrap();
        for origin in [
            "http://example.test",
            "https://example.test/path",
            "https://example.test/?x=1",
            "https://example.test/#fragment",
            "https://user@example.test",
            "https://example.test:0",
        ] {
            assert!(tickets.create(origin).is_err(), "{origin}");
        }
        let oversized = format!("https://{}.test", "x".repeat(MAX_QR_URL_BYTES));
        assert!(tickets.create(&oversized).is_err());
        assert_eq!(tickets.state(&ticket.id), State::Pending);
        assert!(tickets.consume(token(&ticket)));
    }
}
