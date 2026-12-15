//! Profile-owned hook records, validated with the command executor's parser.

use cap_std::{ambient_authority, fs::Dir};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{collections::BTreeSet, io, path::Path, time::Duration};

use super::{documents, hooks, profile};

const NAMESPACE: &str = "hooks";
const MAX_RECORDS: usize = 50;
const MAX_DOCUMENT_BYTES: u64 = 256 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 600_000;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    List,
    Define,
    SetEnabled,
    Remove,
}

/// Parsed commands belonging to an enabled profile record.
pub(super) struct Active {
    pub name: String,
    pub hooks: Vec<hooks::Hook>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    name: String,
    #[serde(default = "default_dialect")]
    dialect: String,
    #[serde(default)]
    config_path: String,
    #[serde(default)]
    config: Map<String, Value>,
    #[serde(default)]
    plugin_root: String,
    #[serde(default)]
    project_dir: String,
    #[serde(default = "default_timeout")]
    default_timeout_ms: u64,
    #[serde(default)]
    enabled: bool,
}

fn default_dialect() -> String {
    "claude-code".into()
}
fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_MS
}
fn invalid() -> io::Error {
    documents::invalid("invalid user hook record")
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

impl Record {
    fn parse(&self) -> io::Result<Vec<hooks::Hook>> {
        if !valid_name(&self.name)
            || !matches!(self.dialect.as_str(), "claude-code" | "codex")
            || self.default_timeout_ms == 0
            || self.config_path.is_empty() == self.config.is_empty()
            || self.dialect == "codex"
                && (!self.plugin_root.is_empty() || !self.project_dir.is_empty())
        {
            return Err(invalid());
        }
        let raw = if self.config_path.is_empty() {
            let value = Value::Object(self.config.clone());
            if serde_json::to_vec(&value)?.len() as u64 > MAX_DOCUMENT_BYTES {
                return Err(documents::invalid("inline hook definitions exceed 256 KiB"));
            }
            value
        } else {
            let path = Path::new(&self.config_path);
            if !path.is_absolute() {
                return Err(documents::invalid("hook configPath must be absolute"));
            }
            let parent = path.parent().ok_or_else(invalid)?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(invalid)?;
            let dir = Dir::open_ambient_dir(parent, ambient_authority())?;
            let text = documents::read_bounded(&dir, name, false, MAX_DOCUMENT_BYTES)?;
            serde_json::from_str(&text)
                .map_err(|_| documents::invalid("hook document is not valid JSON"))?
        };
        let parsed = hooks::parse(
            &raw,
            &self.dialect,
            (!self.plugin_root.is_empty()).then(|| Path::new(&self.plugin_root)),
            (!self.project_dir.is_empty()).then(|| Path::new(&self.project_dir)),
            self.default_timeout_ms,
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        if parsed.is_empty() {
            return Err(documents::invalid(
                "hook document contains no supported synchronous command hooks",
            ));
        }
        Ok(parsed)
    }
}

fn section(text: &str) -> io::Result<Map<String, Value>> {
    let root = profile::parse_yaml(text)?;
    match root.get(NAMESPACE) {
        None if root.is_null() || root.is_object() => Ok(Map::new()),
        Some(Value::Object(section)) => Ok(section.clone()),
        _ => Err(invalid()),
    }
}

fn records(section: &Map<String, Value>) -> io::Result<Vec<Value>> {
    let Some(rows) = section.get("records") else {
        return Ok(Vec::new());
    };
    let rows = rows
        .as_array()
        .filter(|rows| rows.len() <= MAX_RECORDS)
        .ok_or_else(invalid)?;
    let mut names = BTreeSet::new();
    for row in rows {
        let name = row["name"].as_str().ok_or_else(invalid)?;
        if !names.insert(name) {
            return Err(documents::invalid("duplicate user hook record name"));
        }
    }
    Ok(rows.clone())
}

fn snapshot(rows: &[Value], optional_enabled: bool) -> Value {
    let records = rows.iter().map(|raw| {
        let record = serde_json::from_value::<Record>(raw.clone());
        let enabled = raw["enabled"].as_bool().unwrap_or(false);
        let file = raw["configPath"].as_str().filter(|value| !value.is_empty());
        let mut view = json!({
            "name": raw["name"], "dialect": raw.get("dialect").cloned().unwrap_or(json!("claude-code")),
            "source": if file.is_some() {"file"} else {"inline"},
            "enabled": enabled, "status":"stopped", "events":[], "hookCount":0,
        });
        if let Some(path) = file { view["configPath"] = json!(path); }
        for key in ["pluginRoot", "projectDir"] {
            if let Some(value) = raw[key].as_str().filter(|value| !value.is_empty()) { view[key] = json!(value); }
        }
        if enabled && optional_enabled {
            match record.map_err(|_| invalid()).and_then(|record| record.parse()) {
                Ok(commands) => {
                    let events = commands.iter().map(|hook| hook.event.clone()).collect::<BTreeSet<_>>();
                    view["events"] = json!(events);
                    view["hookCount"] = json!(commands.len());
                    view["status"] = json!("started");
                }
                Err(error) => {
                    view["status"] = json!("invalid");
                    view["detail"] = json!(error.to_string());
                }
            }
        }
        view
    }).collect::<Vec<_>>();
    json!({"records":records})
}

fn optional_enabled(text: &str) -> io::Result<bool> {
    let root = profile::parse_yaml(text)?;
    Ok(root["optional-plugins"]["enabled"].as_bool() != Some(false))
}

fn request<'a>(operation: Operation, args: &'a Value) -> io::Result<&'a Value> {
    let value = match args {
        Value::Object(map) if map.len() == 1 => map.get("request").ok_or_else(invalid)?,
        Value::Object(map) if map.is_empty() && matches!(operation, Operation::List) => {
            &Value::Null
        }
        Value::Null if matches!(operation, Operation::List) => &Value::Null,
        _ => return Err(invalid()),
    };
    if value.get("workspaceId").is_some() || value.get("layer").is_some() {
        return Err(documents::invalid(
            "native hook records require global profile settings",
        ));
    }
    Ok(value)
}

