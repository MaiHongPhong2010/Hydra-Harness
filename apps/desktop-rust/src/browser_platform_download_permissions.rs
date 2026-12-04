//! Single-use Downloads decisions on one authenticated Host Browser connection.
use super::{
    download_observation::{Attempt, Observation, Outcome},
    downloads::Ui,
};
use crate::browser_pipe::Replies;
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

struct Page {
    ui: Weak<Ui>,
    observation: Observation,
}

type Decision = Box<dyn FnOnce(bool)>;
struct Pending {
    tab: u32,
    decide: Decision,
}

pub(super) struct State {
    pub(super) id: String,
    pub(super) window: String,
    pub(super) session: String,
    live: Cell<bool>,
    enabled: Cell<bool>,
    policy: RefCell<Option<String>>,
    sequence: Cell<u64>,
    revision: Cell<u64>,
    pending: RefCell<HashMap<u64, Pending>>,
    pages: RefCell<HashMap<u32, Page>>,
    emit: Box<dyn Fn(Value) -> bool>,
}

#[derive(Clone)]
pub(super) struct Owner(Rc<State>);

impl State {
    pub(super) fn new(
        replies: Replies,
        id: &str,
        window: &str,
        session: &str,
        settings: &Value,
    ) -> Rc<Self> {
        let connection = id.to_owned();
        let state = Rc::new(Self {
            id: id.into(),
            window: window.into(),
            session: session.into(),
            live: Cell::new(true),
            enabled: Cell::new(false),
            policy: RefCell::new(None),
            sequence: Cell::new(0),
            revision: Cell::new(0),
            pending: RefCell::new(HashMap::new()),
            pages: RefCell::new(HashMap::new()),
            emit: Box::new(move |line| {
                replies.send(json!({
                    "type":"hydra-browser-line", "connectionId":connection, "line":line.to_string()
                }))
            }),
        });
        state.configure(settings);
        state
    }

    pub(super) fn configure(&self, settings: &Value) {
        let policy = settings["downloadPolicy"]
            .as_str()
            .filter(|value| matches!(*value, "ask" | "allow" | "block"));
        let enabled = settings["controlEnabled"] == true && matches!(policy, Some("ask" | "allow"));
        let changed =
            self.enabled.replace(enabled) != enabled || self.policy.borrow().as_deref() != policy;
        *self.policy.borrow_mut() = policy.map(str::to_owned);
        if changed || !enabled {
            self.cancel(None);
        }
    }

    fn allowed(&self) -> bool {
        self.live.get() && self.enabled.get()
    }

    fn withdraw(&self, tab: Option<u32>) {
        let ids = self
            .pending
            .borrow()
            .iter()
            .filter(|(_, request)| tab.is_none_or(|tab| request.tab == tab))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in ids {
            let pending = self.pending.borrow_mut().remove(&id);
            if let Some(pending) = pending {
                (self.emit)(json!({"event":"browser:permission-cancelled", "id":id}));
                (pending.decide)(false);
            }
        }
    }

    pub(super) fn cancel(&self, tab: Option<u32>) {
        self.revision.set(self.revision.get().wrapping_add(1));
        self.withdraw(tab);
        let pages = self
            .pages
            .borrow()
            .iter()
            .filter(|(id, _)| tab.is_none_or(|tab| **id == tab))
            .filter_map(|(id, ui)| ui.ui.upgrade().map(|ui| (*id, ui)))
            .collect::<Vec<_>>();
        for (tab, ui) in pages {
            ui.cancel_agent_operations(tab);
        }
    }

    pub(super) fn close(&self) {
        self.live.set(false);
        self.cancel(None);
    }

    pub(super) fn respond(&self, args: &Value) {
        let Some(id) = args["id"]
            .as_u64()
            .filter(|id| *id > 0 && *id <= 9_007_199_254_740_991)
        else {
            return;
        };
        let pending = self.pending.borrow_mut().remove(&id);
        if let Some(pending) = pending {
            (pending.decide)(self.allowed() && args["choice"] == "once");
        }
    }

