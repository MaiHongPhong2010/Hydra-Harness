//! Session tabs outlive one transport while another connection still owns them.

/// Query the live registry at cleanup time; release its borrow before page teardown.
pub(super) fn remove_if_unowned<T>(
    window: &str,
    session: &str,
    connected: impl FnOnce(&str, &str) -> bool,
    remove: impl FnOnce() -> T,
) -> Option<T> {
    if connected(window, session) {
        None
    } else {
        Some(remove())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
    };

    #[test]
    fn live_same_window_and_session_owner_retains_tabs_until_its_last_connection_closes() {
        let owners = RefCell::new(HashMap::from([("replacement", ("main", "chat"))]));
        let removed = Cell::new(0);
        let cleanup = || {
            remove_if_unowned(
                "main",
                "chat",
                |window, session| {
                    owners
                        .borrow()
                        .values()
                        .any(|owner| *owner == (window, session))
                },
                || removed.set(removed.get() + 1),
            )
        };
        assert_eq!(cleanup(), None);
        assert_eq!(removed.get(), 0);
        owners.borrow_mut().remove("replacement");
        assert_eq!(cleanup(), Some(()));
        assert_eq!(removed.get(), 1);
    }

    #[test]
    fn other_windows_and_sessions_do_not_keep_an_unowned_session_alive() {
        for owner in [("popout", "chat"), ("main", "other-chat")] {
            let removed = Cell::new(false);
            assert_eq!(
                remove_if_unowned(
                    "main",
                    "chat",
                    |window, session| owner == (window, session),
                    || removed.set(true)
                ),
                Some(())
            );
            assert!(removed.get());
        }
    }

    #[test]
    fn deferred_cleanup_reads_replacement_ownership_when_it_executes() {
        let owners = RefCell::new(HashMap::<&str, (&str, &str)>::new());
        let removed = Cell::new(false);
        let deferred = || {
            remove_if_unowned(
                "main",
                "chat",
                |window, session| {
                    owners
                        .borrow()
                        .values()
                        .any(|owner| *owner == (window, session))
                },
                || removed.set(true),
            )
        };
        owners
            .borrow_mut()
            .insert("new-connection", ("main", "chat"));
        assert_eq!(deferred(), None);
        assert!(!removed.get());
    }

    #[test]
    fn registry_borrow_ends_before_reentrant_cleanup() {
        let owners = RefCell::new(HashMap::<&str, (&str, &str)>::new());
        let result = remove_if_unowned(
            "main",
            "chat",
            |window, session| {
                owners
                    .borrow()
                    .values()
                    .any(|owner| *owner == (window, session))
            },
            || {
                owners
                    .borrow_mut()
                    .insert("cleanup-probe", ("other-window", "other-chat"));
                "removed"
            },
        );
        assert_eq!(result, Some("removed"));
    }
}
