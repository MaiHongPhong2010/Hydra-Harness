//! Resolves Playwright text predicates through the deadline-bound Host regex evaluator.

use super::{Document, EXPIRED, Json, Reply, json};
use crate::browser::regex_matcher;
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

const OPEN_SELECTOR: &str = include_str!(concat!(env!("OUT_DIR"), "/browser/selectors.iife.js"));
const PROBE: &str = "function(css, url, decisions) {
    if (url !== null && document.URL !== url) return { error: 'The iframe document changed' };
    try { return { groups: hydraCss.planOpenSelector(css, decisions) }; }
    catch (error) { return { error: String(error.message).slice(0, 240) }; }
}";
const DEADLINE: Duration = Duration::from_secs(3);

type Decisions = Vec<(Vec<String>, bool)>;

impl Document {
    pub(in crate::browser) fn call_selector(
        self: Rc<Self>,
        selector: &str,
        body: &'static str,
        args: Json,
        done: Reply,
    ) {
        // CSS escapes can encode the custom pseudo name.
        if !selector.contains('\\') && !selector.to_ascii_lowercase().contains("text-matches") {
            return apply(&self, body, args, Vec::new(), done);
        }
        let Some(revision) = regex_matcher::assigned_document(self.channel.tab) else {
            return done(Err(EXPIRED.into()));
        };
        Query {
            frame: self,
            selector: selector.to_owned(),
            body,
            args,
            decisions: Vec::new(),
            revision,
            deadline: Instant::now() + DEADLINE,
            done,
        }
        .probe();
    }
}

fn apply(frame: &Document, body: &str, mut args: Json, decisions: Decisions, done: Reply) {
    args["arguments"]
        .as_array_mut()
        .expect("CSS selector arguments")
        .insert(0, json!({"value":decisions}));
    args["functionDeclaration"] = json!(format!(
        "function(decisions, ...args) {{\n{OPEN_SELECTOR}\nconst uniqueOpenSelector = css => hydraCss.uniqueOpenSelector(css, decisions);\nreturn ({body}).apply(this, args);\n}}"
    ));
    frame.call(args, done);
}

struct Query {
    frame: Rc<Document>,
    selector: String,
    body: &'static str,
    args: Json,
    decisions: Decisions,
    revision: u64,
    deadline: Instant,
    done: Reply,
}

impl Query {
    fn check(&self) -> Result<(), String> {
        if Instant::now() >= self.deadline {
            Err("Browser CSS regular expression evaluation timed out".into())
        } else if regex_matcher::assigned_document(self.frame.channel.tab) != Some(self.revision)
            || !self.frame.current()
        {
            Err(EXPIRED.into())
        } else {
            Ok(())
        }
    }

    fn probe(self) {
        if let Err(error) = self.check() {
            return (self.done)(Err(error));
        }
        let frame = self.frame.clone();
        let args = json!({"functionDeclaration":format!("function(...args) {{\n{OPEN_SELECTOR}\nreturn ({PROBE}).apply(this, args);\n}}"),
            "returnByValue":true,"arguments":[{"value":self.selector},{"value":frame.url()},{"value":self.decisions}]});
        frame.call(args, Box::new(move |reply| self.evaluate(reply)));
    }

    fn evaluate(self, reply: Result<Json, String>) {
        let reply = match reply.and_then(|reply| self.check().map(|()| reply)) {
            Ok(reply) => reply,
            Err(error) => return (self.done)(Err(error)),
        };
        if reply["dialogOpen"] == true {
            return (self.done)(Ok(reply));
        }
        let value = &reply["result"]["value"];
        if let Some(error) = value["error"].as_str() {
            return (self.done)(Err(error.to_owned()));
        }
        let Ok(groups) = serde_json::from_value::<Vec<Vec<String>>>(value["groups"].clone()) else {
            return (self.done)(Err(
                "Invalid Browser CSS regular expression candidates".into()
            ));
        };
        if groups.is_empty() {
            return apply(&self.frame, self.body, self.args, self.decisions, self.done);
        }
        let groups = Rc::new(groups);
        let pending = groups.clone();
        regex_matcher::evaluate_selector(
            self.frame.channel.tab,
            &groups,
            Box::new(move |matches| match matches {
                Ok(matches) => self.resume(pending, matches),
                Err(error) => (self.done)(Err(error)),
            }),
        );
    }

    fn resume(mut self, groups: Rc<Vec<Vec<String>>>, matches: Vec<usize>) {
        self.decisions.extend(
            groups
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, group)| (group, matches.binary_search(&index).is_ok())),
        );
        self.probe();
    }
}