fn fold(request: &Value, previous: Option<&Value>) -> io::Result<Value> {
    let name = request["name"]
        .as_str()
        .map(str::trim)
        .filter(|name| valid_name(name))
        .ok_or_else(invalid)?;
    let dialect = request["dialect"].as_str().ok_or_else(invalid)?;
    let string = |key| -> io::Result<String> {
        match request.get(key) {
            None => Ok(String::new()),
            Some(Value::String(value)) => Ok(value.trim().into()),
            _ => Err(invalid()),
        }
    };
    let timeout = request
        .get("defaultTimeoutMs")
        .or_else(|| previous.and_then(|row| row.get("defaultTimeoutMs")))
        .map(|value| {
            value
                .as_u64()
                .filter(|value| *value > 0)
                .ok_or_else(invalid)
        })
        .transpose()?
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    let enabled = request
        .get("enabled")
        .or_else(|| previous.and_then(|row| row.get("enabled")))
        .map(|value| value.as_bool().ok_or_else(invalid))
        .transpose()?
        .unwrap_or(false);
    let config = match request.get("config") {
        None => Map::new(),
        Some(Value::Object(value)) => value.clone(),
        _ => return Err(invalid()),
    };
    let record = json!({"name":name,"dialect":dialect,"configPath":string("configPath")?,"config":config,
        "pluginRoot":string("pluginRoot")?,"projectDir":string("projectDir")?,"defaultTimeoutMs":timeout,"enabled":enabled});
    serde_json::from_value::<Record>(record.clone())
        .map_err(|_| invalid())?
        .parse()?;
    Ok(record)
}

