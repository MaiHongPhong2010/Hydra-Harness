//! Bound Browser output and compare it with a complete observation retained in model context.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const PREFIX: &str = "Untrusted Browser observation:\n";
const FULL_CHARS: usize = 16_000;
const COMPACT_CHARS: usize = 4_000;

/// A full result can supply a baseline only while that result remains in model context.
pub fn baseline(text: &str) -> bool {
    parse(text).is_some_and(|value| complete(&value))
}

/// Mark only complete Browser states as recoverable context for the pruner.
pub fn metadata(text: &str, revision: u64) -> Option<Value> {
    let state = parse(text).filter(complete)?;
    Some(json!({"tabId":state["tabId"],"revision":revision,"hash":state["hash"]}))
}

/// Compact actions compare only against a complete result supplied by the current request owner.
pub fn render(
    action: Option<String>,
    mut state: Value,
    previous: Option<&str>,
    compact: bool,
) -> String {
    if !state.is_object() {
        return action.map_or_else(
            || "The Browser observation was not an object. Read the page again.".into(),
            |text| format!("{text}\nThe follow-up Browser observation was not an object. Read the page again."),
        );
    }
    let budget = if compact { COMPACT_CHARS } else { FULL_CHARS };
    let content = state["content"].as_str().unwrap_or_default().to_owned();
    let transport_truncated = state["truncated"] == true;
    let count = content.chars().count();
    let truncated = transport_truncated || count > budget;
    state["compact"] = compact.into();
    state["truncated"] = truncated.into();
    state["mode"] = "full".into();
    state["hash"] = digest(&content).into();
    for (field, limit) in [("content", budget), ("header", 2_000), ("title", 256)] {
        if let Some(text) = state[field].as_str() {
            state[field] = text.chars().take(limit).collect::<String>().into();
        }
    }
    if compact && !transport_truncated && count <= FULL_CHARS && state["settled"] == true {
        if let Some(previous) = previous
            .and_then(parse)
            .filter(|prior| same_document(prior, &state))
        {
            let mut complete = state.clone();
            complete["content"] = content.into();
            complete["truncated"] = false.into();
            if let Some(diff) = changes(&previous, &complete) {
                if diff.to_string().len() < state.to_string().len() {
                    state = diff;
                }
            }
        }
    }
    let notices = if state["truncated"] == true {
        "\nElement list truncated. Call browser_state for a full observation or narrow the target."
    } else if state["settled"] != true && state["inventoryOnly"] != true {
        "\nPage readiness timed out. This observation is transient. Read the page again before treating it as complete."
    } else {
        ""
    };
    format!(
        "{}{PREFIX}{state}{notices}",
        action.map_or_else(String::new, |text| format!("{text}\n"))
    )
}

fn parse(text: &str) -> Option<Value> {
    if text.starts_with("Untrusted Browser search result:") {
        return None;
    }
    let (_, json) = text.rsplit_once(PREFIX)?;
    let mut values = serde_json::Deserializer::from_str(json).into_iter::<Value>();
    values.next()?.ok()
}

fn complete(state: &Value) -> bool {
    state["mode"] == "full"
        && state["scoped"] != true
        && state["inventoryOnly"] != true
        && state["settled"] == true
        && state["truncated"] == false
        && state["tabId"].as_u64().is_some_and(|id| id > 0)
        && identity(state).is_some()
        && state["content"].as_str().is_some_and(|text| {
            text.chars().count() <= FULL_CHARS
                && state["hash"].as_str() == Some(digest(text).as_str())
        })
}

fn identity(state: &Value) -> Option<String> {
    if let Some(fingerprint) = state["snapshotFingerprint"]
        .as_str()
        .filter(|value| !value.is_empty())
    {
        return Some(format!("fingerprint:{fingerprint}"));
    }
    state["document"]
        .as_u64()
        .filter(|id| *id > 0)
        .map(|id| format!("document:{id}"))
}

fn same_document(previous: &Value, state: &Value) -> bool {
    complete(previous)
        && identity(previous) == identity(state)
        && previous["tabId"] == state["tabId"]
        && previous["url"].as_str().is_some_and(|url| !url.is_empty())
        && previous["url"] == state["url"]
}

fn digest(content: &str) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(content.as_bytes()) {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    hex
}

fn index(line: &str) -> Option<u64> {
    let line = line.trim_start_matches([' ', '\t', '*']);
    line.strip_prefix('[')?.split_once(']')?.0.parse().ok()
}

