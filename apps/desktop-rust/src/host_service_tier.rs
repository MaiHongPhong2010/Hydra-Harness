//! Processing-tier preferences, adapter capability resolution and logged defaults.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io;

use super::model::Protocol;

pub(super) const NAMESPACE: &str = "llm-speed";

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Tier {
    #[default]
    Standard,
    Priority,
}

impl Tier {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Standard => "default",
            Self::Priority => "priority",
        }
    }

    pub fn schema() -> Value {
        json!({"type":"union","list":[{"type":"const","value":"standard"},{"type":"const","value":"priority"}]})
    }

    pub fn supported(protocol: Protocol) -> bool {
        matches!(protocol, Protocol::Responses | Protocol::Codex)
    }
}

#[derive(Clone, Default)]
pub(super) struct Resolved {
    pub effective: Option<Tier>,
    requested: Option<Tier>,
    from_default: bool,
}

impl Resolved {
    pub fn resolve(
        protocol: Protocol,
        explicit: Option<Tier>,
        preference: Tier,
    ) -> io::Result<Self> {
        let supported = Tier::supported(protocol);
        if explicit.is_some() && !supported {
            return Err(super::model_failure::new(
                "UNSUPPORTED_SERVICE_TIER",
                "the selected model does not support this processing tier",
            ));
        }
        let choice = explicit.unwrap_or(preference);
        let requested = (supported || choice == Tier::Priority).then_some(choice);
        Ok(Self {
            effective: supported.then_some(choice),
            requested,
            from_default: explicit.is_none() && requested.is_some(),
        })
    }

    pub fn header(&self, header: &mut Value) {
        if let Some(tier) = self.effective {
            header["config"]["serviceTier"] = json!(tier);
        }
        if let Some(tier) = self.requested {
            header["config"]["requestedServiceTier"] = json!(tier);
        }
        if self.from_default {
            if header.get("adapterDefaults").is_none() {
                header["adapterDefaults"] = json!({});
            }
            header["adapterDefaults"]["serviceTier"] = json!(true);
        }
    }
}

/// Validate processing metadata in complete durable headers before selecting a transcript version.
pub(super) fn validate_header(header: &Value) -> io::Result<()> {
    let config = &header["config"];
    for field in ["serviceTier", "requestedServiceTier"] {
        if let Some(value) = config.get(field) {
            serde_json::from_value::<Tier>(value.clone()).map_err(|_| {
                super::session_log::invalid("invalid processing tier in request header")
            })?;
        }
    }
    if let Some(marker) = header["adapterDefaults"].get("serviceTier") {
        if marker != true
            || config.get("serviceTier").is_none() && config.get("requestedServiceTier").is_none()
        {
            return Err(super::session_log::invalid(
                "processing-tier default marker requires a materialized tier",
            ));
        }
    }
    Ok(())
}

/// Explicit call settings survive route selection; materialized global defaults resolve afresh.
pub(super) fn explicit(header: Option<&Value>) -> Option<Tier> {
    let header = header?;
    if header["adapterDefaults"]["serviceTier"] == true {
        return None;
    }
    header["config"].get("serviceTier").map(|value| {
        serde_json::from_value(value.clone()).expect("validated durable processing tier")
    })
}