    pub(super) fn cancel_ui(&self, ui: &Ui, tab: Option<u32>, forget: bool) {
        let tabs = self
            .pages
            .borrow()
            .iter()
            .filter(|(id, _)| tab.is_none_or(|tab| **id == tab))
            .filter_map(|(id, page)| {
                page.ui
                    .upgrade()
                    .filter(|page| std::ptr::eq(page.as_ref(), ui))
                    .map(|_| *id)
            })
            .collect::<Vec<_>>();
        if !tabs.is_empty() {
            self.revision.set(self.revision.get().wrapping_add(1));
        }
        for tab in tabs {
            self.withdraw(Some(tab));
            if forget {
                self.pages.borrow_mut().remove(&tab);
            }
        }
    }

    pub(super) fn observation(self: &Rc<Self>, tab: u32, document: u32) -> Option<&'static str> {
        if !self.live.get() || !super::control::download_connection_current(self) {
            return None;
        }
        self.pages
            .borrow()
            .get(&tab)
            .filter(|page| page.ui.upgrade().is_some())?
            .observation
            .message(document)
    }

    pub(super) fn owner(self: &Rc<Self>, tab: u32, ui: &Rc<Ui>) -> Owner {
        self.pages.borrow_mut().insert(
            tab,
            Page {
                ui: Rc::downgrade(ui),
                observation: Observation::default(),
            },
        );
        Owner(Rc::clone(self))
    }
}

impl Owner {
    fn owns_observation(&self, tab: u32) -> bool {
        self.0.live.get()
            && super::control::download_connection_current(&self.0)
            && self
                .0
                .pages
                .borrow()
                .get(&tab)
                .is_some_and(|page| page.ui.upgrade().is_some())
    }

    pub(super) fn begin_observation(&self, tab: u32, document: u32) -> Option<Attempt> {
        if !self.owns_observation(tab) {
            return None;
        }
        Some(
            self.0
                .pages
                .borrow_mut()
                .get_mut(&tab)?
                .observation
                .begin(document),
        )
    }

    pub(super) fn finish_observation(&self, tab: u32, attempt: Option<Attempt>, outcome: Outcome) {
        let Some(attempt) = attempt else { return };
        if !self.owns_observation(tab) {
            return;
        }
        if let Some(page) = self.0.pages.borrow_mut().get_mut(&tab) {
            page.observation.finish(attempt, outcome);
        }
    }

    pub(super) fn session(&self) -> &str {
        &self.0.session
    }
    pub(super) fn window(&self) -> &str {
        &self.0.window
    }
    pub(super) fn policy(&self) -> Option<String> {
        self.0.policy.borrow().clone()
    }
    pub(super) fn revision(&self) -> u64 {
        self.0.revision.get()
    }
    pub(super) fn current(&self, tab: u32, revision: u64) -> bool {
        self.0.allowed()
            && self.0.revision.get() == revision
            && self.0.pages.borrow().contains_key(&tab)
            && super::control::download_connection_current(&self.0)
    }

