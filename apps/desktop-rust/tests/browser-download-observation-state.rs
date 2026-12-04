//! Headless composition of the production connection permissions and observation projection.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

mod browser_pipe {
    #[derive(Clone)]
    pub(crate) struct Replies;
    impl Replies {
        pub(crate) fn send(&self, _: serde_json::Value) -> bool {
            true
        }
    }
}

mod downloads {
    use super::Cell;
    #[derive(Default)]
    pub(crate) struct Ui {
        pub(crate) cancellations: Cell<usize>,
    }
    impl Ui {
        pub(crate) fn cancel_agent_operations(&self, _: u32) {
            self.cancellations.set(self.cancellations.get() + 1);
        }
    }
}

#[path = "../src/browser_platform_download_observation.rs"]
mod download_observation;
#[path = "../src/browser_platform_download_permissions.rs"]
mod download_permissions;

mod control {
    use super::*;
    thread_local! {
        static CONNECTIONS: RefCell<HashMap<String, Weak<download_permissions::State>>> = RefCell::default();
    }
    pub(crate) fn register(state: &Rc<download_permissions::State>) {
        CONNECTIONS.with_borrow_mut(|connections| {
            connections.insert(state.id.clone(), Rc::downgrade(state));
        });
    }
    pub(crate) fn download_connection_current(state: &Rc<download_permissions::State>) -> bool {
        CONNECTIONS.with_borrow(|connections| {
            let owners = connections
                .values()
                .filter_map(Weak::upgrade)
                .collect::<Vec<_>>();
            owners
                .iter()
                .filter(|owner| owner.window == state.window && owner.session == state.session)
                .count()
                == 1
                && connections
                    .get(&state.id)
                    .and_then(Weak::upgrade)
                    .is_some_and(|owner| Rc::ptr_eq(&owner, state))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use download_observation::{footer, Outcome};
    use serde_json::json;

    fn connection(id: &str, session: &str) -> Rc<download_permissions::State> {
        let state = download_permissions::State::new(
            browser_pipe::Replies,
            id,
            "main",
            session,
            &json!({"controlEnabled":true,"downloadPolicy":"ask"}),
        );
        control::register(&state);
        state
    }

    #[test]
    fn real_owner_records_only_its_tab_and_document_without_sensitive_values() {
        let state = connection("tab-document-owner", "chat-tab-document");
        let ui = Rc::new(downloads::Ui::default());
        let owner = state.owner(7, &ui);
        let attempt = owner.begin_observation(7, 11);
        owner.finish_observation(7, attempt, Outcome::Denied);
        let message = state.observation(7, 11).unwrap();
        assert_eq!(
            footer(None, Some(message)),
            "BROWSER_POLICY_DENIED: Download was not approved. No file was published."
        );
        assert!(message.len() <= 128);
        assert_eq!(state.observation(8, 11), None);
        assert_eq!(state.observation(7, 12), None);
        assert_eq!(owner.begin_observation(8, 11), None);
    }

    #[test]
    fn revocation_keeps_cancellation_evidence_without_restoring_permission() {
        let state = connection("revoked-owner", "chat-revoked");
        let ui = Rc::new(downloads::Ui::default());
        let owner = state.owner(7, &ui);
        let revision = owner.revision();
        let attempt = owner.begin_observation(7, 11);
        state.configure(&json!({"controlEnabled":true,"downloadPolicy":"block"}));
        owner.finish_observation(7, attempt, Outcome::Cancelled);
        assert!(!owner.current(7, revision));
        assert!(state.observation(7, 11).unwrap().contains("cancelled"));
    }

    #[test]
    fn actual_approval_rejection_and_withdrawal_produce_distinct_evidence() {
        let state = connection("decision-owner", "chat-decision");
        let ui = Rc::new(downloads::Ui::default());
        let owner = state.owner(7, &ui);
        for (withdraw, choice) in [(false, "never"), (true, "once")] {
            let attempt = owner.begin_observation(7, 11);
            let revision = owner.revision();
            let callback_owner = owner.clone();
            owner.request(
                7,
                "http://127.0.0.1:1",
                "synthetic.txt",
                Box::new(move |approved| {
                    assert!(!approved);
                    callback_owner.finish_observation(
                        7,
                        attempt,
                        if callback_owner.revision() == revision {
                            Outcome::Denied
                        } else {
                            Outcome::Cancelled
                        },
                    );
                }),
            );
            if withdraw {
                state.cancel(Some(7));
            }
            state.respond(&json!({"id":if withdraw {2} else {1}, "choice":choice}));
            let message = state.observation(7, 11).unwrap();
            assert_eq!(message.contains("cancelled"), withdraw);
            assert_eq!(message.starts_with("BROWSER_POLICY_DENIED:"), !withdraw);
            assert!(!message.contains("synthetic"));
            assert!(!message.contains("127.0.0.1"));
        }
    }

    #[test]
    fn another_chat_and_a_replacement_connection_cannot_read_old_evidence() {
        let state = connection("private-owner", "private-chat");
        let ui = Rc::new(downloads::Ui::default());
        let owner = state.owner(7, &ui);
        let attempt = owner.begin_observation(7, 11);
        owner.finish_observation(7, attempt, Outcome::Denied);
        let other = connection("other-chat-owner", "other-chat");
        let _other_owner = other.owner(7, &ui);
        assert_eq!(other.observation(7, 11), None);
        let replacement = connection("private-owner", "private-chat");
        let _replacement_owner = replacement.owner(7, &ui);
        assert_eq!(replacement.observation(7, 11), None);
        assert_eq!(state.observation(7, 11), None);
    }

    #[test]
    fn ambiguous_connection_ownership_withholds_evidence() {
        let state = connection("ambiguous-first", "chat-ambiguous");
        let ui = Rc::new(downloads::Ui::default());
        let owner = state.owner(7, &ui);
        let attempt = owner.begin_observation(7, 11);
        owner.finish_observation(7, attempt, Outcome::Denied);
        let other = connection("ambiguous-second", "chat-ambiguous");
        let _other_owner = other.owner(7, &ui);
        assert_eq!(state.observation(7, 11), None);
        assert_eq!(other.observation(7, 11), None);
        assert_eq!(owner.begin_observation(7, 11), None);
    }

    #[test]
    fn tab_and_connection_closure_drop_or_withhold_the_notice() {
        let state = connection("closed-owner", "chat-closed");
        let ui = Rc::new(downloads::Ui::default());
        let owner = state.owner(7, &ui);
        let attempt = owner.begin_observation(7, 11);
        owner.finish_observation(7, attempt, Outcome::Cancelled);
        state.cancel_ui(&ui, Some(7), true);
        assert_eq!(state.observation(7, 11), None);
        let owner = state.owner(7, &ui);
        let attempt = owner.begin_observation(7, 11);
        owner.finish_observation(7, attempt, Outcome::Denied);
        state.close();
        assert_eq!(state.observation(7, 11), None);
    }
}
