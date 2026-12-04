//! Bounded, read-only accessibility context alongside the DOM action indexes.
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_SOURCE_NODES: usize = 2000;
const MAX_LINES: usize = 80;
const MAX_TEXT_BYTES: usize = 4000;

fn text(value: &str, limit: usize) -> String {
    value.chars().filter(|character| !character.is_control()).take(limit).collect()
}

fn hidden(node: &Value) -> bool {
    node["properties"].as_array().is_some_and(|properties| properties.iter().any(|property|
        property["name"] == "hidden" && property["value"]["value"] == true))
        || node["ignoredReasons"].as_array().is_some_and(|reasons| reasons.iter().any(|reason|
            matches!(reason["name"].as_str(), Some("ariaHiddenElement" | "ariaHiddenSubtree" | "notRendered" | "notVisible" | "inertElement" | "inertSubtree"))))
}

fn states(node: &Value) -> String {
    node["properties"].as_array().into_iter().flatten().take(64).filter_map(|property| {
        let name = property["name"].as_str()?;
        if !matches!(name, "checked" | "disabled" | "expanded" | "selected" | "focused" | "required" | "readonly" | "modal" | "level") {
            return None;
        }
        let value = &property["value"]["value"];
        let value = if let Some(value) = value.as_bool() { value.to_string() }
            else if let Some(value) = value.as_u64().filter(|value| *value <= 100) { value.to_string() }
            else if value == "mixed" { "mixed".into() } else { return None; };
        Some(format!(" {name}={value}"))
    }).collect()
}

