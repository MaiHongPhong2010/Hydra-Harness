//! Absolute foreground deadlines held by the lifetime of each attached answer stream.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{watch, Notify};
use uuid::Uuid;

pub(super) struct TimedWait {
    deadline: tokio::time::Instant,
    state: Mutex<State>,
    changed: Notify,
    closed: watch::Sender<bool>,
}

#[derive(Default)]
struct State {
    claims: HashSet<Uuid>,
    closed: bool,
    timed_out: bool,
}

pub(crate) struct TimedQuestionClaim {
    pub remaining_ms: u64,
    wait: Arc<TimedWait>,
    id: Uuid,
    closed: watch::Receiver<bool>,
}

impl TimedQuestionClaim {
    pub async fn closed(&mut self) {
        let _ = self.closed.wait_for(|closed| *closed).await;
    }
}

impl Drop for TimedQuestionClaim {
    fn drop(&mut self) {
        self.wait.state.lock().unwrap().claims.remove(&self.id);
        self.wait.changed.notify_waiters();
    }
}

impl TimedWait {
    pub(super) fn new(timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            deadline: tokio::time::Instant::now() + timeout,
            state: Mutex::default(),
            changed: Notify::new(),
            closed: watch::channel(false).0,
        })
    }

    pub(super) fn attach(self: &Arc<Self>) -> Option<TimedQuestionClaim> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return None;
        }
        let now = tokio::time::Instant::now();
        if state.claims.is_empty() && now >= self.deadline {
            state.closed = true;
            state.timed_out = true;
            drop(state);
            self.signal_closed();
            return None;
        }
        let id = Uuid::new_v4();
        state.claims.insert(id);
        let claim = TimedQuestionClaim {
            remaining_ms: self.deadline.saturating_duration_since(now).as_millis() as u64,
            wait: Arc::clone(self),
            id,
            closed: self.closed.subscribe(),
        };
        drop(state);
        self.changed.notify_waiters();
        Some(claim)
    }

    pub(super) fn timed_out(&self) -> bool {
        self.state.lock().unwrap().timed_out
    }

    pub(super) fn close(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return !state.timed_out;
        }
        state.closed = true;
        state.claims.clear();
        drop(state);
        self.signal_closed();
        true
    }

    pub(super) fn continue_now(&self) {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return;
        }
        state.timed_out = true;
        state.closed = true;
        state.claims.clear();
        drop(state);
        self.signal_closed();
    }

    fn signal_closed(&self) {
        self.closed.send_replace(true);
        self.changed.notify_waiters();
    }

    pub(super) async fn expired(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let (closed, timed_out, held) = {
                let state = self.state.lock().unwrap();
                (state.closed, state.timed_out, !state.claims.is_empty())
            };
            if timed_out {
                return;
            }
            if closed {
                std::future::pending::<()>().await;
                return;
            }
            if held {
                changed.await;
                continue;
            }
            tokio::select! {
                _=&mut changed=>{},
                _=tokio::time::sleep_until(self.deadline)=>{
                    let mut state=self.state.lock().unwrap();
                    if !state.closed&&state.claims.is_empty()&&tokio::time::Instant::now()>=self.deadline {
                        state.closed=true;state.timed_out=true;drop(state);self.signal_closed();return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn attached_streams_hold_absolute_deadline_and_last_drop_releases_it() {
        let wait = TimedWait::new(Duration::from_millis(15));
        let first = wait.attach().unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(2), wait.expired())
                .await
                .is_err()
        );
        let second = wait.attach().unwrap();
        assert_eq!(second.remaining_ms, 0);
        drop(first);
        assert!(
            tokio::time::timeout(Duration::from_millis(2), wait.expired())
                .await
                .is_err()
        );
        drop(second);
        tokio::time::timeout(Duration::from_secs(1), wait.expired())
            .await
            .unwrap();
        assert!(wait.timed_out());
        assert!(wait.attach().is_none());
    }

    #[tokio::test]
    async fn completed_wait_closes_all_claims_without_becoming_a_timeout() {
        let wait = TimedWait::new(Duration::from_secs(120));
        let mut claim = wait.attach().unwrap();
        wait.close();
        tokio::time::timeout(Duration::from_secs(1), claim.closed())
            .await
            .unwrap();
        assert!(!wait.timed_out());
        assert!(wait.attach().is_none());
        wait.continue_now();
        assert!(!wait.timed_out());
    }

    #[tokio::test]
    async fn unattended_and_explicit_continuation_share_first_settlement() {
        let expired = TimedWait::new(Duration::ZERO);
        assert!(expired.attach().is_none());
        expired.expired().await;
        assert!(expired.timed_out());
        let wait = TimedWait::new(Duration::from_secs(120));
        let mut claim = wait.attach().unwrap();
        wait.continue_now();
        claim.closed().await;
        wait.expired().await;
        assert!(wait.timed_out());
    }

    #[test]
    fn deadline_and_owned_claim_futures_are_send() {
        fn assert_send<T: Send>(_: T) {}
        let wait = TimedWait::new(Duration::from_secs(120));
        assert_send(wait.expired());
        let mut claim = wait.attach().unwrap();
        assert_send(claim.closed());
        assert_send(claim);
    }
}
