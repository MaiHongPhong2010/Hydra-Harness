//! Resolve credential references and preserve both key spaces in the shared store.

use cap_std::{ambient_authority, fs::Dir};
use serde_json::{json, Value};
use std::{collections::BTreeMap, env, io, path::Path, sync::Mutex, time::Duration};
use yaml_edit::Document;

use super::{
    documents::{self, invalid},
    profile::parse_yaml,
};

pub(super) const FILE: &str = ".credentials.yaml";
pub(super) const ENV_FILE: &str = ".env";
const LOCK_WAIT: Duration = Duration::from_secs(30);
type References = BTreeMap<String, String>;

pub(super) struct Credentials {
    dir: Dir,
    inherited: References,
    project: References,
    user: References,
    current: Mutex<Observed>,
}

struct Observed {
    text: String,
    document: Stored,
}

#[derive(Default)]
struct Stored {
    refs: References,
    records: Value,
}

/// Validate a stored document without migrating it or capturing ambient credentials.
pub(super) fn inspect_document(text: &str) -> io::Result<(usize, usize)> {
    let document = parse(text)?;
    Ok((
        document.refs.len(),
        document
            .records
            .as_object()
            .expect("validated credential records")
            .len(),
    ))
}

pub(super) struct CredentialSnapshot<'a> {
    store: &'a Credentials,
    stored: References,
    records: Value,
}

impl Credentials {
    pub fn open(profile: &Path) -> io::Result<Self> {
        let dir = Dir::open_ambient_dir(profile, ambient_authority())?;
        let observer = read_initial(&dir)?;
        let project = env::current_dir()
            .and_then(|cwd| Dir::open_ambient_dir(cwd, ambient_authority()))
            .and_then(|cwd| documents::read(&cwd, ENV_FILE, false))
            .ok()
            .map_or_else(References::new, |text| dotenv(&text));
        let user = documents::read(&dir, ENV_FILE, false)
            .ok()
            .map_or_else(References::new, |text| dotenv(&text));
        Ok(Self {
            dir,
            inherited: env::vars_os()
                .filter_map(|(key, value)| {
                    let name = key.into_string().ok()?;
                    let value = value.into_string().ok()?;
                    (!value.is_empty()).then(|| (env_name(&name), value))
                })
                .collect(),
            project,
            user,
            current: Mutex::new(observer),
        })
    }

    pub fn snapshot(&self) -> CredentialSnapshot<'_> {
        let mut current = self.current.lock().unwrap();
        // A partially written external edit leaves the last valid credential values usable.
        let _ = documents::read(&self.dir, FILE, true).and_then(|text| current.refresh(text));
        CredentialSnapshot {
            store: self,
            stored: current.document.refs.clone(),
            records: current.document.records.clone(),
        }
    }

    pub fn write(&self, reference: &str, value: Option<String>) -> io::Result<bool> {
        if self.inherited.contains_key(&env_name(reference)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "an inherited credential is read-only",
            ));
        }
        let _lock = documents::lock(&self.dir, FILE, LOCK_WAIT)?;
        let current = observe(&self.dir)?;
        if current.document.refs.get(reference) == value.as_ref() {
            *self.current.lock().unwrap() = current;
            return Ok(false);
        }
        let next = render(
            &current.text,
            "refs",
            reference,
            value.as_ref().map(|value| json!(value)).as_ref(),
        )?;
        let parsed = parse(&next)?;
        let mut expected = current.document.refs.clone();
        match value {
            Some(value) => {
                expected.insert(reference.into(), value);
            }
            None => {
                expected.remove(reference);
            }
        }
        if parsed.refs != expected || parsed.records != current.document.records {
            return Err(invalid("credential edit failed round-trip validation"));
        }
        documents::publish(&self.dir, FILE, next.as_bytes())?;
        *self.current.lock().unwrap() = Observed {
            text: next,
            document: parsed,
        };
        Ok(true)
    }

    /// Edit under the file lock; snapshot reads do not wait for the modifier or its network I/O.
    pub fn modify_record(
        &self,
        key: &str,
        edit: impl FnOnce(Option<&Value>) -> io::Result<Option<Value>>,
    ) -> io::Result<bool> {
        if !valid_record_key(key) {
            return Err(invalid("invalid credential record key"));
        }
        let _lock = documents::lock(&self.dir, FILE, LOCK_WAIT)?;
        let current = observe(&self.dir)?;
        let value = edit(current.document.records.get(key))?;
        if value.as_ref().is_some_and(|value| !valid_record(value)) {
            return Err(invalid("invalid stored credential record"));
        }
        if current.document.records.get(key) == value.as_ref() {
            *self.current.lock().unwrap() = current;
            return Ok(false);
        }
        let mut expected = current.document.records.clone();
        match &value {
            Some(value) => {
                expected[key] = value.clone();
            }
            None => {
                expected.as_object_mut().unwrap().remove(key);
            }
        }
        let next = render(&current.text, "records", key, value.as_ref())?;
        let parsed = parse(&next)?;
        if parsed.refs != current.document.refs || parsed.records != expected {
            return Err(invalid("credential edit failed round-trip validation"));
        }
        documents::publish(&self.dir, FILE, next.as_bytes())?;
        *self.current.lock().unwrap() = Observed {
            text: next,
            document: parsed,
        };
        Ok(true)
    }
}

