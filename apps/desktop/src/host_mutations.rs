//! Compress freshly executed tool observations before their first model request.
//! Only a retained, complete result in this turn can serve as a reference.

use super::{context::Node, fs_tools, tools::Tool};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io;

pub(super) const NAMESPACE: &str = "agent-mutations";

pub(super) const CODING_GUIDANCE: &str = "For code changes, identify the expected behavior and what must keep working. Reproduce bugs when practical. After the last relevant edit, run focused checks for the change and regressions, then review the diff. A saved file confirms only its bytes. Investigate failed checks and rerun affected tests after repairs. Report the checks you actually ran, failures and anything still unverified. Respect the user's scope and permission limits.";

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub verify_writes: bool,
    pub batch_hints: bool,
    pub preserve_prefix: bool,
    min_saved_bytes: usize,
    recent_events: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            verify_writes: true,
            batch_hints: true,
            preserve_prefix: true,
            min_saved_bytes: 256,
            recent_events: 128,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        json!(Self::default())
    }
    pub fn schema() -> Value {
        json!({"verifyWrites":{"type":"boolean"},"batchHints":{"type":"boolean"},
            "preservePrefix":{"type":"boolean"},
            "minSavedBytes":{"type":"integer","min":1,"max":1048576},
            "recentEvents":{"type":"integer","min":1,"max":4096}})
    }

    pub fn parse(raw: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(raw.clone()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid agent-mutations settings",
            )
        })?;
        if !(1..=4096).contains(&config.recent_events)
            || !(1..=1_048_576).contains(&config.min_saved_bytes)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid agent-mutations observation budgets",
            ));
        }
        Ok(config)
    }
    pub fn resolve(raw: &Value) -> io::Result<Value> {
        Ok(json!(Self::parse(raw)?))
    }

    pub fn describe(&self, tool: &mut Value) {
        let mut additions = String::new();
        match tool["name"].as_str() {
            Some("read") => {
                tool["parameters"]["properties"]["full"] = json!({"type":"boolean","description":"Return the requested text even if a previous result matches."});
                if self.batch_hints {
                    additions.push_str(" Request independent reads in one turn when supported.");
                }
            }
            Some("write" | "edit") if self.verify_writes => {
                additions.push_str(" Success includes a byte-for-byte read-back. No extra read is needed just to verify saving.");
            }
            Some("run_code") if self.batch_hints => {
                additions.push_str(" Group deterministic calls in one program and return the checks and changed values.");
            }
            _ => return,
        }
        if !additions.is_empty() {
            if let Some(text) = tool["description"].as_str() {
                tool["description"] = json!(format!("{text}{additions}"));
            }
        }
    }
}

fn digest(s: &str) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(s.as_bytes()) {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    hex
}

fn text(data: &Value) -> Option<&str> {
    let blocks = data["message"]["content"].as_array()?;
    if blocks.len() != 1 || blocks[0]["isError"] != false || data.get("error").is_some() {
        return None;
    }
    let content = blocks[0]["content"].as_array()?;
    if content.len() != 1 || content[0]["type"] != "text" {
        return None;
    }
    content[0]["text"].as_str()
}

/// Reference only complete lines. Differing line endings and final newlines count as changes.
fn difference(old: &str, new: &str, step: u64, call: &str) -> String {
    let before: Vec<_> = old.split_inclusive('\n').collect();
    let after: Vec<_> = new.split_inclusive('\n').collect();
    let head = before
        .iter()
        .zip(&after)
        .take_while(|(x, y)| x == y)
        .count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let removed = before.len() - head - tail;
    let inserted = after.len() - head - tail;
    let middle = after[head..head + inserted].concat();
    format!("Changes from step {step}, call {call} (output lines): keep {head}, remove {removed}, insert {inserted}, keep last {tail}.\n{middle}")
}

