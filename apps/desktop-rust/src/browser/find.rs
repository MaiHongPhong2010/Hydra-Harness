//! Serialize WebKit find operations for one tab so results follow the current query.
use serde::Serialize;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
use webkit2gtk::{FindController, FindControllerExt, FindOptions, LoadEvent, WebView, WebViewExt};

const MAX_MATCHES: u32 = 10_000;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FindResult {
    query: String,
    count: u32,
    index: Option<u32>,
    limited: bool,
}

enum Action {
    Search,
    Step { backwards: bool },
}

#[derive(Default)]
struct State {
    document: u32,
    query: String,
    pending: Option<(String, Action)>,
    result: Option<FindResult>,
    steps: VecDeque<bool>,
}

pub(super) struct Find(Rc<RefCell<State>>);

impl Find {
    pub(super) fn attach(view: &WebView) -> Self {
        let state = Rc::new(RefCell::new(State::default()));
        if let Some(controller) = view.find_controller() {
            let found = state.clone();
            controller
                .connect_found_text(move |controller, count| settle(controller, &found, count));
            let missing = state.clone();
            controller
                .connect_failed_to_find_text(move |controller| settle(controller, &missing, 0));
        }
        let document = state.clone();
        view.connect_load_changed(move |_, event| match event {
            LoadEvent::Started => {
                let mut state = document.borrow_mut();
                state.document = state.document.wrapping_add(1);
                state.query.clear();
                state.result = None;
                state.steps.clear();
            }
            LoadEvent::Finished => {
                // Navigation can replace the Web process before it responds to an old search.
                let mut state = document.borrow_mut();
                if state.query.is_empty() {
                    state.pending = None;
                }
            }
            _ => (),
        });
        let process = state.clone();
        view.connect_web_process_terminated(move |_, _| {
            let mut state = process.borrow_mut();
            *state = State {
                document: state.document.wrapping_add(1),
                ..State::default()
            };
        });
        Self(state)
    }

    pub(super) fn result(&self) -> Option<FindResult> {
        self.0.borrow().result.clone()
    }

    pub(super) fn document(&self) -> u32 {
        self.0.borrow().document
    }

    pub(super) fn search(&self, view: &WebView, query: &str) -> Result<(), &'static str> {
        let query = query.trim();
        if query.len() > 1024 || query.contains('\0') {
            return Err("Find text is too long or contains an invalid character");
        }
        let controller = view
            .find_controller()
            .ok_or("Find in page is unavailable")?;
        let mut state = self.0.borrow_mut();
        if state.query == query {
            return Ok(());
        }
        state.query = query.into();
        state.result = None;
        state.steps.clear();
        if query.is_empty() {
            controller.search_finish();
            view.execute_editing_command("Unselect");
        } else {
            start_operation(&controller, &mut state);
        }
        Ok(())
    }

    pub(super) fn step(&self, view: &WebView, backwards: bool) -> Result<(), &'static str> {
        let controller = view
            .find_controller()
            .ok_or("Find in page is unavailable")?;
        let mut state = self.0.borrow_mut();
        if state.steps.len() < 32 && state.result.as_ref().is_some_and(|result| result.count > 0) {
            state.steps.push_back(backwards);
            start_operation(&controller, &mut state);
        }
        Ok(())
    }
}

fn start_operation(controller: &FindController, state: &mut State) {
    if state.query.is_empty() || state.pending.is_some() {
        return;
    }
    if state.result.is_some() {
        if let Some(backwards) = state.steps.pop_front() {
            state.pending = Some((state.query.clone(), Action::Step { backwards }));
            if backwards {
                controller.search_previous();
            } else {
                controller.search_next();
            }
        }
        return;
    }
    state.pending = Some((state.query.clone(), Action::Search));
    let options = FindOptions::CASE_INSENSITIVE | FindOptions::WRAP_AROUND;
    controller.search_finish();
    if let Some(view) = controller.web_view() {
        view.execute_editing_command("Unselect");
    }
    controller.search(&state.query, options.bits(), MAX_MATCHES);
}

fn settle(controller: &FindController, state: &RefCell<State>, count: u32) {
    let mut state = state.borrow_mut();
    let Some((query, action)) = state.pending.take() else {
        return;
    };
    if query == state.query {
        match action {
            // On WebKitGTK a step can report one found match even when the document has more.
            Action::Step { backwards } if count > 0 => {
                if let Some(result) = state.result.as_mut() {
                    result.index = result.index.map(|index| {
                        let offset = if backwards { result.count - 1 } else { 1 };
                        (index - 1 + offset) % result.count + 1
                    });
                }
            }
            _ => {
                let limited = count == u32::MAX;
                if count == 0 {
                    state.steps.clear();
                }
                state.result = Some(FindResult {
                    query,
                    count: if limited { MAX_MATCHES } else { count },
                    index: (count > 0 && !limited).then_some(1),
                    limited,
                });
            }
        }
    }
    start_operation(controller, &mut state);
}