impl CredentialSnapshot<'_> {
    pub fn record(&self, scope: &str, id: &str) -> Option<&Value> {
        let key = format!("{scope}/{id}");
        valid_record_key(&key)
            .then(|| self.records.get(&key))
            .flatten()
    }

    fn resolve(&self, reference: &str) -> Option<(&str, &'static str)> {
        for (layer, name, source) in [
            (&self.store.inherited, env_name(reference), "env"),
            (&self.stored, reference.into(), "file"),
            (&self.store.project, reference.into(), "project-env"),
            (&self.store.user, reference.into(), "user-env"),
        ] {
            if let Some(value) = layer.get(&name) {
                return Some((value, source));
            }
        }
        None
    }

    pub fn describe(&self, reference: &str) -> Value {
        match self.resolve(reference) {
            Some((_, source)) => {
                json!({"configured":true,"source":source,"writable":source != "env"})
            }
            None => json!({"configured":false,"writable":true}),
        }
    }

    pub fn key(&self, reference: &str) -> Option<&str> {
        self.resolve(reference).map(|(value, _)| value)
    }

    /// Launch environment values exclude the managed credential document.
    pub fn environment(&self, name: &str) -> Option<&str> {
        self.store
            .inherited
            .get(&env_name(name))
            .or_else(|| self.store.project.get(name))
            .or_else(|| self.store.user.get(name))
            .map(String::as_str)
    }
}

pub(super) fn valid_reference(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn env_name(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_uppercase()
    } else {
        name.into()
    }
}

pub(super) fn valid_record_key(name: &str) -> bool {
    fn segment(value: &str) -> bool {
        value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    }
    name.len() <= 513
        && name
            .split_once('/')
            .is_some_and(|(scope, id)| segment(scope) && segment(id))
}

impl Observed {
    fn refresh(&mut self, text: String) -> io::Result<()> {
        if text != self.text {
            *self = Self {
                document: parse(&text)?,
                text,
            };
        }
        Ok(())
    }
}

fn observe(dir: &Dir) -> io::Result<Observed> {
    let text = documents::read(dir, FILE, true)?;
    let document = parse(&text)?;
    Ok(Observed { text, document })
}

fn parse(text: &str) -> io::Result<Stored> {
    let root = parse_yaml(text).map_err(|_| invalid("invalid credential document"))?;
    if root.is_null() || root.as_object().is_some_and(|map| map.is_empty()) {
        return Ok(Stored {
            refs: References::new(),
            records: json!({}),
        });
    }
    let document = root
        .as_object()
        .ok_or_else(|| invalid("credential document must be a mapping"))?;
    if root["version"] != 1
        || document
            .keys()
            .any(|key| !matches!(key.as_str(), "version" | "refs" | "records"))
    {
        return Err(invalid("expected a version-one credential document"));
    }
    let empty = serde_json::Map::new();
    let section = |key: &str| match &root[key] {
        Value::Object(value) => Ok(value),
        Value::Null => Ok(&empty),
        _ => Err(invalid("credential sections must be mappings")),
    };
    let refs = parse_refs(section("refs")?)?;
    let records = section("records")?;
    if !records
        .iter()
        .all(|(key, value)| valid_record_key(key) && valid_record(value))
    {
        return Err(invalid("invalid stored credential record"));
    }
    Ok(Stored {
        refs,
        records: json!(records),
    })
}

fn parse_refs(refs: &serde_json::Map<String, Value>) -> io::Result<References> {
    refs.iter()
        .map(|(key, value)| {
            let secret = value
                .as_str()
                .filter(|text| !text.is_empty() && valid_reference(key))
                .ok_or_else(|| invalid("invalid credential reference or value"))?;
            Ok((key.clone(), secret.into()))
        })
        .collect()
}