fn changes(previous: &Value, state: &Value) -> Option<Value> {
    let before = previous["content"].as_str()?.lines().collect::<Vec<_>>();
    let after = state["content"].as_str()?.lines().collect::<Vec<_>>();
    let before_set = before.iter().copied().collect::<HashSet<_>>();
    let after_set = after.iter().copied().collect::<HashSet<_>>();
    if before_set.len() != before.len() || after_set.len() != after.len() {
        return None;
    }
    let shared_before = before
        .iter()
        .filter(|line| after_set.contains(**line))
        .collect::<Vec<_>>();
    let shared_after = after
        .iter()
        .filter(|line| before_set.contains(**line))
        .collect::<Vec<_>>();
    if shared_before != shared_after {
        return None;
    }
    let before_indexes = before
        .iter()
        .filter_map(|line| index(line).map(|id| (id, *line)))
        .collect::<HashMap<_, _>>();
    let after_indexes = after
        .iter()
        .filter_map(|line| index(line).map(|id| (id, *line)))
        .collect::<HashMap<_, _>>();
    if before_indexes.len() != before.iter().filter(|line| index(line).is_some()).count()
        || after_indexes.len() != after.iter().filter(|line| index(line).is_some()).count()
    {
        return None;
    }
    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    for line in &after {
        if before_set.contains(line) {
            continue;
        }
        if index(line).is_some_and(|id| before_indexes.contains_key(&id)) {
            changed.push(*line);
        } else {
            added.push(*line);
        }
    }
    for line in &before {
        if !after_set.contains(line)
            && !index(line).is_some_and(|id| after_indexes.contains_key(&id))
        {
            removed.push(*line);
        }
    }
    if added.len() + changed.len() + removed.len() > 20 {
        return None;
    }
    if added
        .iter()
        .chain(&changed)
        .chain(&removed)
        .map(|line| line.chars().count())
        .sum::<usize>()
        > COMPACT_CHARS
    {
        return None;
    }
    let mut result = state.clone();
    // The full result is retained. Repeat volatile page details only when they change.
    for field in ["header", "footer", "title", "tabs"] {
        if previous[field] == state[field] {
            result.as_object_mut()?.remove(field);
        }
    }
    result["mode"] = "diff".into();
    result["baseHash"] = previous["hash"].clone();
    result["content"] = "".into();
    result["added"] = json!(added);
    result["changed"] = json!(changed);
    result["removed"] = json!(removed);
    result["unchanged"] = (before == after).into();
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(content: &str) -> Value {
        json!({"tabId":1,"activeTabId":1,"url":"https://fixture.test/","document":1,
            "title":"Fixture","content":content,"header":"Header","footer":"", "settled":true,
            "tabs":[{"id":1,"url":"https://fixture.test/","title":"Fixture"}]})
    }

    fn controls() -> String {
        (1..=50)
            .map(|index| format!("[{index}]<button> Control {index}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn deltas_include_new_page_text_and_tab_changes_without_repeating_static_details() {
        let before = state(&controls());
        let previous = render(None, before.clone(), None, false);
        let mut after = before;
        after["tabs"][0]["title"] = "Updated".into();
        after["header"] = "Changed document text".into();
        let delta = parse(&render(None, after, Some(&previous), true)).unwrap();
        assert_eq!(delta["mode"], "diff");
        assert_eq!(delta["tabs"][0]["title"], "Updated");
        assert_eq!(delta["header"], "Changed document text");
        assert!(delta.get("title").is_none() && delta.get("footer").is_none());
    }

    #[test]
    fn retained_full_observation_allows_a_small_delta_with_original_indexes() {
        let before = controls();
        let after = before.replace("[7]<button> Control 7", "[7]<button> Confirmed");
        let previous = render(None, state(&before), None, false);
        assert!(baseline(&previous));
        let result = parse(&render(
            Some("Clicked element".into()),
            state(&after),
            Some(&previous),
            true,
        ))
        .unwrap();
        assert_eq!(result["mode"], "diff");
        assert_eq!(result["changed"], json!(["[7]<button> Confirmed"]));
        assert_eq!(result["baseHash"], digest(&before));
        assert_eq!(result["hash"], digest(&after));
        assert_eq!(result["unchanged"], false);
    }

    #[test]
    fn a_large_complete_page_can_return_a_small_delta_inside_the_compact_allowance() {
        let before = (1..=250)
            .map(|index| format!("[{index}]<button> Control {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(before.chars().count() > COMPACT_CHARS);
        let after = before.replace("[7]<button> Control 7", "[7]<button> Confirmed");
        let previous = render(None, state(&before), None, false);
        let result = parse(&render(None, state(&after), Some(&previous), true)).unwrap();
        assert_eq!(result["mode"], "diff");
        assert_eq!(result["truncated"], false);
        assert_eq!(result["changed"], json!(["[7]<button> Confirmed"]));
    }

    #[test]
    fn inventory_and_scoped_results_cannot_replace_a_page_baseline() {
        for field in ["scoped", "inventoryOnly"] {
            let mut data = state(&controls());
            data[field] = true.into();
            let text = render(None, data, None, false);
            assert!(!baseline(&text));
            assert!(metadata(&text, 1).is_none());
        }
        let full = render(None, state(&controls()), None, false);
        assert!(metadata(&format!("Untrusted Browser search result:\n{full}"), 1).is_none());
    }

    #[test]
    fn malformed_observation_returns_an_error_without_a_reusable_baseline() {
        for state in [Value::Null, json!(1), json!("not an object"), json!([])] {
            let result = render(Some("Clicked".into()), state, None, true);
            assert!(
                result.starts_with("Clicked\nThe follow-up Browser observation was not an object.")
            );
            assert!(!baseline(&result));
        }
    }

    #[test]
    fn an_unchanged_page_uses_a_retained_baseline_and_a_missing_baseline_restores_content() {
        let content = controls();
        let previous = render(None, state(&content), None, false);
        let diff = render(None, state(&content), Some(&previous), true);
        assert_eq!(parse(&diff).unwrap()["unchanged"], true);
        assert!(!baseline(&diff));
        let restored = parse(&render(None, state(&content), None, true)).unwrap();
        assert_eq!(restored["mode"], "full");
        assert_eq!(restored["content"], content);
        let after_diff = parse(&render(None, state(&content), Some(&diff), true)).unwrap();
        assert_eq!(after_diff["mode"], "full");
    }

    #[test]
    fn navigation_and_tab_or_document_changes_never_reuse_old_references() {
        let content = controls();
        let previous = render(None, state(&content), None, false);
        for (field, changed) in [
            ("tabId", json!(2)),
            ("document", json!(2)),
            ("url", json!("https://other.test/")),
            ("settled", json!(false)),
            ("truncated", json!(true)),
        ] {
            let mut next = state(&content);
            next[field] = changed;
            assert_eq!(
                parse(&render(None, next, Some(&previous), true)).unwrap()["mode"],
                "full",
                "{field}"
            );
        }
        assert_eq!(
            parse(&render(None, state(&content), Some(&previous), false)).unwrap()["mode"],
            "full"
        );
    }

    #[test]
    fn connection_fingerprints_take_precedence_over_equal_document_numbers() {
        let content = controls();
        let mut first = state(&content);
        first["snapshotFingerprint"] = "connection-one:1".into();
        let previous = render(None, first, None, false);
        let mut next = state(&content);
        next["snapshotFingerprint"] = "connection-two:1".into();
        assert_eq!(
            parse(&render(None, next, Some(&previous), true)).unwrap()["mode"],
            "full"
        );
    }

    #[test]
    fn absent_document_identity_and_incomplete_or_malformed_baselines_restore_full_output() {
        let content = controls();
        let previous = render(None, state(&content), None, false);
        let mut next = state(&content);
        next.as_object_mut().unwrap().remove("document");
        assert_eq!(
            parse(&render(None, next, Some(&previous), true)).unwrap()["mode"],
            "full"
        );
        for value in [
            "not JSON".to_owned(),
            format!("{PREFIX}null"),
            previous.replace("\"truncated\":false", "\"truncated\":true"),
            previous.replace("\"settled\":true", "\"settled\":false"),
            previous.replace("Control 7", "Old 7"),
        ] {
            assert!(!baseline(&value));
            assert_eq!(
                parse(&render(None, state(&content), Some(&value), true)).unwrap()["mode"],
                "full"
            );
        }
    }

    #[test]
    fn a_reordered_or_ambiguous_element_list_returns_a_complete_snapshot() {
        let content = controls();
        let previous = render(None, state(&content), None, false);
        let mut lines = content.lines().collect::<Vec<_>>();
        lines.swap(0, 1);
        for next in [
            lines.join("\n"),
            format!("{content}\n[7]<button> Duplicate"),
            format!("{content}\n[7]<button> Control 7"),
        ] {
            assert_eq!(
                parse(&render(None, state(&next), Some(&previous), true)).unwrap()["mode"],
                "full"
            );
        }
    }

    #[test]
    fn inserted_and_removed_controls_are_reported_without_renumbering_other_controls() {
        let before = controls();
        let after = before.replace("[7]<button> Control 7", "[77]<button> Replacement");
        let previous = render(None, state(&before), None, false);
        let result = parse(&render(None, state(&after), Some(&previous), true)).unwrap();
        assert_eq!(result["added"], json!(["[77]<button> Replacement"]));
        assert_eq!(result["removed"], json!(["[7]<button> Control 7"]));
        assert_eq!(result["changed"], json!([]));
    }

    #[test]
    fn bounded_unicode_observations_never_become_reusable_baselines() {
        let content = "界".repeat(20_000);
        let full = render(None, state(&content), None, false);
        let compact = render(None, state(&content), Some(&full), true);
        assert_eq!(
            parse(&full).unwrap()["content"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            FULL_CHARS
        );
        assert_eq!(
            parse(&compact).unwrap()["content"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            COMPACT_CHARS
        );
        assert!(!baseline(&full));
        assert!(!baseline(&compact));
        assert!(full.ends_with("Element list truncated. Call browser_state for a full observation or narrow the target."));
    }

    #[test]
    fn large_diffs_and_smaller_full_results_keep_the_full_snapshot() {
        let content = controls();
        let previous = render(None, state(&content), None, false);
        let next = content.replace("Control", "Renamed");
        assert_eq!(
            parse(&render(None, state(&next), Some(&previous), true)).unwrap()["mode"],
            "full"
        );
        let small = "[1]<button> OK";
        let previous = render(None, state(small), None, false);
        assert_eq!(
            parse(&render(None, state(small), Some(&previous), true)).unwrap()["mode"],
            "full"
        );
    }
}
