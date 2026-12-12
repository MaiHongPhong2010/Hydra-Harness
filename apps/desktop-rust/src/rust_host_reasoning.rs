//! Exact-model reasoning offers, explicit defaults and resolved provider parameters.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io};

use super::model::Protocol;

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub(super) enum Level {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Level {
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Xhigh,
        Self::Max,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Minimal => "Minimal",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Xhigh => "Xhigh",
            Self::Max => "Max",
        }
    }

    pub fn schema() -> Value {
        json!({"type":"union","list":Self::ALL.map(|level|json!({"type":"const","value":level.id()}))})
    }
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub(super) enum Offers {
    Disabled(bool),
    Levels(BTreeMap<Level, Option<String>>),
}

impl Default for Offers {
    fn default() -> Self {
        Self::Disabled(false)
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(super) struct Budgets {
    minimal: u64,
    low: u64,
    medium: u64,
    high: u64,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            minimal: 1024,
            low: 2048,
            medium: 8192,
            high: 16384,
        }
    }
}

impl Budgets {
    fn get(self, level: Level) -> u64 {
        match level {
            Level::Minimal => self.minimal,
            Level::Low => self.low,
            Level::Medium => self.medium,
            Level::High | Level::Xhigh | Level::Max => self.high,
            Level::Off => 0,
        }
    }

    pub fn schema() -> Value {
        let defaults = serde_json::to_value(Self::default()).expect("budget defaults");
        let fields = ["minimal","low","medium","high"].into_iter()
            .map(|level|(level.to_owned(),json!({"type":"number","min":1024,"max":MAX_SAFE_INTEGER,"step":1,"default":defaults[level]})))
            .collect::<serde_json::Map<_,_>>();
        json!({"type":"object","dict":fields})
    }
}

#[derive(Clone, Default)]
pub(super) struct Policy {
    offers: Offers,
    default: Option<Level>,
    budgets: Budgets,
    adaptive: bool,
}

#[derive(Clone)]
pub(super) struct Resolved {
    pub level: Level,
    pub parameters: Value,
    pub from_default: bool,
}

impl Policy {
    /// A deployment lock may advertise off as its only supported request value.
    pub fn locked_off() -> Self {
        Self {
            offers: Offers::Levels(BTreeMap::from([(Level::Off, None)])),
            default: Some(Level::Off),
            ..Self::default()
        }
    }