/// Preserve the original text for replay if a context replacement later removes the baseline.
pub(super) fn observe(
    config: &Config,
    nodes: &[Node],
    tool: Tool<'_>,
    name: &str,
    arguments: &str,
    value: Option<&Value>,
    data: &mut Value,
) {
    let Some(current) = text(data) else { return };
    if matches!(
        tool,
        Tool::File(fs_tools::Tool::Write | fs_tools::Tool::Edit)
    ) {
        if config.verify_writes {
            let verified = format!("{current}\nVerified by reading back the saved bytes.");
            data["message"]["content"][0]["content"][0]["text"] = json!(verified);
            data["meta"]["mutation"] = json!({"kind":"verified"});
        }
        return;
    }
    let allow_diff = match tool {
        Tool::File(fs_tools::Tool::Read) => true,
        Tool::Shell
            if value.is_some_and(|v| {
                v["kind"] == "foreground"
                    && v["exitCode"] == 0
                    && v["timedOut"] == false
                    && v["aborted"] == false
                    && v["stdout"]["truncated"] != true
                    && v["stderr"]["truncated"] != true
            }) =>
        {
            true
        }
        Tool::External(_)
        | Tool::McpResource(_)
        | Tool::Web(_)
        | Tool::Subagent(_)
        | Tool::Lsp(_) => false,
        _ => return,
    };
    if current.len() <= config.min_saved_bytes {
        return;
    }
    let Ok(mut args) = serde_json::from_str::<Value>(arguments) else {
        return;
    };
    let force = matches!(tool, Tool::File(_))
        && args
            .as_object_mut()
            .and_then(|a| a.remove("full"))
            .is_some_and(|v| v == true);
    let key = digest(&json!([name, args]).to_string());
    let hash = digest(current);
    let mut meta = json!({"kind":"full","resource":key,"sha256":hash,"bytes":current.len()});
    let previous = nodes.iter().rev().take(config.recent_events).find_map(|n| {
        let event = n.event.as_ref();
        let row = &event["data"];
        let info = &row["meta"]["mutation"];
        if row["turn"] != data["turn"]
            || event["type"] != "tool/result"
            || info["kind"] != "full"
            || info["resource"] != key
            || event["surfaceOp"] != "append"
        {
            return None;
        }
        let content = text(row)?;
        let step = row["step"].as_u64()?;
        let call = row["message"]["content"][0]["toolCallId"].as_str()?;
        if call.len() > 128
            || !call
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_:-.".contains(&c))
        {
            return None;
        }
        Some((n.seq(), step, call, content))
    });
    if let Some((seq, step, call, base)) = previous.filter(|_| !force) {
        let candidate = if current == base {
            Some((
                "unchanged",
                format!("Fresh result identical to step {step}, call {call}."),
            ))
        } else if allow_diff {
            Some(("delta", difference(base, current, step, call)))
        } else {
            None
        };
        if let Some((kind, short)) = candidate.filter(|(_, s)| {
            s.len().saturating_add(config.min_saved_bytes) <= current.len()
                && super::context::estimate_message(&json!({"content":[{"type":"text","text":s}]}))
                    < super::context::estimate_message(
                        &json!({"content":[{"type":"text","text":current}]}),
                    )
        }) {
            meta["kind"] = json!(kind);
            meta["baseSeq"] = json!(seq);
            meta["savedBytes"] = json!(current.len() - short.len());
            meta["original"] = json!(current);
            data["message"]["content"][0]["content"][0]["text"] = json!(short);
        }
    }
    data["meta"]["mutation"] = meta;
}

