//! Headless execution of the native in-flight module with plain signal storage.
use std::cell::Cell;

#[derive(Default)]
struct Dialog {
    pending: Cell<bool>,
    cancellations: Cell<usize>,
}
impl Dialog {
    fn cancel(&self) {
        self.pending.set(false);
        self.cancellations.set(self.cancellations.get() + 1);
    }
}
#[derive(Default)]
struct Signals {
    paused: Cell<bool>,
    document: Cell<u32>,
    dialog: Dialog,
    console_clears: Cell<usize>,
}
impl Signals {
    fn clear_agent_console(&self) {
        self.console_clears.set(self.console_clears.get() + 1);
    }
}
enum Request {
    AgentPaused { tab: u32, paused: bool },
    BindSession { session: Option<String> },
    Close { tab: u32 },
    State,
}
#[path = "../src/browser_connection_cleanup.rs"]
mod cleanup;
#[path = "../src/browser_platform_inflight.rs"]
mod inflight;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn native_menu_guard_preserves_personal_and_taken_over_pages() {
        let signals = signals();
        assert!(!inflight::blocks_native_menu(&signals, false));
        assert!(inflight::blocks_native_menu(&signals, true));
        signals.paused.set(true);
        assert!(!inflight::blocks_native_menu(&signals, false));
        assert!(!inflight::blocks_native_menu(&signals, true));
    }

    #[test]
    fn takeover_keeps_late_agent_context_menu_callbacks_blocked_until_the_call_finishes() {
        let lease = inflight::WindowLease::new("native-menu-takeover").unwrap();
        let signals = signals();
        inflight::bind("native-menu-takeover", "chat", "pipe", 1, 7, signals.clone()).unwrap();
        assert!(inflight::blocks_native_menu(&signals, true));
        assert!(!inflight::blocks_native_menu(&signals, false));
        inflight::intercept_ui("native-menu-takeover", &Request::AgentPaused { tab: 7, paused: true });
        assert!(signals.paused.get());
        assert!(inflight::check(&signals).is_err());
        assert!(inflight::blocks_native_menu(&signals, true));
        assert!(!inflight::blocks_native_menu(&signals, false));
        drop(lease);
        assert!(!inflight::blocks_native_menu(&signals, true));
    }

    #[test]
    fn queued_popup_authority_stays_revoked_after_control_returns_and_a_new_call_binds() {
        for change in ["takeover", "cancel", "disconnect", "conversation", "close"] {
            let window = format!("queued-popup-{change}");
            let signals = signals();
            let lease = inflight::WindowLease::new(&window).unwrap();
            inflight::bind(&window, "chat", "pipe", 1, 7, signals.clone()).unwrap();
            let queued = inflight::guard(&signals).unwrap();
            assert!(queued.check().is_ok());
            match change {
                "takeover" => inflight::intercept_ui(&window, &Request::AgentPaused { tab: 7, paused: true }),
                "cancel" => inflight::cancel(&window, "chat", "pipe", Some(1)),
                "disconnect" => inflight::disconnect(&window, "chat", "pipe"),
                "conversation" => inflight::intercept_ui(&window, &Request::BindSession { session: Some("other".into()) }),
                "close" => inflight::intercept_ui(&window, &Request::Close { tab: 7 }),
                _ => unreachable!(),
            }
            let refusal = queued.check().unwrap_err();
            signals.paused.set(true);
            assert!(inflight::blocks_native_menu(&signals, true));
            signals.paused.set(false);
            assert_eq!(queued.check().unwrap_err(), refusal);
            drop(lease);

            let next = inflight::WindowLease::new(&window).unwrap();
            inflight::bind(&window, "chat", "replacement", 2, 7, signals.clone()).unwrap();
            let current = inflight::guard(&signals).unwrap();
            assert!(current.check().is_ok());
            assert_eq!(queued.check().unwrap_err(), refusal);
            inflight::cancel(&window, "chat", "pipe", Some(1));
            inflight::disconnect(&window, "chat", "pipe");
            assert!(current.check().is_ok());
            assert_eq!(queued.check().unwrap_err(), refusal);
            drop(next);
        }
    }

    #[test]
    fn old_disconnect_during_another_call_preserves_replacement_session_state() {
        let lease = inflight::WindowLease::new("shared-owner").unwrap();
        let signals = signals();
        inflight::bind("shared-owner", "chat", "replacement", 2, 7, signals.clone()).unwrap();
        let owners = Rc::new(RefCell::new(std::collections::HashMap::from([
            ("old", ("shared-owner", "chat")),
            ("replacement", ("shared-owner", "chat")),
        ])));
        let tabs = Rc::new(RefCell::new(vec![7, 8]));
        let selected = Rc::new(Cell::new(Some(7)));
        let profile = Rc::new(Cell::new(true));
        owners.borrow_mut().remove("old");
        inflight::disconnect("shared-owner", "chat", "old");
        assert!(inflight::check(&signals).is_ok());
        let registry = owners.clone();
        let pages = tabs.clone();
        let selection = selected.clone();
        let saved_profile = profile.clone();
        assert!(
            inflight::defer(
                "shared-owner",
                Box::new(move || {
                    cleanup::remove_if_unowned(
                        "shared-owner",
                        "chat",
                        |window, session| {
                            registry
                                .borrow()
                                .values()
                                .any(|owner| *owner == (window, session))
                        },
                        || {
                            pages.borrow_mut().clear();
                            selection.set(None);
                            saved_profile.set(false);
                        },
                    );
                })
            )
            .is_ok()
        );
        drop(lease);
        assert_eq!(*tabs.borrow(), [7, 8]);
        assert_eq!(selected.get(), Some(7));
        assert!(profile.get());
        owners.borrow_mut().remove("replacement");
        assert_eq!(
            cleanup::remove_if_unowned(
                "shared-owner",
                "chat",
                |window, session| owners
                    .borrow()
                    .values()
                    .any(|owner| *owner == (window, session)),
                || {
                    tabs.borrow_mut().clear();
                    selected.set(None);
                    profile.set(false);
                }
            ),
            Some(())
        );
        assert!(tabs.borrow().is_empty());
        assert_eq!(selected.get(), None);
        assert!(!profile.get());
    }

    fn signals() -> Rc<Signals> {
        let signals = Rc::new(Signals::default());
        signals.document.set(3);
        signals
    }

    #[test]
    fn nested_takeover_revokes_the_action_before_deferred_ui_ack_and_preserves_new_user_dialogs() {
        let lease = inflight::WindowLease::new("nested-takeover").unwrap();
        let signals = signals();
        inflight::bind("nested-takeover", "chat", "pipe", 1, 7, signals.clone()).unwrap();
        let guard = inflight::guard(&signals).unwrap();
        let error = Rc::new(RefCell::new(None));
        let received = error.clone();
        inflight::wake_on_revoke(
            &signals,
            Some(Box::new(move |value| *received.borrow_mut() = Some(value))),
        );
        inflight::intercept_ui(
            "nested-takeover",
            &Request::AgentPaused {
                tab: 8,
                paused: true,
            },
        );
        assert!(guard.check().is_ok());
        inflight::intercept_ui(
            "nested-takeover",
            &Request::AgentPaused {
                tab: 7,
                paused: true,
            },
        );
        assert!(signals.paused.get());
        assert_eq!(signals.console_clears.get(), 1);
        assert!(error.borrow().as_ref().unwrap().contains("took over"));
        assert!(guard.check().is_err());
        assert_eq!(signals.dialog.cancellations.get(), 1);
        signals.dialog.pending.set(true);
        inflight::cancel("nested-takeover", "chat", "pipe", Some(1));
        inflight::intercept_ui(
            "nested-takeover",
            &Request::AgentPaused {
                tab: 7,
                paused: true,
            },
        );
        assert!(signals.dialog.pending.get());
        assert_eq!(signals.dialog.cancellations.get(), 1);
        assert_eq!(signals.console_clears.get(), 1);
        let restored = Rc::new(Cell::new(false));
        let snapshot = restored.clone();
        let acknowledged = Rc::new(Cell::new(false));
        let response = acknowledged.clone();
        assert!(
            inflight::defer(
                "nested-takeover",
                Box::new(move || {
                    assert!(snapshot.get());
                    response.set(true);
                })
            )
            .is_ok()
        );
        assert!(!acknowledged.get());
        restored.set(true);
        drop(lease);
        assert!(acknowledged.get());
        assert!(guard.check().is_err());
    }

    #[test]
    fn host_cancel_checks_connection_and_call_and_a_late_cancel_cannot_touch_the_next_operation() {
        let signals = signals();
        let lease = inflight::WindowLease::new("host-cancel").unwrap();
        inflight::bind("host-cancel", "chat", "pipe", 1, 7, signals.clone()).unwrap();
        inflight::cancel("host-cancel", "other-chat", "pipe", Some(1));
        inflight::cancel("host-cancel", "chat", "other-pipe", Some(1));
        inflight::cancel("host-cancel", "chat", "pipe", Some(2));
        assert!(inflight::check(&signals).is_ok());
        inflight::cancel("host-cancel", "chat", "pipe", Some(1));
        assert!(inflight::check(&signals).unwrap_err().contains("cancelled"));
        drop(lease);
        let lease = inflight::WindowLease::new("host-cancel").unwrap();
        inflight::bind("host-cancel", "chat", "pipe", 2, 7, signals.clone()).unwrap();
        inflight::cancel("host-cancel", "chat", "pipe", Some(1));
        assert!(inflight::check_window("host-cancel").is_ok());
        let guard = inflight::guard(&signals).unwrap();
        drop(lease);
        assert!(guard.check().unwrap_err().contains("no longer running"));
        assert!(inflight::check(&signals).is_err());
    }

    #[test]
    fn session_changes_popout_closure_and_disconnect_stay_with_their_window_and_owner() {
        let main = inflight::WindowLease::new("session-main").unwrap();
        let popout = inflight::WindowLease::new("session-popout").unwrap();
        let first = signals();
        let second = signals();
        inflight::bind("session-main", "chat", "one", 1, 7, first.clone()).unwrap();
        inflight::bind("session-popout", "chat", "two", 2, 8, second.clone()).unwrap();
        inflight::intercept_ui(
            "session-main",
            &Request::BindSession {
                session: Some("other".into()),
            },
        );
        assert!(inflight::check(&first).is_err());
        assert!(inflight::check(&second).is_ok());
        inflight::disconnect("session-popout", "chat", "wrong");
        assert!(inflight::check(&second).is_ok());
        inflight::close_window("session-popout");
        assert!(inflight::check(&second).unwrap_err().contains("closed"));
        drop(popout);
        drop(main);
        let lease = inflight::WindowLease::new("disconnect").unwrap();
        let signals = signals();
        inflight::bind("disconnect", "chat", "pipe", 3, 9, signals.clone()).unwrap();
        inflight::disconnect("disconnect", "chat", "pipe");
        assert!(
            inflight::check(&signals)
                .unwrap_err()
                .contains("connection has closed")
        );
        drop(lease);
    }

    #[test]
    fn changed_documents_and_exact_tab_close_reject_further_steps() {
        let lease = inflight::WindowLease::new("document").unwrap();
        let signals = signals();
        inflight::bind("document", "chat", "pipe", 1, 7, signals.clone()).unwrap();
        inflight::intercept_ui("document", &Request::State);
        inflight::intercept_ui("document", &Request::Close { tab: 8 });
        assert!(inflight::check(&signals).is_ok());
        signals.document.set(4);
        assert!(
            inflight::check(&signals)
                .unwrap_err()
                .contains("document changed")
        );
        assert!(inflight::check_window("document").is_ok());
        signals.document.set(3);
        inflight::intercept_ui("document", &Request::Close { tab: 7 });
        assert!(inflight::check(&signals).unwrap_err().contains("closed"));
        drop(lease);
    }

    #[test]
    fn busy_creation_queues_ui_without_registering_idle_tab_signals() {
        let lease = inflight::WindowLease::new("creation").unwrap();
        let ran = Rc::new(Cell::new(false));
        let after = ran.clone();
        assert!(inflight::defer("creation", Box::new(move || after.set(true))).is_ok());
        assert!(!ran.get());
        drop(lease);
        assert!(ran.get());
        assert!(inflight::defer("creation", Box::new(|| {})).is_err());
    }
}