    pub(super) fn request(&self, tab: u32, origin: &str, filename: &str, decide: Decision) {
        if !self.current(tab, self.revision()) || !self.0.pending.borrow().is_empty() {
            decide(false);
            return;
        }
        let Some(id) = self
            .0
            .sequence
            .get()
            .checked_add(1)
            .filter(|id| *id <= 9_007_199_254_740_991)
        else {
            decide(false);
            return;
        };
        self.0.sequence.set(id);
        self.0
            .pending
            .borrow_mut()
            .insert(id, Pending { tab, decide });
        if !(self.0.emit)(json!({"event":"browser:permission", "id":id,
            "request":{"kind":"download", "origin":origin, "filename":filename}}))
        {
            let pending = self.0.pending.borrow_mut().remove(&id);
            if let Some(pending) = pending {
                (pending.decide)(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Rc<State>, Rc<RefCell<Vec<Value>>>, Rc<RefCell<Vec<bool>>>) {
        let messages = Rc::new(RefCell::new(Vec::new()));
        let output = Rc::clone(&messages);
        let decisions = Rc::new(RefCell::new(Vec::new()));
        let state = Rc::new(State {
            id: "owned-connection".into(),
            window: "main".into(),
            session: "owned-chat".into(),
            live: Cell::new(true),
            enabled: Cell::new(true),
            policy: RefCell::new(Some("ask".into())),
            sequence: Cell::new(1),
            revision: Cell::new(0),
            pending: RefCell::new(HashMap::new()),
            pages: RefCell::new(HashMap::new()),
            emit: Box::new(move |message| {
                output.borrow_mut().push(message);
                true
            }),
        });
        let result = Rc::clone(&decisions);
        state.pending.borrow_mut().insert(
            1,
            Pending {
                tab: 7,
                decide: Box::new(move |allowed| result.borrow_mut().push(allowed)),
            },
        );
        (state, messages, decisions)
    }

    #[test]
    fn only_one_current_once_receipt_is_consumed() {
        let (state, _, decisions) = fixture();
        for args in [
            Value::Null,
            json!({"id":0,"choice":"once"}),
            json!({"id":-1,"choice":"once"}),
            json!({"id":"1","choice":"once"}),
            json!({"id":9_007_199_254_740_992u64,"choice":"once"}),
        ] {
            state.respond(&args);
            assert!(decisions.borrow().is_empty());
        }
        state.respond(&json!({"id":2,"choice":"once"}));
        assert!(decisions.borrow().is_empty());
        state.respond(&json!({"id":1,"choice":"once"}));
        state.respond(&json!({"id":1,"choice":"once"}));
        assert_eq!(*decisions.borrow(), [true]);
    }

    #[test]
    fn another_connection_cannot_consume_the_receipt() {
        let (first, _, first_decisions) = fixture();
        let (other, _, other_decisions) = fixture();
        other.respond(&json!({"id":1,"choice":"once"}));
        assert!(first_decisions.borrow().is_empty());
        assert_eq!(*other_decisions.borrow(), [true]);
        first.respond(&json!({"id":1,"choice":"always"}));
        first.respond(&json!({"id":1,"choice":"once"}));
        assert_eq!(*first_decisions.borrow(), [false]);
    }

    #[test]
    fn cancellation_withdraws_the_question_and_invalidates_grants() {
        let (state, messages, decisions) = fixture();
        state.cancel(Some(99));
        assert!(decisions.borrow().is_empty());
        let before = state.revision.get();
        state.cancel(Some(7));
        assert!(state.revision.get() > before);
        assert_eq!(*decisions.borrow(), [false]);
        assert_eq!(
            *messages.borrow(),
            [json!({"event":"browser:permission-cancelled","id":1})]
        );
        state.respond(&json!({"id":1,"choice":"once"}));
        assert_eq!(*decisions.borrow(), [false]);
    }

    #[test]
    fn missing_control_policy_and_revocation_deny_pending_work() {
        for settings in [
            Value::Null,
            json!({"downloadPolicy":"ask"}),
            json!({"controlEnabled":true,"downloadPolicy":"block"}),
            json!({"controlEnabled":false,"downloadPolicy":"allow"}),
            json!({"controlEnabled":true,"downloadPolicy":"unsupported"}),
        ] {
            let (state, _, decisions) = fixture();
            state.configure(&settings);
            assert!(!state.allowed());
            assert_eq!(*decisions.borrow(), [false]);
        }
        let (state, _, decisions) = fixture();
        state.close();
        state.configure(&json!({"controlEnabled":true,"downloadPolicy":"allow"}));
        assert!(!state.allowed());
        assert_eq!(*decisions.borrow(), [false]);
    }

    #[test]
    fn allowing_after_an_ask_change_requires_a_new_decision() {
        let (state, _, decisions) = fixture();
        state.configure(&json!({"controlEnabled":true,"downloadPolicy":"allow"}));
        assert!(state.allowed());
        assert_eq!(*decisions.borrow(), [false]);
    }
}
