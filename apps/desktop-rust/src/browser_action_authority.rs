//! Revocation belongs to one running Browser call, independently of tab storage.
use std::{cell::Cell, collections::HashMap, rc::Rc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub window: String,
    pub session: String,
    pub connection: String,
    pub call: u64,
    pub tab: u32,
    pub document: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Revoked {
    Cancelled,
    Takeover,
    SessionChanged,
    TabClosed,
    WindowClosed,
    Disconnected,
    Finished,
}

pub(super) enum Intervention<'a> {
    Takeover(u32),
    Session(Option<&'a str>),
    CloseTab(u32),
    Other,
}

pub(super) struct Authority {
    pub identity: Identity,
    revoked: Cell<Option<Revoked>>,
}

impl Authority {
    pub fn new(identity: Identity) -> Self {
        Self {
            identity,
            revoked: Cell::new(None),
        }
    }
    pub fn reason(&self) -> Option<Revoked> {
        self.revoked.get()
    }
    pub fn revoke(&self, reason: Revoked) {
        if self.revoked.get().is_none() {
            self.revoked.set(Some(reason));
        }
    }
    pub fn matches_cancel(&self, window: &str, session: &str, connection: &str, call: u64) -> bool {
        let target = &self.identity;
        target.window == window
            && target.session == session
            && target.connection == connection
            && target.call == call
    }
    pub fn intervention(&self, intervention: Intervention<'_>) -> Option<Revoked> {
        match intervention {
            Intervention::Takeover(tab) if tab == self.identity.tab => Some(Revoked::Takeover),
            Intervention::Session(session) if session != Some(self.identity.session.as_str()) => {
                Some(Revoked::SessionChanged)
            }
            Intervention::CloseTab(tab) if tab == self.identity.tab => Some(Revoked::TabClosed),
            _ => None,
        }
    }
}

pub(super) struct Running<T> {
    pub authority: Rc<Authority>,
    pub data: T,
}

struct Window<T> {
    running: Option<Running<T>>,
    after: Vec<Box<dyn FnOnce()>>,
}
pub(super) struct Registry<T>(HashMap<String, Window<T>>);
impl<T> Default for Registry<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T> Registry<T> {
    pub fn begin(&mut self, window: &str) -> Result<(), &'static str> {
        if self.0.contains_key(window) {
            return Err("Browser window is busy");
        }
        self.0.insert(
            window.into(),
            Window {
                running: None,
                after: Vec::new(),
            },
        );
        Ok(())
    }
    pub fn bind(&mut self, identity: Identity, data: T) -> Result<Rc<Authority>, &'static str> {
        let Some(window) = self.0.get_mut(&identity.window) else {
            return Err("Browser window scope has closed");
        };
        if window.running.is_some() {
            return Err("Browser action is already running in this window");
        }
        let authority = Rc::new(Authority::new(identity));
        window.running = Some(Running {
            authority: authority.clone(),
            data,
        });
        Ok(authority)
    }
    pub fn get(&self, window: &str) -> Option<&Running<T>> {
        self.0
            .get(window)
            .and_then(|window| window.running.as_ref())
    }
    pub fn values(&self) -> impl Iterator<Item = &Running<T>> {
        self.0.values().filter_map(|window| window.running.as_ref())
    }
    pub fn defer(
        &mut self,
        window: &str,
        action: Box<dyn FnOnce()>,
    ) -> Result<(), Box<dyn FnOnce()>> {
        let Some(running) = self.0.get_mut(window) else {
            return Err(action);
        };
        running.after.push(action);
        Ok(())
    }
    pub fn finish(&mut self, window: &str) -> Vec<Box<dyn FnOnce()>> {
        self.0.remove(window).map_or(Vec::new(), |window| {
            if let Some(running) = window.running {
                running.authority.revoke(Revoked::Finished);
            }
            window.after
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        Identity {
            window: "main".into(),
            session: "chat-one".into(),
            connection: "pipe-one".into(),
            call: 7,
            tab: 3,
            document: 2,
        }
    }
    #[test]
    fn cancellation_requires_the_current_window_session_connection_and_call() {
        let authority = Authority::new(identity());
        assert!(authority.matches_cancel("main", "chat-one", "pipe-one", 7));
        for input in [
            ("popout", "chat-one", "pipe-one", 7),
            ("main", "chat-two", "pipe-one", 7),
            ("main", "chat-one", "pipe-two", 7),
            ("main", "chat-one", "pipe-one", 8),
        ] {
            assert!(!authority.matches_cancel(input.0, input.1, input.2, input.3));
        }
        authority.revoke(Revoked::Takeover);
        authority.revoke(Revoked::Cancelled);
        assert_eq!(authority.reason(), Some(Revoked::Takeover));
    }
    #[test]
    fn manual_changes_revoke_only_the_owned_tab_or_a_changed_conversation() {
        let authority = Authority::new(identity());
        assert_eq!(
            authority.intervention(Intervention::Takeover(3)),
            Some(Revoked::Takeover)
        );
        assert_eq!(authority.intervention(Intervention::Takeover(4)), None);
        assert_eq!(authority.intervention(Intervention::CloseTab(4)), None);
        assert_eq!(
            authority.intervention(Intervention::CloseTab(3)),
            Some(Revoked::TabClosed)
        );
        assert_eq!(
            authority.intervention(Intervention::Session(Some("chat-one"))),
            None
        );
        assert_eq!(
            authority.intervention(Intervention::Session(Some("chat-two"))),
            Some(Revoked::SessionChanged)
        );
        assert_eq!(
            authority.intervention(Intervention::Session(None)),
            Some(Revoked::SessionChanged)
        );
        assert_eq!(authority.intervention(Intervention::Other), None);
        for reason in [Revoked::WindowClosed, Revoked::Disconnected] {
            let scope = Authority::new(identity());
            scope.revoke(reason);
            assert_eq!(scope.reason(), Some(reason));
        }
    }
    #[test]
    fn one_record_per_running_window_drains_after_restoration_and_does_not_revoke_new_calls() {
        let mut registry = Registry::default();
        registry.begin("main").unwrap();
        assert!(registry.get("main").is_none());
        assert!(
            registry
                .bind(
                    Identity {
                        window: "unowned".into(),
                        ..identity()
                    },
                    ()
                )
                .is_err()
        );
        let first = registry.bind(identity(), ()).unwrap();
        assert!(registry.bind(identity(), ()).is_err());
        let completed = Rc::new(Cell::new(false));
        let observed = completed.clone();
        assert!(
            registry
                .defer("main", Box::new(move || observed.set(true)))
                .is_ok()
        );
        assert!(!completed.get());
        first.revoke(Revoked::Cancelled);
        let finished = registry.finish("main");
        assert!(registry.get("main").is_none());
        for action in finished {
            action();
        }
        assert!(completed.get());
        registry.begin("main").unwrap();
        let second = registry
            .bind(
                Identity {
                    call: 8,
                    ..identity()
                },
                (),
            )
            .unwrap();
        assert_eq!(second.reason(), None);
        assert_eq!(first.reason(), Some(Revoked::Cancelled));
        assert!(registry.defer("unknown", Box::new(|| {})).is_err());
        assert_eq!(registry.values().count(), 1);
    }
}
