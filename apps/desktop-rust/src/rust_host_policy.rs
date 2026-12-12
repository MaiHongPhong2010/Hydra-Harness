//! Resolve and project the session's durable permission events.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Preset {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Approval {
    Ask,
    Never,
}

impl Approval {
    pub fn model_instruction(self) -> &'static str {
        match self {
            Self::Ask => "The user can approve external MCP tool calls one at a time in this chat.",
            Self::Never => "This session rejects external MCP tool calls that require approval.",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Policy {
    selected: Option<Preset>,
    sandbox: Preset,
    approval: Approval,
}

impl Preset {
    const OPTIONS: [Self; 3] = [Self::ReadOnly, Self::WorkspaceWrite, Self::DangerFullAccess];

    pub fn parse(name: &str) -> Option<Self> {
        Self::OPTIONS
            .into_iter()
            .find(|preset| preset.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::DangerFullAccess => "danger-full-access",
        }
    }

    pub fn composition_default() -> Self {
        std::env::var("HYDRA_PERMISSION_MODE")
            .ok()
            .as_deref()
            .and_then(Self::parse)
            .unwrap_or(Self::WorkspaceWrite)
    }

    pub fn approval(self) -> Approval {
        match self {
            Self::ReadOnly | Self::WorkspaceWrite => Approval::Ask,
            Self::DangerFullAccess => Approval::Never,
        }
    }

    pub fn schema() -> Value {
        json!({"type":"union","list":Self::OPTIONS.map(|preset|
            json!({"type":"const","value":preset.name()}))})
    }

    pub fn events(self, origin: &str) -> [(&'static str, Value); 3] {
        [
            ("permission/preset", json!({"preset":self,"origin":origin})),
            ("sandbox/mode", json!({"mode":self})),
            ("approval/policy", json!({"policy":self.approval()})),
        ]
    }

    pub fn available_names() -> String {
        Self::OPTIONS.map(Self::name).join(", ")
    }
}

impl Policy {
    pub fn initial(preset: Preset) -> Self {
        Self {
            selected: Some(preset),
            sandbox: preset,
            approval: preset.approval(),
        }
    }

    pub fn fold(events: &[Value], baseline: Preset) -> Self {
        let mut policy = Self::initial(baseline);
        for event in events {
            policy.apply(event);
        }
        policy
    }

    /// Apply one session event to the values used at dispatch and in the selector.
    pub fn apply(&mut self, event: &Value) -> bool {
        let previous = *self;
        let data = &event["data"];
        match event["type"].as_str() {
            Some("permission/preset") => {
                self.selected = data["preset"].as_str().and_then(Preset::parse);
            }
            Some("sandbox/mode") => {
                if let Some(sandbox) = data["mode"].as_str().and_then(Preset::parse) {
                    self.sandbox = sandbox;
                }
            }
            Some("approval/policy") => {
                self.approval = if data["policy"] == "ask" {
                    Approval::Ask
                } else {
                    Approval::Never
                };
            }
            _ => {}
        }
        *self != previous
    }

    pub fn approval(self) -> Approval {
        self.approval
    }

    pub fn sandbox(self) -> Preset {
        self.sandbox
    }

    pub fn may_write_workspace(self) -> bool {
        self.sandbox != Preset::ReadOnly
    }

    pub fn may_browse_automatically(self) -> bool {
        self.sandbox == Preset::DangerFullAccess && self.approval == Approval::Never
    }

    pub fn preset(self) -> Option<Preset> {
        let matches = |preset: Preset| preset == self.sandbox && preset.approval() == self.approval;
        self.selected
            .filter(|preset| matches(*preset))
            .or_else(|| Preset::OPTIONS.into_iter().find(|preset| matches(*preset)))
    }

    pub fn projection(self) -> Value {
        let current = self.preset().map_or("custom", Preset::name);
        let mut options = Preset::OPTIONS
            .map(|preset| json!({"value":preset,"name":preset}))
            .to_vec();
        if current == "custom" {
            options.push(json!({"value":"custom","name":"Custom",
                "description":"Current sandbox and approval settings do not match a preset."}));
        }
        json!({"options":options,"currentValue":current})
    }

    pub fn changes(self, target: Preset) -> impl Iterator<Item = (&'static str, Value)> {
        target
            .events("selection")
            .into_iter()
            .zip([
                self.preset() != Some(target),
                self.sandbox != target,
                self.approval != target.approval(),
            ])
            .filter_map(|(row, changed)| changed.then_some(row))
    }
}