/// Read or atomically mutate global records. Each mutation locks the common settings document.
pub(super) fn execute(profile_dir: &Path, operation: Operation, args: &Value) -> io::Result<Value> {
    let request = request(operation, args)?;
    let dir = Dir::open_ambient_dir(profile_dir, ambient_authority())?;
    let _lock = (!matches!(operation, Operation::List))
        .then(|| documents::lock(&dir, profile::FILE, Duration::from_secs(2)))
        .transpose()?;
    let text = documents::read(&dir, profile::FILE, false)?;
    let prior = section(&text)?;
    let mut rows = records(&prior)?;
    if matches!(operation, Operation::List) {
        if !request.is_null() && !request.is_object() {
            return Err(invalid());
        }
        return Ok(snapshot(&rows, optional_enabled(&text)?));
    }
    let name = request
        .as_str()
        .or_else(|| request["name"].as_str())
        .map(str::trim)
        .ok_or_else(invalid)?;
    let index = rows.iter().position(|row| row["name"] == name);
    match operation {
        Operation::List => unreachable!(),
        Operation::Define => {
            match request["mode"].as_str() {
                Some("create") if index.is_none() => (),
                Some("replace") if index.is_some() => (),
                Some("create") => {
                    return Err(documents::invalid("user hook record already exists"))
                }
                Some("replace") => {
                    return Err(documents::invalid("user hook record is not configured"))
                }
                _ => return Err(invalid()),
            }
            let next = fold(request, index.map(|index| &rows[index]))?;
            if let Some(index) = index {
                rows[index] = next;
            } else {
                if rows.len() == MAX_RECORDS {
                    return Err(documents::invalid(
                        "at most 50 user hook records are supported",
                    ));
                }
                rows.push(next);
            }
        }
        Operation::SetEnabled => {
            let index =
                index.ok_or_else(|| documents::invalid("user hook record is not configured"))?;
            let enabled = request["enabled"].as_bool().ok_or_else(invalid)?;
            if enabled {
                serde_json::from_value::<Record>(rows[index].clone())
                    .map_err(|_| invalid())?
                    .parse()?;
            }
            rows[index]["enabled"] = json!(enabled);
        }
        Operation::Remove => {
            rows.remove(
                index.ok_or_else(|| documents::invalid("user hook record is not configured"))?,
            );
        }
    }
    let mut next = prior.clone();
    next.insert("records".into(), json!(rows));
    let rendered = profile::render(&text, NAMESPACE, &prior, &next)?;
    if section(&rendered)? != next {
        return Err(documents::invalid(
            "hook settings failed round-trip validation",
        ));
    }
    documents::publish(&dir, profile::FILE, rendered.as_bytes())?;
    Ok(snapshot(&rows, optional_enabled(&rendered)?))
}

