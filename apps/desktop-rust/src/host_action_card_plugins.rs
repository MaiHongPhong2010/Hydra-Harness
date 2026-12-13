//! Official native plugin cards share the operator inventory and its persistent enablement rules.

use serde_json::{json, Map, Value};
use std::{io, sync::Arc};

use super::{
    native_plugins::{Id, Registry},
    profile::Settings,
};

pub(super) const ACTION: &str = "enable_official_plugin";
pub(super) const SKILL: &str = "official-plugins";
pub(super) const DESCRIPTION: &str = "Check Hydra’s built-in plugins when the user asks how to do something in this app, whether it can, or says a capability is missing or should change: input, thinking or titles, session history, terminals, desktop control, automation, access, approvals, or plugin settings. This is not a request to develop Hydra, even in its repo: load before reading files. Not for other tasks or quoted wishes.";

pub(super) struct EnableOutcome {
    pub phase: &'static str,
    pub data: Value,
    pub changed: bool,
}

#[derive(Clone)]
pub(super) struct SkillProvider {
    registry: Arc<Registry>,
    settings: Arc<Settings>,
}

impl SkillProvider {
    pub fn new(registry: Arc<Registry>, settings: Arc<Settings>) -> Self {
        Self { registry, settings }
    }

    pub fn enabled(&self) -> bool {
        self.settings.read_snapshot(|snapshot| snapshot.action_cards().enabled)
            && self.registry.enabled(Id::ActionCards)
    }

    pub fn available(&self) -> io::Result<bool> {
        if !self.enabled() {
            return Ok(false);
        }
        catalog(&self.registry, &self.settings).map(|_| true)
    }

    pub fn instructions(&self) -> io::Result<String> {
        if !self.enabled() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Official plugin recommendations are disabled",
            ));
        }
        let catalog = catalog(&self.registry, &self.settings)?;
        Ok(format!(
            "{}\n## Official plugins\n\n{}",
            include_str!("skills/official-plugins.md").trim(),
            json!(catalog)
        ))
    }
}

pub(super) fn details_name(details: &Map<String, Value>) -> Option<&str> {
    details
        .get("name")?
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty() && name.len() <= 256)
}

pub(super) fn catalog(registry: &Registry, settings: &Settings) -> io::Result<Vec<Value>> {
    let snapshot = registry.snapshot(settings)?;
    Ok(snapshot["entries"]
        .as_array()
        .expect("native inventory entries")
        .iter()
        .filter(|entry| eligible(entry))
        .map(catalog_entry)
        .collect())
}

pub(super) fn describe(registry: &Registry, settings: &Settings, name: &str) -> io::Result<Value> {
    let snapshot = registry.snapshot(settings)?;
    let Some(entry) = snapshot["entries"]
        .as_array()
        .expect("native inventory entries")
        .iter()
        .find(|entry| entry["entryId"] == name)
    else {
        return Ok(json!({"status":"refused","reason":"unknown"}));
    };
    if !eligible(entry) {
        return Ok(json!({"status":"refused","reason":"unavailable"}));
    }
    let entry = catalog_entry(entry);
    Ok(
        json!({"status":"available","title":{"en":entry["title"]},"description":{"en":entry["description"]},
        "enabled":entry["enabled"],"restartRequired":entry["restartRequired"]}),
    )
}

/// The caller owns the live-root and global user-click checks and retains this accepted profile write.
pub(super) fn enable(
    registry: &Registry,
    settings: &Settings,
    name: &str,
) -> io::Result<EnableOutcome> {
    let snapshot = registry.snapshot(settings)?;
    let entry = snapshot["entries"]
        .as_array()
        .expect("native inventory entries")
        .iter()
        .find(|entry| entry["entryId"] == name && eligible(entry))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Official plugin is unavailable",
            )
        })?;
    if selected(entry) {
        return Ok(EnableOutcome {
            phase: "already-enabled",
            data: application(entry["restartRequired"] == true),
            changed: false,
        });
    }
    match registry.set_enabled(settings, &json!({"entryId":name,"enabled":true})) {
        Ok((result, changed)) => Ok(EnableOutcome {
            phase: if changed {
                "enabled"
            } else {
                "already-enabled"
            },
            data: application(result["restartRequired"] == true),
            changed,
        }),
        Err(error) => Ok(EnableOutcome {
            phase: "failed",
            data: json!({"errorCode":if error.kind()==io::ErrorKind::InvalidData {"plugin-rejected"} else {"operation-error"}}),
            changed: false,
        }),
    }
}

fn application(restart: bool) -> Value {
    if restart {
        json!({"application":"restart-required"})
    } else {
        json!({})
    }
}