/// A removed baseline cannot be looked up from the selected conversation anymore.
/// Derive the full observation from the recorded result, including during cold replay.
pub(super) fn restore(node: &mut Node, removed: &std::collections::HashSet<u64>) -> io::Result<()> {
    let event = node.event.as_ref();
    if event["type"] != "tool/result" || event["surfaceOp"] != "append" {
        return Ok(());
    }
    let meta = &event["data"]["meta"]["mutation"];
    if !meta["baseSeq"]
        .as_u64()
        .is_some_and(|seq| removed.contains(&seq))
    {
        return Ok(());
    }
    let original = meta["original"]
        .as_str()
        .filter(|s| meta["sha256"] == digest(s))
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "missing or corrupt observation")
        })?;
    if text(&event["data"]).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid observation reference",
        ));
    }
    let original = json!(original);
    let data = &mut std::sync::Arc::make_mut(&mut node.event)["data"];
    data["message"]["content"][0]["content"][0]["text"] = original;
    data["meta"]["mutation"] = json!({"kind":"restored"});
    node.tokens = super::context::estimate_message(&data["message"]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_config_rejects_invalid_budgets_and_unknown_controls() {
        assert_eq!(Config::resolve(&json!({})).unwrap(), Config::defaults());
        for raw in [
            json!({"recentEvents":0}),
            json!({"recentEvents":4097}),
            json!({"minSavedBytes":0}),
            json!({"verifyWrites":"false"}),
            json!({"autoApprove":true}),
        ] {
            assert!(Config::parse(&raw).is_err());
        }
    }

    #[test]
    fn mutation_diffs_preserve_unicode_insertions_and_deletions() {
        let delta = difference("a\nb\nc\n", "a\nđổi\nc\n", 1, "r");
        assert!(delta.ends_with("keep 1, remove 1, insert 1, keep last 1.\nđổi\n"));
        assert!(difference("a\nb\n", "a\n", 2, "c")
            .ends_with("keep 1, remove 1, insert 0, keep last 0.\n"));
        assert!(difference("x\n", "x\nz", 2, "c")
            .ends_with("keep 1, remove 0, insert 1, keep last 0.\nz"));
    }

    #[test]
    fn mutation_references_identical_rosters_but_preserves_changes_and_new_turns() {
        use super::super::{context::Context, subagents};
        let roster: Value = serde_json::from_str(include_str!(
            "../tests/snapshots/native-subagent-named-routing.json"
        ))
        .unwrap();
        let config = Config::default();
        let project = |nodes: &[Node], members: &Value, turn: u64| {
            let mut data = json!({
                "step":nodes.len()+1, "turn":turn,
                "message":{"role":"user","content":[{
                    "type":"tool-result","toolCallId":format!("list-{}",nodes.len()),
                    "isError":false,"content":[{"type":"text","text":serde_json::to_string_pretty(members).unwrap()}]
                }]}
            });
            observe(
                &config,
                nodes,
                Tool::Subagent(subagents::Tool::List),
                "list_agents",
                "{}",
                None,
                &mut data,
            );
            data
        };
        let mut members = roster["members"].clone();
        let first = project(&[], &members, 1);
        assert_eq!(first["meta"]["mutation"]["kind"], "full");
        let context = Context::replay(&[json!({
            "seq":0,"time":1,"type":"tool/result","surfaceOp":"append","data":first
        })])
        .unwrap();
        let same = project(context.nodes(), &members, 1);
        assert_eq!(same["meta"]["mutation"]["kind"], "unchanged");
        assert_eq!(same["meta"]["mutation"]["original"], text(&first).unwrap());
        assert_eq!(
            project(context.nodes(), &members, 2)["meta"]["mutation"]["kind"],
            "full"
        );
        members[0]["status"] = json!("inactive");
        let changed = project(context.nodes(), &members, 1);
        assert_eq!(changed["meta"]["mutation"]["kind"], "full");
        assert!(text(&changed).unwrap().contains("inactive"));
    }

    #[test]
    fn mutation_errors_rich_results_and_incomplete_shell_streams_remain_intact() {
        let config = Config::default();
        let data = json!({"message":{"content":[{"type":"tool-result","isError":false,"content":[{"type":"text","text":"x".repeat(1000)}]}]}});
        let mut output = json!({"kind":"foreground","exitCode":0,"timedOut":false,"aborted":false,"stdout":{"truncated":false},"stderr":{"truncated":false}});
        let mut ok = data.clone();
        observe(
            &config,
            &[],
            Tool::Shell,
            "bash",
            "{}",
            Some(&output),
            &mut ok,
        );
        assert_eq!(ok["meta"]["mutation"]["kind"], "full");
        output["stderr"]["truncated"] = json!(true);
        let mut row = data.clone();
        observe(
            &config,
            &[],
            Tool::Shell,
            "bash",
            "{}",
            Some(&output),
            &mut row,
        );
        assert_eq!(row, data);
        row["message"]["content"][0]["isError"] = json!(true);
        assert!(text(&row).is_none());
        row["message"]["content"][0]["isError"] = json!(false);
        row["message"]["content"][0]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"image"}));
        assert!(text(&row).is_none());
    }
}