    pub fn new(
        protocol: Protocol,
        offers: &Offers,
        default: Option<Level>,
        budgets: Option<Budgets>,
        adaptive: Option<bool>,
        cap: Option<u64>,
    ) -> Result<Self, &'static str> {
        if protocol != Protocol::Anthropic && (budgets.is_some() || adaptive.is_some()) {
            return Err("thinkingBudgets and forceAdaptiveThinking require Anthropic Messages");
        }
        let explicit_budgets = budgets.is_some();
        let mut policy = Self {
            offers: offers.clone(),
            default,
            budgets: budgets.unwrap_or_default(),
            adaptive: adaptive.unwrap_or(false),
        };
        if [Level::Minimal, Level::Low, Level::Medium, Level::High]
            .iter()
            .any(|level| !(1024..=MAX_SAFE_INTEGER).contains(&policy.budgets.get(*level)))
        {
            return Err("thinking budgets must be integer token counts of at least 1024");
        }
        let entries = match &policy.offers {
            Offers::Disabled(false) => return Ok(policy),
            Offers::Disabled(true) => {
                return Err("reasoningEfforts must be false or a level-to-wire-value mapping")
            }
            Offers::Levels(entries) if !entries.is_empty() => entries,
            Offers::Levels(_) => return Err("reasoningEfforts must offer at least one level"),
        };
        if entries.len() == 1 && entries.get(&Level::Off) == Some(&None) {
            return Err("an off-only reasoning mapping requires an explicit wire value");
        }
        for (level, wire) in entries {
            match wire {
                None if *level != Level::Off => {
                    return Err("only off may have a null reasoning wire value")
                }
                Some(wire) if wire.is_empty() => {
                    return Err("reasoning wire values must be nonempty")
                }
                _ => {}
            }
            if protocol == Protocol::Anthropic {
                if *level == Level::Off {
                    if wire.as_deref().is_some_and(|wire| wire != "disabled") {
                        return Err("Anthropic off uses null or disabled");
                    }
                } else if !policy.adaptive {
                    if wire.as_deref() != Some(level.id()) {
                        return Err("budget-based Anthropic levels use their canonical wire names");
                    }
                    // Unselected built-in levels may exceed a small model's capacity.
                    // Explicit budgets and the configured default must fit at load.
                    if explicit_budgets || default == Some(*level) {
                        policy
                            .resolve(protocol, Some(level.id()), cap)
                            .map_err(|_| {
                                "thinking budget must be smaller than the model output cap"
                            })?;
                    }
                }
            }
        }
        if protocol == Protocol::Anthropic && !policy.adaptive && !explicit_budgets {
            if let Offers::Levels(entries) = &mut policy.offers {
                entries.retain(|level, _| {
                    *level == Level::Off || cap.is_some_and(|cap| policy.budgets.get(*level) < cap)
                });
                if entries.is_empty() {
                    policy.offers = Offers::Disabled(false);
                }
            }
        }
        if let Offers::Levels(entries) = &policy.offers {
            if entries.len() == 1 && entries.contains_key(&Level::Off) && policy.default.is_none() {
                policy.default = Some(Level::Off);
            }
        }
        Ok(policy)
    }

    pub fn is_reasoning(&self) -> bool {
        matches!(self.offers, Offers::Levels(_))
    }

    pub fn metadata(&self) -> Option<Value> {
        let Offers::Levels(entries) = &self.offers else {
            return None;
        };
        let mut value = json!({"efforts":entries.keys().map(|level|json!({"id":level.id(),"name":level.name()})).collect::<Vec<_>>()});
        if let Some(default) = self.default.filter(|level| entries.contains_key(level)) {
            value["defaultEffort"] = json!(default);
        }
        Some(value)
    }

    pub fn resolve(
        &self,
        protocol: Protocol,
        requested: Option<&str>,
        cap: Option<u64>,
    ) -> io::Result<Option<Resolved>> {
        let from_default = requested.is_none();
        let level = match requested {
            Some(id) => Some(
                Level::ALL
                    .into_iter()
                    .find(|level| level.id() == id)
                    .ok_or_else(unsupported)?,
            ),
            None => self.default,
        };
        let Some(level) = level else {
            return Ok(None);
        };
        let Offers::Levels(entries) = &self.offers else {
            return Err(unsupported());
        };
        let wire = entries.get(&level).ok_or_else(unsupported)?;
        let parameters = match protocol {
            Protocol::Completions => wire
                .as_ref()
                .map_or_else(|| json!({}), |wire| json!({"reasoning_effort":wire})),
            Protocol::Responses => wire
                .as_ref()
                .map_or_else(|| json!({}), |wire| json!({"reasoning":{"effort":wire}})),
            Protocol::Codex => wire.as_ref().map_or_else(
                || json!({}),
                |wire| json!({"reasoning":{"effort":wire,"summary":"auto"}}),
            ),
            Protocol::DeepSeekMessages if level == Level::Off => {
                json!({"thinking":{"type":"disabled"}})
            }
            Protocol::DeepSeekMessages => {
                json!({"thinking":{"type":"enabled"},"output_config":{"effort":wire}})
            }
            Protocol::Anthropic if level == Level::Off => json!({"thinking":{"type":"disabled"}}),
            Protocol::Anthropic if self.adaptive => {
                json!({"thinking":{"type":"adaptive"},"output_config":{"effort":wire}})
            }
            Protocol::Anthropic => {
                let budget = self.budgets.get(level);
                if cap.is_none_or(|cap| budget >= cap) {
                    return Err(io::Error::other(
                        "thinking budget must be smaller than the effective output cap",
                    ));
                }
                json!({"thinking":{"type":"enabled","budget_tokens":budget}})
            }
        };
        Ok(Some(Resolved {
            level,
            parameters,
            from_default,
        }))
    }

    /// Resolve auxiliary title effort and the adapter's effective output cap.
    pub fn title(
        &self,
        protocol: Protocol,
        requested_cap: u64,
        capacity: Option<u64>,
    ) -> io::Result<(Resolved, u64)> {
        let entries = match &self.offers {
            Offers::Levels(entries) => Some(entries),
            Offers::Disabled(_) => None,
        };
        let level = match entries {
            None => Level::Off,
            Some(entries) if entries.contains_key(&Level::Off) => Level::Off,
            Some(entries) if entries.contains_key(&Level::Minimal) => Level::Minimal,
            _ => {
                return Err(super::model_failure::new(
                    "UNSUPPORTED_REASONING_EFFORT",
                    "the title model must support off or minimal reasoning",
                ))
            }
        };
        let mut cap = requested_cap;
        let mut budget = None;
        if protocol == Protocol::Anthropic && level == Level::Minimal && !self.adaptive {
            let thinking = self.budgets.get(level);
            cap = requested_cap.saturating_add(thinking);
            if let Some(capacity) = capacity {
                cap = cap.min(capacity);
            }
            // pi-ai reserves at least 1024 output tokens inside its expanded thinking cap.
            let available = thinking.min(cap.saturating_sub(1024));
            budget = Some(if available == 0 { 1024 } else { available });
        }
        let mut resolved = if let Some(budget) = budget {
            Resolved {
                level,
                parameters: json!({"thinking":{"type":"enabled","budget_tokens":budget}}),
                from_default: false,
            }
        } else if entries.is_some() {
            self.resolve(protocol, Some(level.id()), Some(cap))?
                .expect("declared title effort resolves")
        } else {
            Resolved {
                level,
                parameters: json!({}),
                from_default: false,
            }
        };
        if protocol == Protocol::Codex && level == Level::Off {
            let wire = entries
                .and_then(|entries| entries.get(&Level::Off))
                .and_then(Option::as_deref)
                .unwrap_or("none");
            resolved.parameters = json!({"reasoning":{"effort":wire,"summary":"off"}});
        }
        if protocol == Protocol::Anthropic {
            if level == Level::Off
                && entries
                    .and_then(|entries| entries.get(&Level::Off))
                    .is_none_or(Option::is_none)
            {
                resolved.parameters = json!({});
            }
        }
        Ok((resolved, cap))
    }
}