fn selected(entry: &Value) -> bool {
    entry["pendingEnabled"]
        .as_bool()
        .unwrap_or(entry["enabled"] == true)
}

fn eligible(entry: &Value) -> bool {
    entry["entryId"]
        .as_str()
        .and_then(Id::parse)
        .is_some_and(|id| id != Id::Runtime)
        && entry["toggleable"] == true
        && entry["required"] != true
        && entry.get("error").is_none_or(Value::is_null)
        && entry.get("readOnlyReason").is_none_or(Value::is_null)
        && entry["availability"] != "missing"
}

fn catalog_entry(entry: &Value) -> Value {
    let name = entry["entryId"]
        .as_str()
        .expect("native inventory entry ID");
    json!({"name":name,"title":title(name),"description":entry["description"],"enabled":selected(entry),"restartRequired":entry["restartRequired"]==true})
}

fn title(name: &str) -> String {
    name.strip_prefix("hydra-native:")
        .unwrap_or(name)
        .split('-')
        .map(|word| match word {
            "llm" => "LLM".into(),
            "mcp" => "MCP".into(),
            "wasm" => "WASM".into(),
            "http" => "HTTP".into(),
            "ptc" => "PTC".into(),
            "deepseek" => "DeepSeek".into(),
            word => {
                let mut letters = word.chars();
                letters.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(letters).collect()
                })
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Selection;

    fn setup() -> (tempfile::TempDir, Arc<Settings>, Arc<Registry>) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("settings.yaml"),
            "plugins: {enabled: {'hydra-native:tool-result-pruner': false}}",
        )
        .unwrap();
        let settings =
            Arc::new(Settings::open(directory.path(), Selection::new("fixture", "model")).unwrap());
        let registry = Arc::new(Registry::open(&settings).unwrap());
        (directory, settings, registry)
    }

    #[test]
    fn recommendations_only_include_native_operator_toggleable_entries() {
        let (_directory, settings, registry) = setup();
        let entries = catalog(&registry, &settings).unwrap();
        let inventory = registry.snapshot(&settings).unwrap();
        let expected: Vec<_> = inventory["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["toggleable"] == true && row["required"] != true)
            .map(|row| &row["entryId"])
            .collect();
        assert_eq!(entries.iter().map(|entry| &entry["name"]).collect::<Vec<_>>(), expected);
        assert!(entries
            .iter()
            .all(|entry| entry["name"] != Id::Runtime.module()
                && entry["title"]
                    .as_str()
                    .is_some_and(|title| !title.contains("hydra-native:"))));
        assert_eq!(
            describe(&registry, &settings, Id::Runtime.module()).unwrap()["reason"],
            "unavailable"
        );
        assert_eq!(
            describe(&registry, &settings, "untrusted-package").unwrap()["reason"],
            "unknown"
        );
        assert!(enable(&registry, &settings, "untrusted-package").is_err());
        assert!(DESCRIPTION.chars().count() <= 500);
        assert_eq!(
            details_name(json!({"name":" hydra-native:jobs "}).as_object().unwrap()),
            Some(Id::Jobs.module())
        );
        assert!(details_name(json!({"name":1}).as_object().unwrap()).is_none());
    }

    #[test]
    fn enabling_persists_selection_once_and_reports_the_pending_restart() {
        let (_directory, settings, registry) = setup();
        assert!(!selected(
            &registry.snapshot(&settings).unwrap()["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["entryId"] == Id::Pruner.module())
                .unwrap()
        ));
        let enabled = enable(&registry, &settings, Id::Pruner.module()).unwrap();
        assert_eq!(enabled.phase, "enabled");
        assert!(enabled.changed);
        assert_eq!(enabled.data, json!({"application":"restart-required"}));
        let again = enable(&registry, &settings, Id::Pruner.module()).unwrap();
        assert_eq!(again.phase, "already-enabled");
        assert!(!again.changed);
        let described = describe(&registry, &settings, Id::Pruner.module()).unwrap();
        assert_eq!(described["enabled"], true);
        assert_eq!(described["restartRequired"], true);
        let restarted = Registry::open(&settings).unwrap();
        assert!(restarted.enabled(Id::Pruner));
    }

    #[test]
    fn dependency_validation_is_owned_by_native_enablement_and_does_not_change_selection() {
        let (_directory, settings, registry) = setup();
        let result = enable(&registry, &settings, Id::TitleAll.module()).unwrap();
        assert_eq!(result.phase, "failed");
        assert!(!result.changed);
        assert_eq!(result.data, json!({"errorCode":"plugin-rejected"}));
        assert!(!settings
            .native_plugin_states()
            .unwrap()
            .get(Id::TitleAll.module())
            .is_some_and(|value| value == true));
    }
}