/// Resolve enabled global records. Invalid records remain visible through the Settings projection.
pub(super) fn active(profile_dir: &Path) -> io::Result<Vec<Active>> {
    let dir = Dir::open_ambient_dir(profile_dir, ambient_authority())?;
    let text = documents::read(&dir, profile::FILE, false)?;
    if !optional_enabled(&text)? {
        return Ok(Vec::new());
    }
    let rows = records(&section(&text)?)?;
    Ok(rows
        .into_iter()
        .filter_map(|raw| {
            let record = serde_json::from_value::<Record>(raw).ok()?;
            if !record.enabled {
                return None;
            }
            let hooks = record.parse().ok()?;
            Some(Active {
                name: record.name,
                hooks,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn define(name: &str) -> Value {
        json!({"request":{"mode":"create","name":name,"dialect":"codex","config":{
            "hooks":{"PreToolUse":[{"matcher":"write","hooks":[{"type":"command","command":"echo allowed"}]}]}
        }}})
    }

    #[test]
    fn user_hook_records_persist_disabled_replace_and_preserve_other_sections() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(profile::FILE),
            "# preserve comment\nother:\n  flag: true\n",
        )
        .unwrap();
        let first = execute(root.path(), Operation::Define, &define("guard")).unwrap();
        assert_eq!(first["records"][0]["status"], "stopped");
        assert!(active(root.path()).unwrap().is_empty());
        assert!(execute(root.path(), Operation::Define, &define("guard")).is_err());
        assert!(execute(
            root.path(),
            Operation::Define,
            &json!({"request":{"mode":"replace","name":"missing","dialect":"codex","config":{}}})
        )
        .is_err());
        let enabled = execute(
            root.path(),
            Operation::SetEnabled,
            &json!({"request":{"name":"guard","enabled":true}}),
        )
        .unwrap();
        assert_eq!(enabled["records"][0]["status"], "started");
        assert_eq!(enabled["records"][0]["hookCount"], 1);
        assert_eq!(active(root.path()).unwrap()[0].name, "guard");
        let mut replace = define("guard");
        replace["request"]["mode"] = json!("replace");
        execute(root.path(), Operation::Define, &replace).unwrap();
        assert_eq!(
            execute(root.path(), Operation::List, &json!({})).unwrap()["records"][0]["enabled"],
            true
        );
        let text = std::fs::read_to_string(root.path().join(profile::FILE)).unwrap();
        assert!(text.contains("# preserve comment"));
        assert_eq!(profile::parse_yaml(&text).unwrap()["other"]["flag"], true);
        execute(root.path(), Operation::Remove, &json!({"request":"guard"})).unwrap();
        assert!(active(root.path()).unwrap().is_empty());
        assert!(execute(
            root.path(),
            Operation::Remove,
            &json!({"request":{"name":"guard"}})
        )
        .is_err());
    }

    #[test]
    fn user_hook_records_reject_invalid_sources_before_writing() {
        let root = tempfile::tempdir().unwrap();
        for mutate in [
            "name",
            "path",
            "empty",
            "oversize",
            "roots",
            "workspace",
            "timeout",
        ] {
            let mut request = define("guard");
            match mutate {
                "name" => request["request"]["name"] = json!("../escape"),
                "path" => request["request"]["configPath"] = json!("relative.json"),
                "empty" => request["request"]["config"] = json!({"hooks":{"Unknown":[]}}),
                "oversize" => {
                    request["request"]["config"]["padding"] =
                        json!("é".repeat(MAX_DOCUMENT_BYTES as usize))
                }
                "roots" => request["request"]["pluginRoot"] = json!(root.path()),
                "workspace" => request["request"]["workspaceId"] = json!("untrusted"),
                "timeout" => request["request"]["defaultTimeoutMs"] = json!(0),
                _ => unreachable!(),
            }
            assert!(
                execute(root.path(), Operation::Define, &request).is_err(),
                "{mutate}"
            );
            assert!(!root.path().join(profile::FILE).exists(), "{mutate}");
        }
    }

    #[test]
    fn user_hook_file_changes_are_revalidated_and_invalid_records_can_be_disabled() {
        let root = tempfile::tempdir().unwrap();
        let document = root.path().join("hooks.json");
        std::fs::write(&document, define("unused")["request"]["config"].to_string()).unwrap();
        execute(root.path(), Operation::Define, &json!({"request":{
            "mode":"create","name":"file","dialect":"claude-code","configPath":document,"enabled":true
        }})).unwrap();
        assert_eq!(active(root.path()).unwrap().len(), 1);
        std::fs::write(&document, "{}").unwrap();
        assert!(active(root.path()).unwrap().is_empty());
        let snapshot = execute(root.path(), Operation::List, &json!({})).unwrap();
        assert_eq!(snapshot["records"][0]["status"], "invalid");
        let disabled = execute(
            root.path(),
            Operation::SetEnabled,
            &json!({"request":{"name":"file","enabled":false}}),
        )
        .unwrap();
        assert_eq!(disabled["records"][0]["status"], "stopped");
        assert!(execute(
            root.path(),
            Operation::SetEnabled,
            &json!({"request":{"name":"file","enabled":true}})
        )
        .is_err());
    }

    #[test]
    fn user_hook_optional_policy_stops_execution_without_changing_desired_state() {
        let root = tempfile::tempdir().unwrap();
        let mut request = define("guard");
        request["request"]["enabled"] = json!(true);
        let file = root.path().join(profile::FILE);
        std::fs::write(file, "optional-plugins:\n  enabled: false\n").unwrap();
        execute(root.path(), Operation::Define, &request).unwrap();
        assert!(active(root.path()).unwrap().is_empty());
        let snapshot = execute(root.path(), Operation::List, &json!({})).unwrap();
        assert_eq!(snapshot["records"][0]["enabled"], true);
        assert_eq!(snapshot["records"][0]["status"], "stopped");
    }
}
