//! Keeps timed Browser waits on the CEF UI thread and scoped to the live tab claim.

use super::{Json, Reply, STATE, browser_for, dialog, document, frame, json, navigation, observe};
use cef::rc::Rc;
use cef::{ImplBrowser, ImplTask, Task, ThreadId, WrapTask, post_delayed_task, wrap_task};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    time::{Duration, Instant},
};

const POLL_MS: i64 = 100;

#[derive(Clone, Copy)]
enum View {
    Standard,
    Assigned(Option<u64>),
}

#[derive(Clone, Copy)]
enum Timer {
    SinceObservation { whole_seconds: bool },
    FromRequest,
}

struct Wait {
    tab: i32,
    view: View,
    text: Option<String>,
    gone: Option<String>,
    done: Reply,
}

thread_local! {
    static NEXT_WAIT: Cell<u64> = const { Cell::new(0) };
    static WAITS: RefCell<BTreeMap<u64, Wait>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn start(tab: i32, conditional: bool, args: &Json, done: Reply) {
    let timer = if conditional {
        Timer::FromRequest
    } else {
        Timer::SinceObservation {
            whole_seconds: true,
        }
    };
    start_wait(tab, View::Standard, timer, args, done);
}

pub(super) fn page_agent(tab: i32, args: &Json, done: Reply) {
    start_wait(
        tab,
        View::Standard,
        Timer::SinceObservation {
            whole_seconds: false,
        },
        args,
        done,
    );
}

pub(super) fn record_observation(tab: i32, revision: u64) {
    if !ready(tab) {
        return;
    }
    STATE.with_borrow_mut(|state| {
        if let Some(page) = state
            .tabs
            .get_mut(&tab)
            .filter(|page| page.document == revision)
        {
            page.last_observation = Some((revision, Instant::now()));
        }
    });
}

pub(super) fn scoped(tab: i32, args: &Json, done: Reply) {
    let frame = if args["frame"].is_null() {
        None
    } else if let Some(id) = args["frame"].as_u64().filter(|id| *id > 0) {
        Some(id)
    } else {
        return done(Err("Expected an observed iframe ID".into()));
    };
    start_wait(tab, View::Assigned(frame), Timer::FromRequest, args, done);
}

fn start_wait(tab: i32, view: View, timer: Timer, args: &Json, done: Reply) {
    let whole_seconds = matches!(
        timer,
        Timer::SinceObservation {
            whole_seconds: true
        }
    );
    let seconds = args["seconds"]
        .as_f64()
        .filter(|time| *time > 0.0 && *time <= 10.0 && (!whole_seconds || time.fract() == 0.0));
    let Some(seconds) = seconds else {
        done(Err(
            "Expected a Browser wait duration up to ten seconds".into()
        ));
        return;
    };
    let (text, gone) = if matches!(timer, Timer::FromRequest) {
        match condition(&args["text"]).and_then(|text| Ok((text, condition(&args["textGone"])?))) {
            Ok(conditions) => conditions,
            Err(error) => {
                done(Err(error));
                return;
            }
        }
    } else {
        (None, None)
    };
    let polling = text.is_some() || gone.is_some();
    let id = NEXT_WAIT.with(|next| {
        let id = next.get();
        next.set(id + 1);
        id
    });
    WAITS.with_borrow_mut(|waits| {
        waits.insert(
            id,
            Wait {
                tab,
                view,
                text,
                gone,
                done,
            },
        );
    });
    let duration = Duration::from_millis((seconds * 1_000.0).ceil() as u64);
    let remaining = match timer {
        Timer::SinceObservation { .. } => duration.saturating_sub(observation_age(tab)),
        Timer::FromRequest => duration,
    };
    if remaining.is_zero() {
        deadline(id);
        return;
    }
    if !schedule(id, true, (remaining.as_secs_f64() * 1_000.0).ceil() as i64) {
        return;
    }
    if polling {
        poll(id);
    }
}

fn observation_age(tab: i32) -> Duration {
    if !ready(tab) {
        return Duration::ZERO;
    }
    STATE
        .with_borrow(|state| {
            let page = state.tabs.get(&tab)?;
            let (revision, observed_at) = page.last_observation?;
            (page.document == revision).then(|| observed_at.elapsed())
        })
        .unwrap_or_default()
}

pub(super) fn cancel(tab: Option<i32>, reason: &str) {
    let ids = WAITS.with_borrow(|waits| {
        waits
            .iter()
            .filter(|(_, wait)| tab.is_none_or(|tab| wait.tab == tab))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
    });
    for id in ids {
        finish(id, Err(reason.into()));
    }
}

fn condition(value: &Json) -> Result<Option<String>, String> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= 16_000)
        .map(str::to_owned)
        .map(Some)
        .ok_or_else(|| "Expected bounded, non-empty Browser wait text".into())
}

fn finish(id: u64, result: Result<Json, String>) {
    if let Some(wait) = WAITS.with_borrow_mut(|waits| waits.remove(&id)) {
        (wait.done)(result);
    }
}