/// Project only the requested top document; AX nodes carry no actionable indexes.
pub(super) fn context(tree: &Value, frame: &str) -> Result<String, &'static str> {
    let source = tree["nodes"].as_array().ok_or("Accessibility nodes are unavailable")?;
    let root = source.iter().take(MAX_SOURCE_NODES).find(|node| node["role"]["value"] == "RootWebArea"
        && node["frameId"].as_str().is_none_or(|id| id == frame))
        .and_then(|node| node["nodeId"].as_str()).ok_or("The top accessibility document is unavailable")?;
    let nodes: HashMap<_, _> = source.iter().take(MAX_SOURCE_NODES)
        .filter_map(|node| Some((node["nodeId"].as_str()?, node))).collect();
    let mut output = String::from("Accessibility context (top document, read-only; use DOM indexes or browser_find for actions):\n");
    let mut stack = vec![(root, 0, String::new())];
    let mut seen = HashSet::new();
    let mut lines = 0;
    let mut truncated = source.len() > MAX_SOURCE_NODES;
    while let Some((id, depth, parent_name)) = stack.pop() {
        if !seen.insert(id) { continue; }
        let Some(node) = nodes.get(id) else { truncated = true; continue; };
        let role = node["role"]["value"].as_str().unwrap_or_default();
        if node["frameId"].as_str().is_some_and(|id| id != frame) || hidden(node)
            || matches!(role, "Iframe" | "IframePresentational") { continue; }
        let name = text(node["name"]["value"].as_str().unwrap_or_default(), 160);
        let readable = node["ignored"] != true && !matches!(role, "RootWebArea" | "InlineTextBox" | "generic" | "none" | "")
            && !(role == "StaticText" && name == parent_name)
            && (!name.is_empty() || matches!(role, "dialog" | "alert" | "status" | "table" | "row" | "list"));
        if readable {
            let line = format!("{}{}{}{}\n", "  ".repeat(depth.min(6)), text(role, 40),
                if name.is_empty() { String::new() } else { format!(" {}", serde_json::to_string(&name).expect("AX text serializes")) }, states(node));
            if lines >= MAX_LINES || output.len() + line.len() > MAX_TEXT_BYTES { truncated = true; break; }
            output.push_str(&line);
            lines += 1;
        }
        if let Some(children) = node["childIds"].as_array() {
            if depth >= 6 { truncated |= !children.is_empty(); continue; }
            let ancestor = if readable && !name.is_empty() { name } else { parent_name };
            let available = MAX_SOURCE_NODES.saturating_sub(seen.len() + stack.len());
            for child in children.iter().take(available).rev().filter_map(Value::as_str) {
                stack.push((child, depth + 1, ancestor.clone()));
            }
            truncated |= children.len() > available;
        }
    }
    if lines == 0 { output.push_str("No exposed content within the bounded accessibility tree.\n"); }
    if truncated { output.push_str("Accessibility context truncated; use browser_find for the needed region.\n"); }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_semantics_and_states_without_values_hidden_nodes_or_child_frames() {
        let tree = json!({"nodes":[
            {"nodeId":"root","role":{"value":"RootWebArea"},"frameId":"top","childIds":["heading","button","secret","hidden","frame","ignored"]},
            {"nodeId":"heading","role":{"value":"heading"},"name":{"value":"Orders"},"childIds":["text"],"properties":[{"name":"level","value":{"value":1}}]},
            {"nodeId":"text","role":{"value":"StaticText"},"name":{"value":"Orders"}},
            {"nodeId":"button","role":{"value":"button"},"name":{"value":"Submit"},"properties":[{"name":"disabled","value":{"value":true}}]},
            {"nodeId":"secret","role":{"value":"textbox"},"name":{"value":"Password"},"value":{"value":"must-not-leak"},"properties":[{"name":"valuetext","value":{"value":"must-not-leak"}}]},
            {"nodeId":"hidden","ignored":true,"ignoredReasons":[{"name":"ariaHiddenElement"}],"role":{"value":"generic"},"childIds":["hidden-text"]},
            {"nodeId":"hidden-text","role":{"value":"StaticText"},"name":{"value":"hidden-secret"}},
            {"nodeId":"frame","role":{"value":"RootWebArea"},"frameId":"other","name":{"value":"private-frame"},"childIds":["frame-text"]},
            {"nodeId":"frame-text","role":{"value":"StaticText"},"name":{"value":"frame-secret"}},
            {"nodeId":"ignored","ignored":true,"role":{"value":"button"},"name":{"value":"ignored-secret"}}
        ]});
        let output = context(&tree, "top").unwrap();
        assert!(output.contains("heading \"Orders\" level=1"));
        assert_eq!(output.matches("Orders").count(), 1);
        assert!(output.contains("button \"Submit\" disabled=true"));
        assert!(output.contains("textbox \"Password\""));
        for secret in ["must-not-leak", "hidden-secret", "frame-secret", "private-frame", "ignored-secret"] { assert!(!output.contains(secret)); }
        assert!(!output.contains("[ref="));
    }

    #[test]
    fn caps_large_unicode_trees_and_reports_partial_context() {
        let ids: Vec<_> = (0..100).map(|id| id.to_string()).collect();
        let mut nodes = vec![json!({"nodeId":"root","frameId":"top","role":{"value":"RootWebArea"},"childIds":ids})];
        for id in 0..100 { nodes.push(json!({"nodeId":id.to_string(),"role":{"value":"StaticText"},"name":{"value":"🦀".repeat(500)}})); }
        let output = context(&json!({"nodes":nodes}), "top").unwrap();
        assert!(output.len() < MAX_TEXT_BYTES + 100);
        assert!(output.contains("context truncated"));
    }

    #[test]
    fn rejects_unavailable_or_foreign_roots_and_handles_cycles() {
        assert!(context(&Value::Null, "top").is_err());
        assert!(context(&json!({"nodes":[{"nodeId":"root","frameId":"foreign","role":{"value":"RootWebArea"}}]}), "top").is_err());
        let output = context(&json!({"nodes":[{"nodeId":"root","frameId":"top","role":{"value":"RootWebArea"},"childIds":["root","missing"]}]}), "top").unwrap();
        assert!(output.contains("context truncated"));
    }
}
