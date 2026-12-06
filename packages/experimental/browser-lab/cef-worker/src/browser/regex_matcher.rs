//! Evaluates Browser regular expressions in a bounded Desktop Host worker.

use super::{Json, STATE, document, json, send, send_encoded};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

const MAX_INPUT_BYTES: usize = 6 * 1024 * 1024;
pub(super) const MAX_SUBJECTS: usize = 4_000;
const MAX_PENDING: usize = 4;
type MatchReply = Box<dyn FnOnce(Result<Vec<usize>, String>)>;

struct Pending {
    tab: i32,
    document: u64,
    count: usize,
    done: MatchReply,
}

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(0) };
    static PENDING: RefCell<BTreeMap<u64, Pending>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn validate(pattern: &str) -> Result<(), String> {
    if pattern.trim().is_empty() || pattern.len() > 2_048 {
        return Err("Expected a non-empty Browser regular expression up to 2048 bytes".into());
    }
    Ok(())
}

pub(super) fn evaluate(tab: i32, pattern: &str, subjects: Vec<String>, done: MatchReply) {
    if let Err(error) = validate(pattern) {
        done(Err(error));
        return;
    }
    let count = subjects.len();
    request(tab, count, json!({"pattern":pattern,"subjects":subjects}), done);
}

pub(super) fn evaluate_selector(tab: i32, groups: &[Vec<String>], done: MatchReply) {
    if groups.iter().any(|group| group.len() < 3 || group[0].len() > 2_048 || group[1].len() > 8) {
        done(Err("Invalid Browser CSS regular expression request".into()));
        return;
    }
    request(tab, groups.len(), json!({"selectorGroups":groups}), done);
}

fn request(tab: i32, count: usize, mut frame: Json, done: MatchReply) {
    let Some(revision) = assigned_document(tab) else {
        done(Err("The Browser task no longer owns the tab".into()));
        return;
    };
    if count > MAX_SUBJECTS || PENDING.with_borrow(|pending| pending.len() >= MAX_PENDING) {
        done(Err(
            "The Browser regular expression request exceeds its input or concurrency limit".into(),
        ));
        return;
    }
    let id = NEXT.with(|counter| {
        let id = counter.get() + 1;
        counter.set(id);
        id
    });
    frame["type"] = json!("regex-evaluate");
    frame["tabId"] = json!(tab);
    frame["id"] = json!(id);
    let Ok(frame) = serde_json::to_vec(&frame) else {
        done(Err(
            "CEF could not encode the Browser regular expression request".into(),
        ));
        return;
    };
    if frame.len() > MAX_INPUT_BYTES {
        done(Err(
            "The Browser regular expression input exceeds 6 MiB".into()
        ));
        return;
    }
    PENDING.with_borrow_mut(|pending| {
        pending.insert(
            id,
            Pending {
                tab,
                document: revision,
                count,
                done,
            },
        );
    });
    send_encoded(&frame);
}

pub(super) fn finish(frame: &Json) {
    let Some(id) = frame["id"].as_u64() else {
        return;
    };
    let Some(job) = PENDING.with_borrow_mut(|pending| pending.remove(&id)) else {
        return;
    };
    if assigned_document(job.tab) != Some(job.document) {
        (job.done)(Err(
            "The Browser tab changed during regular expression evaluation".into(),
        ));
        return;
    }
    if let Some(error) = frame["error"].as_str() {
        (job.done)(Err(error.to_owned()));
        return;
    }
    let indices = frame["matches"].as_array().and_then(|entries| {
        let indices: Vec<_> = entries
            .iter()
            .map(|entry| {
                let index = usize::try_from(entry.as_u64()?).ok()?;
                (index < job.count).then_some(index)
            })
            .collect::<Option<_>>()?;
        indices
            .windows(2)
            .all(|pair| pair[0] < pair[1])
            .then_some(indices)
    });
    (job.done)(indices.ok_or_else(|| {
        "The Desktop Host returned an invalid Browser regular expression result".into()
    }));
}

pub(super) fn cancel(tab: Option<i32>, reason: &str) {
    let ids = PENDING.with_borrow(|pending| {
        pending
            .iter()
            .filter(|(_, job)| tab.is_none_or(|tab| tab == job.tab))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
    });
    for id in ids {
        if let Some(job) = PENDING.with_borrow_mut(|pending| pending.remove(&id)) {
            send(json!({"type":"regex-cancel","id":id}));
            (job.done)(Err(reason.into()));
        }
    }
}

pub(super) fn assigned_document(tab: i32) -> Option<u64> {
    if STATE.with_borrow(|state| !state.closing && state.agent_tab == Some(tab)) {
        document(tab)
    } else {
        None
    }
}
