//! Provider tool declarations and activation references derived from durable active snapshots.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Project complete ordered active schemas for `addition-only` or `in-history` routes.
pub(super) fn project(
    snapshots: &[(usize, &[Value])],
    mode: &str,
) -> (Vec<Value>, Vec<(usize, Vec<Value>)>) {
    let Some((_, first)) = snapshots.first() else {
        return (Vec::new(), Vec::new());
    };
    assert!(matches!(mode, "addition-only" | "in-history"));
    let mut previous = *first;
    let mut seen = definitions(first);
    let mut active = first.to_vec();
    let mut declarations = first.to_vec();
    let mut declared: HashSet<_> = first.iter().map(|tool| name(tool).to_owned()).collect();
    let mut offered = immediate(first);
    let mut updates = Vec::new();

    for (offset, tools) in &snapshots[1..] {
        if tools
            .iter()
            .any(|tool| seen.get(name(tool)).is_some_and(|before| *before != tool))
        {
            seen = definitions(tools);
            active = tools.to_vec();
            declarations = tools.to_vec();
            declared = tools.iter().map(|tool| name(tool).to_owned()).collect();
            offered = immediate(tools);
            updates.clear();
            previous = tools;
            continue;
        }
        let before: HashSet<_> = previous.iter().map(name).collect();
        let after: HashSet<_> = tools.iter().map(name).collect();
        let removed: Vec<_> = previous
            .iter()
            .map(name)
            .filter(|tool| !after.contains(tool))
            .collect();
        let added: Vec<_> = tools
            .iter()
            .filter(|tool| !before.contains(name(tool)))
            .collect();
        active.retain(|tool| after.contains(name(tool)));
        for tool in &added {
            seen.insert(name(tool), *tool);
            let mut available = (*tool).clone();
            available
                .as_object_mut()
                .expect("standardized tool schema")
                .remove("deferLoading");
            active.push(available);
        }
        if mode == "addition-only"
            && (!removed.is_empty() || previous.is_empty() && !added.is_empty())
        {
            declarations = active.clone();
            declared = declarations
                .iter()
                .map(|tool| name(tool).to_owned())
                .collect();
            offered = immediate(&declarations);
            updates.clear();
            previous = tools;
            continue;
        }

        let mut blocks = Vec::new();
        for tool in removed {
            if offered.remove(tool) {
                blocks.push(json!({"type":"tool-removal","toolName":tool}));
            }
        }
        for tool in added {
            if declared.insert(name(tool).to_owned()) {
                let mut declaration = tool.clone();
                declaration["deferLoading"] = json!(true);
                declarations.push(declaration);
            }
            if offered.insert(name(tool).to_owned()) {
                blocks.push(json!({"type":"tool-addition","toolName":name(tool)}));
            }
        }
        if !blocks.is_empty() {
            updates.push((*offset, blocks));
        }
        previous = tools;
    }
    (declarations, updates)
}

fn name(tool: &Value) -> &str {
    tool["name"]
        .as_str()
        .expect("standardized tool schema has a name")
}

fn definitions(tools: &[Value]) -> HashMap<&str, &Value> {
    tools.iter().map(|tool| (name(tool), tool)).collect()
}

fn immediate(tools: &[Value]) -> HashSet<String> {
    tools
        .iter()
        .filter(|tool| tool["deferLoading"] != true)
        .map(|tool| name(tool).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> Value {
        json!({"name":name,"description":format!("Use {name}"),"parameters":{"type":"object","properties":{}}})
    }

    fn block(kind: &str, name: &str) -> Value {
        json!({"type":kind,"toolName":name})
    }

    fn deferred(mut tool: Value) -> Value {
        tool["deferLoading"] = json!(true);
        tool
    }

    #[test]
    fn later_additions_keep_stable_declarations_and_exact_insertion_offsets() {
        let first = vec![tool("b"), tool("a")];
        let reordered = vec![tool("a"), tool("b")];
        let expanded = vec![tool("d"), tool("a"), tool("c"), tool("b")];
        for mode in ["addition-only", "in-history"] {
            let projected = project(&[(0, &first), (2, &reordered), (4, &expanded)], mode);
            assert_eq!(
                projected.0,
                vec![
                    tool("b"),
                    tool("a"),
                    deferred(tool("d")),
                    deferred(tool("c"))
                ]
            );
            assert_eq!(
                projected.1,
                vec![(
                    4,
                    vec![block("tool-addition", "d"), block("tool-addition", "c")]
                )]
            );
        }
    }

    #[test]
    fn in_history_removal_and_restoration_reuse_one_original_definition() {
        let first = vec![tool("a"), tool("b")];
        let removed = vec![tool("b")];
        let restored = vec![tool("b"), tool("a")];
        let projected = project(&[(0, &first), (1, &removed), (3, &restored)], "in-history");
        assert_eq!(projected.0, first);
        assert_eq!(
            projected.1,
            vec![
                (1, vec![block("tool-removal", "a")]),
                (3, vec![block("tool-addition", "a")])
            ]
        );
    }

    #[test]
    fn addition_only_removal_rebases_in_historical_active_order() {
        let first = vec![tool("a"), tool("b")];
        let added = vec![tool("c"), tool("b"), tool("a")];
        let removed = vec![tool("c"), tool("b")];
        let last = vec![tool("d"), tool("c"), tool("b")];
        let projected = project(
            &[(0, &first), (1, &added), (2, &removed), (3, &last)],
            "addition-only",
        );
        assert_eq!(projected.0, vec![tool("b"), tool("c"), deferred(tool("d"))]);
        assert_eq!(projected.1, vec![(3, vec![block("tool-addition", "d")])]);
    }

    #[test]
    fn first_addition_to_empty_and_removal_to_empty_rebase_addition_only() {
        let empty = Vec::new();
        let first = vec![tool("a")];
        let second = vec![tool("b")];
        let projected = project(
            &[(0, &empty), (2, &first), (3, &empty), (4, &second)],
            "addition-only",
        );
        assert_eq!(projected, (second, Vec::new()));
        let projected = project(&[(0, &empty), (2, &first)], "in-history");
        assert_eq!(
            projected,
            (
                vec![deferred(tool("a"))],
                vec![(2, vec![block("tool-addition", "a")])]
            )
        );
    }

    #[test]
    fn any_previously_declared_name_changing_definition_starts_a_new_series() {
        let first = vec![tool("a"), tool("b")];
        let removed = vec![tool("b")];
        let mut changed = tool("a");
        changed["parameters"]["required"] = json!(["path"]);
        let restored = vec![changed.clone(), tool("b")];
        let later = vec![changed.clone(), tool("b"), tool("c")];
        for mode in ["addition-only", "in-history"] {
            let projected = project(
                &[(0, &first), (1, &removed), (2, &restored), (3, &later)],
                mode,
            );
            assert_eq!(
                projected.0,
                vec![changed.clone(), tool("b"), deferred(tool("c"))]
            );
            assert_eq!(projected.1, vec![(3, vec![block("tool-addition", "c")])]);
        }
    }

    #[test]
    fn deferred_baseline_is_not_activated_by_unrelated_additions_or_rebases() {
        let first = vec![deferred(tool("a")), tool("b")];
        let expanded = vec![deferred(tool("a")), tool("b"), tool("c")];
        let removed = vec![deferred(tool("a")), tool("c")];
        let projected = project(
            &[(0, &first), (1, &expanded), (2, &removed)],
            "addition-only",
        );
        assert_eq!(projected.0, vec![deferred(tool("a")), tool("c")]);
        assert!(projected.1.is_empty());
    }
}