fn valid_record(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    match value["kind"].as_str() {
        Some("grant") => fields.len() == 2 && fields.contains_key("payload"),
        Some("api-key") => {
            fields
                .keys()
                .all(|field| matches!(field.as_str(), "kind" | "key" | "env"))
                && fields
                    .get("key")
                    .is_none_or(|key| key.as_str().is_some_and(|secret| !secret.is_empty()))
                && fields.get("env").is_none_or(|env| {
                    env.as_object()
                        .is_some_and(|values| parse_refs(values).is_ok())
                })
        }
        _ => false,
    }
}

fn read_initial(dir: &Dir) -> io::Result<Observed> {
    let text = documents::read(dir, FILE, true)?;
    if let Ok(document) = parse(&text) {
        return Ok(Observed { text, document });
    }
    if flat_layout(&text).is_none() {
        return Err(invalid("invalid version-one credential document"));
    }
    let _lock = documents::lock(dir, FILE, LOCK_WAIT)?;
    let text = documents::read(dir, FILE, true)?;
    if let Ok(document) = parse(&text) {
        return Ok(Observed { text, document });
    }
    let migrated =
        flat_layout(&text).ok_or_else(|| invalid("invalid version-one credential document"))?;
    let document = parse(&migrated)?;
    documents::publish(dir, FILE, migrated.as_bytes())?;
    Ok(Observed {
        text: migrated,
        document,
    })
}

fn flat_layout(text: &str) -> Option<String> {
    let parsed = parse_yaml(text).ok()?;
    let fields = parsed
        .as_object()
        .filter(|map| !map.is_empty() && !map.contains_key("version"))?;
    if text
        .lines()
        .any(|line| line.starts_with('%') || line.starts_with("---") || line.starts_with("..."))
        || parse_refs(fields).is_err()
    {
        return None;
    }
    let indented = text
        .split_inclusive('\n')
        .map(|line| {
            if line.trim_end_matches(['\r', '\n']).is_empty() {
                line.to_owned()
            } else {
                format!("  {line}")
            }
        })
        .collect::<String>();
    Some(format!("version: 1\nrefs:\n{indented}"))
}

fn render(text: &str, section: &str, reference: &str, value: Option<&Value>) -> io::Result<String> {
    let initial;
    let text = if text
        .lines()
        .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
    {
        initial = format!("{text}\nversion: 1\n");
        &initial
    } else {
        text
    };
    let document = text
        .parse::<Document>()
        .map_err(|_| invalid("credential document cannot be edited"))?;
    let root = document
        .as_mapping()
        .ok_or_else(|| invalid("credential document must be a mapping"))?;
    let refs = match root.get_mapping(section) {
        Some(refs) => refs,
        None => {
            let empty = "{}".parse::<Document>().expect("valid YAML mapping");
            root.set(section, empty.as_mapping().unwrap());
            root.get_mapping(section)
                .ok_or_else(|| invalid("unable to create credential section"))?
        }
    };
    match value {
        Some(Value::String(value)) => refs.set(reference, value.as_str()),
        Some(value) => {
            let record = value
                .to_string()
                .parse::<Document>()
                .map_err(|_| invalid("credential record cannot be edited"))?;
            refs.set(
                reference,
                record
                    .as_mapping()
                    .ok_or_else(|| invalid("credential record must be a mapping"))?,
            );
        }
        None => {
            refs.remove(reference);
        }
    }
    Ok(document.to_string())
}

