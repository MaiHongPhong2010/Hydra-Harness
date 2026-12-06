//! Compares semantic controls included in successive compact CEF snapshots.

use super::{Json, STATE, json};
use std::collections::BTreeMap;

const MAX_ITEMS: usize = 20;
const MAX_LABEL_CHARS: usize = 240;

struct Entry {
    id: i64,
    label: String,
    role: String,
    expanded: Option<bool>,
    states: Vec<(&'static str, &'static str)>,
}

impl Entry {
    fn line(&self) -> String {
        let mut line = self.label.clone();
        for (state, value) in &self.states {
            line.push_str(&format!(" ({state}={value})"));
        }
        line
    }

    fn surface(&self) -> bool {
        matches!(
            self.role.as_str(),
            "alert"
                | "alertdialog"
                | "button"
                | "checkbox"
                | "combobox"
                | "dialog"
                | "form"
                | "link"
                | "listbox"
                | "menu"
                | "menubar"
                | "menuitem"
                | "menuitemcheckbox"
                | "menuitemradio"
                | "option"
                | "radio"
                | "searchbox"
                | "slider"
                | "spinbutton"
                | "switch"
                | "tab"
                | "tabpanel"
                | "textbox"
                | "treeitem"
        )
    }
}

pub(super) struct Baseline {
    revision: u64,
    url: String,
    entries: Vec<Entry>,
    focused: Option<i64>,
}

impl Baseline {
    fn capture(output: &Json, nodes: &[Json]) -> Option<Self> {
        let revision = output["document"].as_u64()?;
        let url = output["url"].as_str()?.to_owned();
        let rendered: BTreeMap<i64, &str> = output["content"]
            .as_str()?
            .lines()
            .filter_map(|line| {
                let (index, _) = line.strip_prefix('[')?.split_once("] ")?;
                Some((index.parse().ok()?, line))
            })
            .collect();
        let mut focused = None;
        let entries = nodes
            .iter()
            .filter_map(|node| {
                let id = node["backendDOMNodeId"].as_i64()?;
                let label = rendered.get(&id)?.chars().take(MAX_LABEL_CHARS).collect();
                if node["ignored"] == true
                    || node["role"]["value"] == "StaticText"
                    || node["role"]["value"] == "InlineTextBox"
                {
                    return None;
                }
                let role = node["role"]["value"].as_str()?.to_owned();
                if attribute(node, "focused").and_then(Json::as_bool) == Some(true) {
                    focused = Some(id);
                }
                let expanded = attribute(node, "expanded").and_then(Json::as_bool);
                let states = ["expanded", "checked", "selected", "disabled", "invalid"]
                    .into_iter()
                    .filter_map(|name| Some((name, state_value(attribute(node, name)?)?)))
                    .collect();
                Some(Entry {
                    id,
                    label,
                    role,
                    expanded,
                    states,
                })
            })
            .collect();
        Some(Self {
            revision,
            url,
            entries,
            focused,
        })
    }

    fn diff(&self, previous: &Self) -> Option<Json> {
        if self.revision != previous.revision || self.url != previous.url {
            return None;
        }
        let before: BTreeMap<_, _> = previous
            .entries
            .iter()
            .map(|entry| (entry.id, entry))
            .collect();
        let after: BTreeMap<_, _> = self.entries.iter().map(|entry| (entry.id, entry)).collect();
        let shown: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| entry.surface() && !before.contains_key(&entry.id))
            .take(MAX_ITEMS)
            .map(Entry::line)
            .collect();
        let hidden: Vec<_> = previous
            .entries
            .iter()
            .filter(|entry| entry.surface() && !after.contains_key(&entry.id))
            .take(MAX_ITEMS)
            .map(|entry| &entry.label)
            .collect();
        let changed_pairs = self
            .entries
            .iter()
            .filter_map(|entry| Some((*before.get(&entry.id)?, entry)));
        let changed: Vec<_> = changed_pairs
            .clone()
            .filter(|(old, new)| {
                old.label != new.label || old.role != new.role || old.states != new.states
            })
            .take(MAX_ITEMS)
            .map(|(_, entry)| entry.line())
            .collect();
        let disclosure = |expanded| {
            changed_pairs
                .clone()
                .filter(|(old, new)| new.expanded == Some(expanded) && new.expanded != old.expanded)
                .take(MAX_ITEMS)
                .map(|(_, entry)| entry.line())
                .collect::<Vec<_>>()
        };
        let expanded = disclosure(true);
        let collapsed = disclosure(false);
        let focused = self
            .focused
            .filter(|_| previous.focused != self.focused)
            .and_then(|id| after.get(&id));
        if shown.is_empty()
            && hidden.is_empty()
            && changed.is_empty()
            && expanded.is_empty()
            && collapsed.is_empty()
            && focused.is_none()
        {
            return None;
        }
        let mut changes = json!({"shown":shown,"hidden":hidden,"changed":changed,"expanded":expanded,"collapsed":collapsed});
        if let Some(entry) = focused {
            changes["focused"] = json!(entry.line());
        }
        Some(changes)
    }
}

fn attribute<'a>(node: &'a Json, property: &str) -> Option<&'a Json> {
    node["properties"]
        .as_array()?
        .iter()
        .find(|entry| entry["name"] == property)
        .map(|entry| &entry["value"]["value"])
}

fn state_value(value: &Json) -> Option<&'static str> {
    match (value.as_bool(), value.as_str()) {
        (Some(true), _) | (_, Some("true")) => Some("true"),
        (Some(false), _) | (_, Some("false")) => Some("false"),
        (_, Some("mixed")) => Some("mixed"),
        (_, Some("grammar")) => Some("grammar"),
        (_, Some("spelling")) => Some("spelling"),
        _ => None,
    }
}

pub(super) fn record(tab_id: i32, output: &Json, nodes: &[Json]) -> Option<Json> {
    let baseline = (output["truncated"] != true)
        .then(|| Baseline::capture(output, nodes))
        .flatten();
    STATE.with_borrow_mut(|state| {
        if state.closing || state.agent_tab != Some(tab_id) {
            return None;
        }
        let tab = state.tabs.get_mut(&tab_id)?;
        if output["document"] != tab.document {
            return None;
        }
        let previous = std::mem::replace(&mut tab.ui_baseline, baseline);
        tab.ui_baseline.as_ref()?.diff(&previous?)
    })
}
