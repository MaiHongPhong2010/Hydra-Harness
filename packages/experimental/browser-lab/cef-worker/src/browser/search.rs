//! Selects bounded accessibility context for a search in one assigned document.

use super::{Json, Reply, json, regex_matcher};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_SCAN_NODES: usize = 12_000;
const MAX_MATCHES: usize = 24;
const MAX_CONTEXT_CHILDREN: usize = 8;
const MAX_ANCESTORS: usize = 12;
const MAX_LABEL_CHARS: usize = 1_024;

pub(super) enum Search {
    Text(String),
    Regex(String),
}

impl Search {
    pub(super) fn parse(text: Option<&str>, regex: Option<&str>) -> Result<Self, String> {
        match (text, regex) {
            (Some(text), None) if !text.trim().is_empty() && text.len() <= 2_048 => {
                Ok(Self::Text(text.to_lowercase()))
            }
            (None, Some(pattern)) => {
                regex_matcher::validate(pattern).map(|()| Self::Regex(pattern.to_owned()))
            }
            _ => Err(
                "Provide exactly one non-empty Browser search text or regular expression".into(),
            ),
        }
    }
}

/// Only suppress a repeated static label when its own parent supplies the text.
/// Distinct controls may share a name and still require separate references.
pub(super) fn visible_label<'a>(node: &'a Json, by_id: &BTreeMap<&str, &Json>) -> Option<&'a str> {
    let name = node["name"]["value"].as_str()?;
    let role = node["role"]["value"].as_str()?;
    if node["ignored"] == true || role == "InlineTextBox" || name.trim().is_empty() {
        return None;
    }
    let parent = node["parentId"].as_str().and_then(|id| by_id.get(id));
    if role == "StaticText"
        && parent.is_some_and(|parent| {
            parent["ignored"] != true && parent["name"]["value"] == name
        })
    {
        return None;
    }
    Some(name)
}

pub(super) fn project(
    tab: i32,
    search: Search,
    mut nodes: Vec<Json>,
    mut output: Json,
    done: Reply,
) {
    let mut truncated = nodes.len() > MAX_SCAN_NODES;
    nodes.truncate(MAX_SCAN_NODES);
    let by_id: BTreeMap<_, _> = nodes
        .iter()
        .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
        .collect();
    let mut subjects: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| {
            let name = visible_label(node, &by_id)?;
            let mut chars = name.chars();
            let label: String = chars.by_ref().take(MAX_LABEL_CHARS).collect();
            truncated |= chars.next().is_some();
            Some((index, label))
        })
        .collect();
    if matches!(search, Search::Regex(_)) && subjects.len() > regex_matcher::MAX_SUBJECTS {
        subjects.truncate(regex_matcher::MAX_SUBJECTS);
        truncated = true;
    }
    let finish = move |matches: Result<Vec<usize>, String>| {
        done(matches.map(|matches| {
            output["matches"] = json!(matches.len());
            output["truncated"] = json!(truncated || matches.len() > MAX_MATCHES);
            output["nodes"] = snapshot(&nodes, &matches[..matches.len().min(MAX_MATCHES)]);
            output
        }));
    };
    match search {
        Search::Text(needle) => finish(Ok(subjects
            .into_iter()
            .filter_map(|(index, text)| text.to_lowercase().contains(&needle).then_some(index))
            .collect())),
        Search::Regex(pattern) => {
            let (indices, labels): (Vec<_>, Vec<_>) = subjects.into_iter().unzip();
            regex_matcher::evaluate(
                tab,
                &pattern,
                labels,
                Box::new(move |matches| {
                    finish(matches.map(|hits| hits.into_iter().map(|hit| indices[hit]).collect()));
                }),
            );
        }
    }
}

fn snapshot(nodes: &[Json], matches: &[usize]) -> Json {
    if matches.is_empty() {
        return json!([]);
    }
    let by_id: BTreeMap<_, _> = nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| Some((node["nodeId"].as_str()?, index)))
        .collect();
    let children = |index: usize| {
        nodes[index]["childIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|child| by_id.get(child.as_str()?).copied())
    };
    let mut parents = vec![None; nodes.len()];
    for index in 0..nodes.len() {
        for child in children(index) {
            parents[child] = Some(index);
        }
    }
    let mut keep = BTreeSet::new();
    for &hit in matches {
        keep.insert(hit);
        let mut next = parents[hit];
        for _ in 0..MAX_ANCESTORS {
            let Some(parent) = next else {
                break;
            };
            keep.insert(parent);
            next = parents[parent];
        }
        let mut descendants: VecDeque<_> = children(hit).take(MAX_CONTEXT_CHILDREN).collect();
        for _ in 0..MAX_CONTEXT_CHILDREN {
            let Some(child) = descendants.pop_front() else {
                break;
            };
            keep.insert(child);
            descendants.extend(
                children(child).take(MAX_CONTEXT_CHILDREN.saturating_sub(descendants.len())),
            );
        }
    }
    Json::Array(keep.iter().map(|&index| {
        let node = &nodes[index];
        let child_ids: Vec<_> = children(index).filter(|child| keep.contains(child))
            .map(|child| &nodes[child]["nodeId"]).collect();
        let properties: Vec<_> = node["properties"].as_array().into_iter().flatten().filter(|prop| {
            matches!(prop["name"].as_str(), Some("checked" | "disabled" | "expanded" | "focused" | "invalid" | "selected"))
        }).collect();
        let name: String = node["name"]["value"].as_str().unwrap_or_default().chars().take(MAX_LABEL_CHARS).collect();
        json!({"nodeId":node["nodeId"],"backendDOMNodeId":node["backendDOMNodeId"],"role":node["role"],
            "name":{"value":name},"ignored":node["ignored"],"childIds":child_ids,"properties":properties,
            "matched":matches.contains(&index)})
    }).collect())
}