fn dotenv(text: &str) -> References {
    let mut bindings = References::new();
    let mut rest = text;
    while !rest.trim_start().is_empty() {
        rest = rest.trim_start();
        let end = rest.find('\n').unwrap_or(rest.len());
        let line = &rest[..end];
        let next = rest.get(end + 1..).unwrap_or("");
        let Some((name, _)) = line.split_once('=') else {
            rest = next;
            continue;
        };
        let name = name.strip_prefix("export ").unwrap_or(name).trim();
        if !valid_reference(name) {
            rest = next;
            continue;
        }
        let after_eq = rest[rest.find('=').unwrap() + 1..].trim_start_matches([' ', '\t']);
        let (value, remaining) = match after_eq.as_bytes().first() {
            Some(quote @ (b'\'' | b'"' | b'`')) => {
                let quote = char::from(*quote);
                let Some((value, tail)) = after_eq[1..].split_once(quote) else {
                    rest = next;
                    continue;
                };
                let value = if quote == '"' {
                    value.replace("\\n", "\n").replace("\\r", "\r")
                } else {
                    value.into()
                };
                (value, tail.split_once('\n').map_or("", |(_, rest)| rest))
            }
            _ => (
                after_eq
                    .split(['#', '\n'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .into(),
                next,
            ),
        };
        rest = remaining;
        if value.is_empty() {
            bindings.remove(name);
        } else {
            bindings.insert(name.into(), value);
        }
    }
    bindings
}

#[cfg(test)]
mod platform_grant_tests {
    use super::*;

    const GRANT: &str = "deepseek-account-platform/default";
    const DEVICE: &str = "deepseek-account-platform/device";

    fn grant(token: &str) -> Value {
        json!({"kind":"grant","payload":{
            "version":1,"token":token,"issuer":"https://platform.example.test"
        }})
    }

    #[test]
    fn platform_grants_reopen_under_exact_keys_without_entering_reference_views() {
        let profile = tempfile::tempdir().unwrap();
        let credentials = Credentials::open(profile.path()).unwrap();
        let reference = format!("HYDRA_TEST_DEEPSEEK_{}", uuid::Uuid::new_v4().simple());
        let account = grant("fixture-platform-token");
        let device = json!({"kind":"grant","payload":{"id":uuid::Uuid::new_v4().to_string()}});
        let foreign = json!({"kind":"grant","payload":{"version":1,"accounts":[]}});
        credentials
            .write(&reference, Some("fixture-api-key".into()))
            .unwrap();
        for (key, value) in [
            (GRANT, account.clone()),
            (DEVICE, device.clone()),
            ("llm-account-auth/chatgpt", foreign.clone()),
        ] {
            credentials.modify_record(key, |_| Ok(Some(value))).unwrap();
        }
        drop(credentials);
        let reopened = Credentials::open(profile.path()).unwrap();
        let snapshot = reopened.snapshot();
        assert_eq!(
            snapshot.record("deepseek-account-platform", "default"),
            Some(&account)
        );
        assert_eq!(
            snapshot.record("deepseek-account-platform", "device"),
            Some(&device)
        );
        assert_eq!(
            snapshot.record("llm-account-auth", "chatgpt"),
            Some(&foreign)
        );
        assert_eq!(snapshot.record("llm-deepseek", "default"), None);
        assert_eq!(
            snapshot.record("deepseek-account-platform", "default/extra"),
            None
        );
        assert_eq!(snapshot.key(GRANT), None);
        assert_eq!(snapshot.key(&reference), Some("fixture-api-key"));
        assert_eq!(
            snapshot.describe(&reference),
            json!({"configured":true,"source":"file","writable":true})
        );
        let document = std::fs::read_to_string(profile.path().join(FILE)).unwrap();
        assert_eq!(inspect_document(&document).unwrap(), (1, 3));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(profile.path().join(FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
    }

    #[test]
    fn late_grant_removal_reads_current_token_and_preserves_api_key_and_device() {
        let profile = tempfile::tempdir().unwrap();
        let first = Credentials::open(profile.path()).unwrap();
        let reference = format!("HYDRA_TEST_DEEPSEEK_{}", uuid::Uuid::new_v4().simple());
        let device = json!({"kind":"grant","payload":{"id":uuid::Uuid::new_v4().to_string()}});
        first
            .write(&reference, Some("fixture-api-key".into()))
            .unwrap();
        first
            .modify_record(DEVICE, |_| Ok(Some(device.clone())))
            .unwrap();
        first
            .modify_record(GRANT, |_| Ok(Some(grant("old-platform-token"))))
            .unwrap();
        let second = Credentials::open(profile.path()).unwrap();
        let stale = second.snapshot();
        assert_eq!(
            stale.record("deepseek-account-platform", "default"),
            Some(&grant("old-platform-token"))
        );
        first
            .modify_record(GRANT, |_| Ok(Some(grant("new-platform-token"))))
            .unwrap();
        let removed = second
            .modify_record(GRANT, |current| {
                Ok(current
                    .filter(|value| value["payload"]["token"] != "old-platform-token")
                    .cloned())
            })
            .unwrap();
        assert!(!removed);
        assert_eq!(
            second
                .snapshot()
                .record("deepseek-account-platform", "default"),
            Some(&grant("new-platform-token"))
        );
        assert_eq!(
            stale.record("deepseek-account-platform", "default"),
            Some(&grant("old-platform-token"))
        );
        assert!(second.modify_record(GRANT, |_| Ok(None)).unwrap());
        let reopened = Credentials::open(profile.path()).unwrap();
        let snapshot = reopened.snapshot();
        assert_eq!(
            snapshot.record("deepseek-account-platform", "default"),
            None
        );
        assert_eq!(
            snapshot.record("deepseek-account-platform", "device"),
            Some(&device)
        );
        assert_eq!(snapshot.key(&reference), Some("fixture-api-key"));
    }
}
