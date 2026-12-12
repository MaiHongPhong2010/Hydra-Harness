//! Reconstruct the system and tool changes accepted by the selected conversation.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io, sync::Arc};

use super::{deepseek_tool_updates, model::Model, persona, session_log::invalid};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SystemSections {
    complete: bool,
    sections: Vec<Section>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Section {
    name: String,
    text: String,
}

impl SystemSections {
    pub fn capture(instructions: &[(&str, &str)], persona: Option<&persona::Rendered>) -> Self {
        let complete = persona.is_some_and(|persona| persona.complete);
        let mut sections = Self {
            complete,
            sections: Vec::new(),
        };
        if let Some(persona) = persona {
            sections.push(persona::PERSONA_PREFIX_SECTION, &persona.prefix);
        }
        if !complete {
            for &(name, text) in instructions {
                sections.push(name, text);
            }
            if let Some(persona) = persona {
                sections.push(persona::PERSONA_SUFFIX_SECTION, &persona.suffix);
            }
        }
        sections
    }

    fn push(&mut self, name: &str, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.sections.push(Section {
                name: name.to_owned(),
                text: text.to_owned(),
            });
        }
    }

    pub fn text(&self) -> String {
        self.sections
            .iter()
            .map(|section| section.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn delta(&self, next: &Self) -> Vec<Value> {
        if self == next {
            return Vec::new();
        }
        let mut content = Vec::new();
        let mut text = |text: &str| content.push(json!({"type":"text","text":text}));
        if self.complete != next.complete || next.complete {
            if !self.sections.is_empty() {
                text(if next.sections.is_empty() {
                    "From this point onward, none of the earlier system-prompt sections apply."
                } else if next.complete {
                    "From this point onward, the following complete system prompt replaces all earlier system-prompt sections."
                } else {
                    "From this point onward, the following system-prompt sections replace all earlier system-prompt sections."
                });
            }
            for section in &next.sections {
                text(&section.text);
            }
            return content;
        }
        for section in &next.sections {
            match self
                .sections
                .iter()
                .find(|prior| prior.name == section.name)
            {
                Some(prior) if prior.text == section.text => continue,
                Some(_) => text(&format!(
                    "The following replaces the earlier instructions from {}.",
                    section.name
                )),
                None => {}
            }
            text(&section.text);
        }
        for prior in &self.sections {
            if !next
                .sections
                .iter()
                .any(|section| section.name == prior.name)
            {
                text(&format!(
                    "The earlier instructions from {} no longer apply.",
                    prior.name
                ));
            }
        }
        content
    }
}

#[derive(Clone)]
struct Snapshot {
    after: usize,
    system: Arc<SystemSections>,
    tools: Arc<[Value]>,
}

#[derive(Clone, Default)]
pub(super) struct Timeline(Arc<Vec<Snapshot>>);

pub(super) struct Request {
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    pub system: Option<String>,
}

pub(super) fn supports_updates(model: &Model) -> bool {
    model.system_prompt_update.is_some() || model.tool_update.is_some()
}

impl Timeline {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn begin_series(&mut self) {
        *self = Self::default();
    }

    pub fn accept(&mut self, header: &Value, after: usize) -> io::Result<()> {
        let Some(sections) = header["config"]["nativeDeepSeek"].get("systemSections") else {
            return Ok(());
        };
        let system: SystemSections = serde_json::from_value(sections.clone())
            .map_err(|_| invalid("invalid DeepSeek system sections"))?;
        let mut names = std::collections::HashSet::new();
        if system.sections.iter().any(|section| {
            section.name.is_empty()
                || section.text.is_empty()
                || !names.insert(section.name.as_str())
        }) || system.text() != header["system"].as_str().unwrap_or_default()
        {
            return Err(invalid(
                "DeepSeek system sections disagree with the request header",
            ));
        }
        let tools = header["tools"]
            .as_array()
            .ok_or_else(|| invalid("invalid DeepSeek active tools"))?;
        names.clear();
        if tools.iter().any(|tool| {
            tool["name"]
                .as_str()
                .is_none_or(|name| name.is_empty() || !names.insert(name))
        }) {
            return Err(invalid("invalid DeepSeek active tool names"));
        }
        if self
            .0
            .last()
            .is_some_and(|last| *last.system == system && &*last.tools == tools.as_slice())
        {
            return Ok(());
        }
        let snapshot = Snapshot {
            after,
            system: Arc::new(system),
            tools: tools.clone().into(),
        };
        let snapshots = Arc::make_mut(&mut self.0);
        if let Some(last) = snapshots.last_mut().filter(|last| last.after == after) {
            *last = snapshot;
        } else {
            snapshots.push(snapshot);
        }
        Ok(())
    }

    /// Keep instruction positions when a visible result is replaced in place.
    pub fn replace_surface(&mut self, first: usize, last: usize) {
        if self.is_empty() || first == last {
            return;
        }
        let snapshots = Arc::make_mut(&mut self.0);
        for snapshot in snapshots
            .iter_mut()
            .filter(|snapshot| snapshot.after > first)
        {
            snapshot.after = (first + 1).max(snapshot.after.saturating_sub(last - first));
        }
        snapshots.dedup_by(|later, earlier| {
            if later.after == earlier.after {
                *earlier = later.clone();
                true
            } else {
                false
            }
        });
    }

    pub fn project(
        &self,
        model: &Model,
        mut messages: Vec<Value>,
        cuts: &[usize],
        tools: Vec<Value>,
        system: Option<String>,
    ) -> Request {
        let (Some(first), true) = (self.0.first(), supports_updates(model)) else {
            return Request {
                messages,
                tools,
                system,
            };
        };
        let mut snapshots = Vec::with_capacity(self.0.len());
        for snapshot in self.0.iter() {
            let Some(&offset) = cuts.get(snapshot.after) else {
                return Request {
                    messages,
                    tools,
                    system,
                };
            };
            if let Some((previous, state)) = snapshots.last_mut() {
                if *previous == offset {
                    *state = snapshot;
                    continue;
                }
            }
            snapshots.push((offset, snapshot));
        }
        let mut updates: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
        let system = if model.system_prompt_update == Some("in-history") {
            for pair in snapshots.windows(2) {
                let [(.., from), (offset, to)] = pair else {
                    unreachable!()
                };
                let content = from.system.delta(&to.system);
                if !content.is_empty() {
                    updates
                        .entry(*offset)
                        .or_default()
                        .push(json!({"role":"system","content":content}));
                }
            }
            let head = snapshots
                .first()
                .map_or(first, |(_, snapshot)| *snapshot)
                .system
                .text();
            (!head.is_empty()).then_some(head)
        } else {
            system
        };
        let tools = if let Some(mode) = model.tool_update {
            let active = snapshots
                .iter()
                .map(|(offset, snapshot)| (*offset, &*snapshot.tools))
                .collect::<Vec<_>>();
            let (tools, changes) = deepseek_tool_updates::project(&active, mode);
            for (offset, content) in changes {
                updates.entry(offset).or_default().push(developer(content));
            }
            tools
        } else {
            tools
        };
        for (offset, update) in updates.into_iter().rev() {
            messages.splice(offset..offset, update);
        }
        Request {
            messages,
            tools,
            system,
        }
    }
}

fn developer(content: Vec<Value>) -> Value {
    json!({"role":"developer","content":content})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(text: &str) -> Value {
        let sections = SystemSections::capture(&[("policy", text)], None);
        json!({"system":text,"tools":[],"config":{"nativeDeepSeek":{"systemSections":sections}}})
    }

    #[test]
    fn committing_the_same_boundary_retains_only_the_effective_snapshot() {
        let mut timeline = Timeline::default();
        timeline.accept(&header("first"), 1).unwrap();
        timeline.accept(&header("retry"), 1).unwrap();
        timeline.accept(&header("retry"), 3).unwrap();
        timeline.accept(&header("next"), 5).unwrap();
        assert_eq!(timeline.0.len(), 2);
        assert_eq!(timeline.0[0].system.text(), "retry");
        assert_eq!(timeline.0[1].after, 5);
        timeline.replace_surface(1, 3);
        assert_eq!(timeline.0[1].after, 3);
        timeline.begin_series();
        timeline.accept(&header("current"), 3).unwrap();
        assert_eq!(timeline.0.len(), 1);
        assert_eq!(timeline.0[0].system.text(), "current");
    }

    #[test]
    fn updates_preserve_unchanged_sections_and_withdraw_retired_guidance() {
        let initial = SystemSections::capture(&[("policy", "same"), ("retired", "old")], None);
        let next = SystemSections::capture(&[("policy", "same"), ("scope", "new")], None);
        assert_eq!(
            initial.delta(&next),
            json!([
                {"type":"text","text":"new"},
                {"type":"text","text":"The earlier instructions from retired no longer apply."}
            ])
            .as_array()
            .unwrap()
            .as_slice()
        );
        assert!(next.delta(&next).is_empty());
    }

    #[test]
    fn section_metadata_cannot_describe_different_prompt_bytes() {
        let mut invalid = header("captured");
        invalid["system"] = json!("unrecorded");
        assert!(Timeline::default().accept(&invalid, 1).is_err());
    }
}
