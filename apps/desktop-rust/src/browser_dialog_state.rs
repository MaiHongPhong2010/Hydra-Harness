//! Ownership and one-use completion of a pending JavaScript dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub session: String,
    pub tab: u32,
    pub document: u32,
    pub origin: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Alert,
    Confirm,
    Prompt,
}

pub(super) struct Pending<T> {
    pub id: String,
    pub target: Target,
    pub kind: Kind,
    pub message: String,
    pub default_text: String,
    pub completion: T,
}

pub(super) struct Slot<T>(Option<Pending<T>>);

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Slot<T> {
    pub fn is_pending(&self) -> bool {
        self.0.is_some()
    }
    pub fn open(&mut self, pending: Pending<T>) -> Result<(), Pending<T>> {
        if self.0.is_some() {
            return Err(pending);
        }
        self.0 = Some(pending);
        Ok(())
    }

    pub fn current(&self, target: &Target) -> Option<&Pending<T>> {
        self.0.as_ref().filter(|pending| pending.target == *target)
    }

    pub fn take(&mut self, target: &Target, ticket: Option<&str>) -> Option<Pending<T>> {
        if !self
            .current(target)
            .is_some_and(|pending| ticket.is_none_or(|ticket| pending.id == ticket))
        {
            return None;
        }
        self.0.take()
    }

    pub fn cancel(&mut self) -> Option<Pending<T>> {
        self.0.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    struct Completion(Rc<Cell<usize>>);
    impl Drop for Completion {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    fn target() -> Target {
        Target {
            session: "chat-one".into(),
            tab: 7,
            document: 3,
            origin: "https://fixture.test".into(),
        }
    }

    #[test]
    fn decisions_are_bound_to_session_tab_document_and_origin() {
        let completed = Rc::new(Cell::new(0));
        let mut slot = Slot::default();
        let original = target();
        assert!(
            slot.open(Pending {
                id: "first".into(),
                target: original.clone(),
                kind: Kind::Prompt,
                message: "Question".into(),
                default_text: String::new(),
                completion: Completion(completed.clone())
            })
            .is_ok()
        );
        for foreign in [
            Target {
                session: "chat-two".into(),
                ..original.clone()
            },
            Target {
                tab: 8,
                ..original.clone()
            },
            Target {
                document: 4,
                ..original.clone()
            },
            Target {
                origin: "https://other.test".into(),
                ..original.clone()
            },
        ] {
            assert!(slot.current(&foreign).is_none());
            assert!(slot.take(&foreign, None).is_none());
            assert_eq!(completed.get(), 0);
        }
        assert!(slot.is_pending());
        assert!(slot.take(&original, Some("expired")).is_none());
        let pending = slot.take(&original, Some("first")).unwrap();
        assert_eq!(pending.kind, Kind::Prompt);
        assert_eq!(pending.message, "Question");
        assert_eq!(pending.default_text, "");
        drop(pending.completion);
        assert_eq!(completed.get(), 1);
        assert!(!slot.is_pending());
        assert!(slot.take(&original, None).is_none());
    }

    #[test]
    fn cancellation_and_replacement_complete_each_deferral_once() {
        let completed = Rc::new(Cell::new(0));
        let mut slot = Slot::default();
        for kind in [Kind::Alert, Kind::Confirm] {
            let result = slot.open(Pending {
                id: "dialog".into(),
                target: target(),
                kind,
                message: "Question".into(),
                default_text: String::new(),
                completion: Completion(completed.clone()),
            });
            if let Err(rejected) = result {
                drop(rejected);
            }
        }
        assert_eq!(completed.get(), 1);
        drop(slot.cancel());
        assert_eq!(completed.get(), 2);
        drop(slot.cancel());
        assert_eq!(completed.get(), 2);
        assert!(
            slot.open(Pending {
                id: "closing".into(),
                target: target(),
                kind: Kind::Alert,
                message: String::new(),
                default_text: String::new(),
                completion: Completion(completed.clone())
            })
            .is_ok()
        );
        drop(slot);
        assert_eq!(completed.get(), 3);
    }
}