fn deadline(id: u64) {
    let conditional = WAITS.with_borrow(|waits| {
        waits
            .get(&id)
            .is_some_and(|wait| wait.text.is_some() || wait.gone.is_some())
    });
    finish(
        id,
        Ok(if conditional {
            json!({"success":false,"message":"Timed out waiting for the requested text condition."})
        } else {
            json!({"success":true,"message":"Waited for the Browser."})
        }),
    );
}

fn ready(tab: i32) -> bool {
    STATE.with_borrow(|state| {
        !state.closing
            && state.agent_tab == Some(tab)
            && state.tabs.get(&tab).is_some_and(|tab| {
                tab.dialog.is_none()
                    && tab.navigation.is_none()
                    && tab
                        .origin
                        .as_deref()
                        .is_some_and(|origin| !navigation::browse_blocked(origin))
            })
    }) && browser_for(tab).is_some_and(|browser| browser.is_loading() == 0)
}

fn poll(id: u64) {
    let Some((tab, view)) =
        WAITS.with_borrow(|waits| waits.get(&id).map(|wait| (wait.tab, wait.view)))
    else {
        return;
    };
    let scoped = matches!(view, View::Assigned(_));
    if !ready(tab) && !(scoped && dialog::is_open(tab)) {
        schedule(id, false, POLL_MS);
        return;
    }
    let revision = document(tab);
    observe_view(
        tab,
        view,
        Box::new(move |result| {
            if !WAITS.with_borrow(|waits| waits.contains_key(&id)) {
                return;
            }
            let observation = match result {
                Ok(observation) => observation,
                Err(error) if matches!(view, View::Assigned(Some(_))) => {
                    return finish(id, Err(error));
                }
                Err(_) => {
                    schedule(id, false, POLL_MS);
                    return;
                }
            };
            if scoped && observation["dialog"].is_object() {
                return finish(
                    id,
                    Ok(json!({
                        "success":false,"message":"The Browser opened a dialog while waiting.","dialogOpen":true,"observation":observation
                    })),
                );
            }
            let matched = ready(tab)
                && document(tab) == revision
                && WAITS.with_borrow(|waits| {
                    waits.get(&id).is_some_and(|wait| {
                        text_matches(&observation, wait.text.as_deref(), wait.gone.as_deref())
                    })
                });
            if matched {
                let mut reply =
                    json!({"success":true,"message":"The requested text condition is met."});
                if scoped {
                    reply["observation"] = observation;
                }
                finish(id, Ok(reply));
            } else if WAITS.with_borrow(|waits| waits.contains_key(&id)) {
                schedule(id, false, POLL_MS);
            }
        }),
    );
}

fn observe_view(tab: i32, view: View, done: Reply) {
    match view {
        View::Assigned(Some(id)) => frame::observe(tab, id, done),
        View::Standard | View::Assigned(None) => match browser_for(tab) {
            Some(browser) => observe(browser, true, false, done),
            None => done(Err("The assigned Browser tab is unavailable".into())),
        },
    }
}

fn text_matches(observation: &Json, text: Option<&str>, gone: Option<&str>) -> bool {
    if observation["settled"] != true || (gone.is_some() && observation["truncated"] != false) {
        return false;
    }
    let Some(nodes) = observation["nodes"].as_array() else {
        return false;
    };
    let mut present = text.is_none();
    for node in nodes {
        if node["ignored"] == true || node["role"]["value"] == "InlineTextBox" {
            continue;
        }
        let Some(label) = node["name"]["value"].as_str() else {
            continue;
        };
        if gone.is_some_and(|needle| label.contains(needle)) {
            return false;
        }
        present |= text.is_some_and(|needle| label.contains(needle));
        if present && gone.is_none() {
            return true;
        }
    }
    present
}

#[cfg(test)]
mod tests {
    use super::{json, text_matches};

    #[test]
    fn matches_accessible_names_and_requires_a_complete_sample_for_absence() {
        let mut sample = json!({"settled":true, "truncated":false, "nodes":[
            {"name":{"value":"Result [ready]"}, "value":{"value":"secret value"}},
            {"ignored":true, "name":{"value":"hidden label"}}
        ]});
        assert!(text_matches(&sample, Some("[ready]"), Some("removed row")));
        assert!(!text_matches(&sample, Some("[READY]"), None));
        assert!(!text_matches(&sample, Some("secret value"), None));
        assert!(!text_matches(&sample, Some("hidden label"), None));
        sample["truncated"] = json!(true);
        assert!(text_matches(&sample, Some("[ready]"), None));
        assert!(!text_matches(&sample, None, Some("removed row")));
        sample["settled"] = json!(false);
        assert!(!text_matches(&sample, Some("[ready]"), None));
    }
}

fn schedule(id: u64, timeout: bool, delay: i64) -> bool {
    if post_delayed_task(ThreadId::UI, Some(&mut Tick::new(id, timeout)), delay) == 1 {
        return true;
    }
    finish(id, Err("The Browser could not schedule a wait".into()));
    false
}

wrap_task! {
    struct Tick { id: u64, timeout: bool }
    impl Task {
        fn execute(&self) {
            if self.timeout { deadline(self.id); } else { poll(self.id); }
        }
    }
}