fn unsupported() -> io::Error {
    io::Error::other("the native route does not declare this reasoning effort")
}

pub(super) fn offers_schema() -> Value {
    json!({"type":"union","list":[{"type":"const","value":false},
        {"type":"dict","sKey":Level::schema(),"inner":{"type":"union","list":[{"type":"string"},{"type":"const","value":null}]}}]})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offers(value: Value) -> Offers {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn an_off_only_mapping_automatically_stays_off_and_rejects_thinking_selections() {
        let policy = Policy::new(
            Protocol::Completions,
            &offers(json!({"off":"none"})),
            None,
            None,
            None,
            Some(256),
        )
        .unwrap();
        let automatic = policy
            .resolve(Protocol::Completions, None, Some(256))
            .unwrap()
            .unwrap();
        assert!(automatic.level == Level::Off);
        assert!(automatic.from_default);
        assert_eq!(automatic.parameters, json!({"reasoning_effort":"none"}));
        assert_eq!(policy.metadata().unwrap()["defaultEffort"], "off");
        assert!(policy
            .resolve(Protocol::Completions, Some("high"), Some(256))
            .is_err());

        let disabled_off = Policy::new(
            Protocol::Anthropic,
            &offers(json!({"off":"disabled"})),
            None,
            None,
            None,
            Some(256),
        )
        .unwrap();
        assert_eq!(
            disabled_off
                .resolve(Protocol::Anthropic, None, Some(256))
                .unwrap()
                .unwrap()
                .parameters,
            json!({"thinking":{"type":"disabled"}})
        );
        assert!(Policy::new(
            Protocol::Completions,
            &offers(json!({})),
            None,
            None,
            None,
            Some(256)
        )
        .is_err());
        assert!(Policy::new(
            Protocol::Completions,
            &offers(json!({"off":null})),
            None,
            None,
            None,
            Some(256)
        )
        .is_err());
    }

    #[test]
    fn implicit_unselected_budgets_do_not_remove_small_models_or_exceed_their_cap() {
        let levels = offers(json!({"off":null,"low":"low","high":"high"}));
        let policy =
            Policy::new(Protocol::Anthropic, &levels, None, None, None, Some(2048)).unwrap();
        assert_eq!(
            policy.metadata().unwrap()["efforts"],
            json!([{"id":"off","name":"Off"}])
        );
        assert!(
            policy
                .resolve(Protocol::Anthropic, None, Some(2048))
                .unwrap()
                .unwrap()
                .level
                == Level::Off
        );
        assert!(policy
            .resolve(Protocol::Anthropic, Some("low"), Some(2048))
            .is_err());
        assert!(policy
            .resolve(Protocol::Anthropic, Some("high"), Some(2048))
            .is_err());
        let larger =
            Policy::new(Protocol::Anthropic, &levels, None, None, None, Some(4096)).unwrap();
        assert_eq!(
            larger.metadata().unwrap()["efforts"],
            json!([{"id":"off","name":"Off"},{"id":"low","name":"Low"}])
        );
        let low = larger
            .resolve(Protocol::Anthropic, Some("low"), Some(4096))
            .unwrap()
            .unwrap();
        assert_eq!(
            low.parameters,
            json!({"thinking":{"type":"enabled","budget_tokens":2048}})
        );
        assert!(
            low.parameters["thinking"]["budget_tokens"]
                .as_u64()
                .unwrap()
                < 4096
        );
        let no_affordable_level = Policy::new(
            Protocol::Anthropic,
            &offers(json!({"high":"high"})),
            None,
            None,
            None,
            Some(256),
        )
        .unwrap();
        assert!(no_affordable_level.metadata().is_none());
        assert!(no_affordable_level
            .resolve(Protocol::Anthropic, None, Some(256))
            .unwrap()
            .is_none());
        assert!(Policy::new(
            Protocol::Anthropic,
            &levels,
            Some(Level::Low),
            None,
            None,
            Some(2048)
        )
        .is_err());
        let off = Policy::new(
            Protocol::Anthropic,
            &levels,
            Some(Level::Off),
            None,
            None,
            Some(256),
        )
        .unwrap();
        assert_eq!(
            off.resolve(Protocol::Anthropic, None, Some(256))
                .unwrap()
                .unwrap()
                .parameters,
            json!({"thinking":{"type":"disabled"}})
        );
    }

    #[test]
    fn explicit_budgets_and_invalid_wire_mappings_keep_their_validation() {
        let levels = offers(json!({"off":null,"low":"low","high":"high"}));
        let budgets = Budgets {
            low: 1500,
            high: 3000,
            ..Budgets::default()
        };
        assert!(Policy::new(
            Protocol::Anthropic,
            &levels,
            None,
            Some(budgets),
            None,
            Some(3000)
        )
        .is_err());
        let policy = Policy::new(
            Protocol::Anthropic,
            &levels,
            Some(Level::Low),
            Some(budgets),
            None,
            Some(4096),
        )
        .unwrap();
        assert!(policy
            .resolve(Protocol::Anthropic, None, Some(1500))
            .is_err());
        assert_eq!(
            policy
                .resolve(Protocol::Anthropic, None, Some(1501))
                .unwrap()
                .unwrap()
                .parameters,
            json!({"thinking":{"type":"enabled","budget_tokens":1500}})
        );
        for invalid in [
            json!(true),
            json!({"high":null}),
            json!({"high":""}),
            json!({"off":"none","high":"high"}),
        ] {
            assert!(Policy::new(
                Protocol::Anthropic,
                &offers(invalid),
                None,
                None,
                None,
                Some(4096)
            )
            .is_err());
        }
        let invalid_budget = Budgets {
            low: 1023,
            ..Budgets::default()
        };
        assert!(Policy::new(
            Protocol::Anthropic,
            &levels,
            None,
            Some(invalid_budget),
            None,
            Some(4096)
        )
        .is_err());
    }
}
