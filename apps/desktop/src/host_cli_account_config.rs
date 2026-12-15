//! Declarative Host-owned CLI account registrations admitted before operations can run.

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::IpAddr,
    path::{Component, Path, PathBuf},
};

/// Validated registrations share one command deadline across Agent presets.
#[derive(Clone, Debug)]
pub(super) struct Config {
    pub command_timeout_ms: u64,
    pub accounts: BTreeMap<String, Account>,
    pub wecom: Option<WeCom>,
    pub feishu: Option<Feishu>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            command_timeout_ms: 30_000,
            accounts: BTreeMap::new(),
            wecom: None,
            feishu: None,
        }
    }
}

/// Optional vendor-owned WeCom configuration in the private Host settings.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct WeCom {
    pub bin_dir: Option<PathBuf>,
    pub skills_dir: Option<PathBuf>,
}

pub(super) const WECOM_ID: &str = "wecom";
pub(super) const WECOM_PACKAGE: &str = "@deepseek-ai/dsh-wecom";
pub(super) const FEISHU_ID: &str = "feishu";
pub(super) const FEISHU_PACKAGE: &str = "@deepseek-ai/dsh-feishu";

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Feishu {
    pub bin_dir: Option<PathBuf>,
}

pub(super) fn wecom_executable(directory: &Path) -> PathBuf {
    directory.join(if cfg!(windows) {
        "wecom-cli.exe"
    } else {
        "wecom-cli"
    })
}

pub(super) fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

/// A registered plugin owns the executable, operation arguments and trusted sign-in hosts.
#[derive(Clone, Debug)]
pub(super) struct Account {
    pub id: String,
    pub package_name: String,
    pub title: String,
    pub hint: String,
    pub program: String,
    pub executable: PathBuf,
    pub scripts: bool,
    pub authorization_hosts: BTreeSet<String>,
    pub operations: BTreeMap<String, Operation>,
}

/// Only a registered operation supplies arguments to the native executable.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Operation {
    pub label: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub wait_for_user: bool,
    #[serde(default)]
    pub cancellable: bool,
    #[serde(default)]
    pub result: ResultMode,
}

/// A successful command either preserves state, maps exit codes, or publishes JSON state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum ResultMode {
    #[default]
    Unchanged,
    CheckExitCodes {
        connected: i32,
        disconnected: i32,
    },
    Json,
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields, rename_all = "kebab-case")]
enum ResultDocument {
    Unchanged {},
    #[serde(rename = "exit-codes")]
    CheckExitCodes {
        connected: i32,
        disconnected: i32,
    },
    Json {},
}

impl<'de> Deserialize<'de> for ResultMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match ResultDocument::deserialize(deserializer)? {
            ResultDocument::Unchanged {} => Self::Unchanged,
            ResultDocument::CheckExitCodes {
                connected,
                disconnected,
            } => Self::CheckExitCodes {
                connected,
                disconnected,
            },
            ResultDocument::Json {} => Self::Json,
        })
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Document {
    command_timeout_ms: u64,
    accounts: Vec<AccountDocument>,
    wecom: Option<WeCom>,
    feishu: Option<Feishu>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            command_timeout_ms: Config::default().command_timeout_ms,
            accounts: Vec::new(),
            wecom: None,
            feishu: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AccountDocument {
    id: String,
    package_name: String,
    title: String,
    #[serde(default)]
    hint: String,
    program: String,
    executable: String,
    #[serde(default)]
    scripts: bool,
    #[serde(default)]
    authorization_hosts: Vec<String>,
    operations: BTreeMap<String, Operation>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid CLI account settings")
}

fn text(value: &str, maximum: usize, empty: bool) -> bool {
    (empty || !value.trim().is_empty())
        && value.len() <= maximum
        && !value.chars().any(char::is_control)
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
        })
}

fn package_name(value: &str) -> bool {
    if value.len() > 214 {
        return false;
    }
    match value.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(scope, name)| identifier(scope) && identifier(name)),
        None => identifier(value),
    }
}

fn authorization_host(value: &str) -> bool {
    let last = value.rsplit('.').next().unwrap_or_default();
    let numeric_host = last.bytes().all(|byte| byte.is_ascii_digit())
        || last.strip_prefix("0x").is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    value.len() <= 253
        && value.contains('.')
        && value.parse::<IpAddr>().is_err()
        && !numeric_host
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

fn executable(value: &str) -> bool {
    let path = Path::new(value);
    if !text(value, 32_768, false)
        || !path.is_absolute()
        || path.file_name().is_none()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let local_drive = matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        );
        let native = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("exe") || extension.eq_ignore_ascii_case("com")
            });
        let normal_components = path.components().all(|part| match part {
            Component::Normal(name) => !name
                .to_string_lossy()
                .chars()
                .any(|character| matches!(character, ':' | '<' | '>' | '"' | '|' | '?' | '*')),
            _ => true,
        });
        local_drive && native && normal_components
    }
    #[cfg(not(windows))]
    true
}

fn operation(id: &str, value: &Operation) -> bool {
    let result = match value.result {
        ResultMode::Unchanged => id != "check",
        ResultMode::CheckExitCodes {
            connected,
            disconnected,
        } => {
            (0..=255).contains(&connected)
                && (0..=255).contains(&disconnected)
                && connected != disconnected
        }
        ResultMode::Json => true,
    };
    identifier(id)
        && text(&value.label, 160, false)
        && value.args.len() <= 128
        && value
            .args
            .iter()
            .all(|argument| argument.len() <= 32_768 && !argument.contains('\0'))
        && value.args.iter().map(String::len).sum::<usize>() <= 128 * 1024
        && result
}

/// Parse private startup settings without resolving paths or starting a vendor command.
///
/// The executable may be installed after configuration. Windows paths must name a local
/// drive's native executable, including drive-qualified verbatim paths.
pub(super) fn parse(raw: &Map<String, Value>) -> io::Result<Config> {
    let document: Document =
        serde_json::from_value(Value::Object(raw.clone())).map_err(|_| invalid())?;
    if !(1..=2_147_483_647).contains(&document.command_timeout_ms)
        || document.accounts.len()
            + usize::from(document.wecom.is_some())
            + usize::from(document.feishu.is_some())
            > 128
    {
        return Err(invalid());
    }
    let mut packages = BTreeSet::new();
    let mut accounts = BTreeMap::new();
    let local_directory = |path: &PathBuf| {
        path.is_absolute() && wecom_executable(path).to_str().is_some_and(executable)
    };
    if let Some(wecom) = &document.wecom {
        if wecom
            .bin_dir
            .as_ref()
            .is_some_and(|path| !local_directory(path))
            || wecom
                .skills_dir
                .as_ref()
                .is_some_and(|path| !local_directory(path))
        {
            return Err(invalid());
        }
    }
    if document
        .feishu
        .as_ref()
        .and_then(|feishu| feishu.bin_dir.as_ref())
        .is_some_and(|path| !local_directory(path))
    {
        return Err(invalid());
    }
    for account in document.accounts {
        if !identifier(&account.id)
            || !package_name(&account.package_name)
            || !text(&account.title, 160, false)
            || !text(&account.hint, 2048, true)
            || !text(&account.program, 160, false)
            || !executable(&account.executable)
            || account.authorization_hosts.len() > 64
            || !account
                .authorization_hosts
                .iter()
                .all(|host| authorization_host(host))
            || account.operations.is_empty()
            || account.operations.len() > 64
            || !account.operations.contains_key("check")
            || !account
                .operations
                .iter()
                .all(|(id, value)| operation(id, value))
            || !packages.insert(account.package_name.clone())
            || accounts.contains_key(&account.id)
            || (document.wecom.is_some()
                && (account.id == WECOM_ID || account.package_name == WECOM_PACKAGE))
            || (document.feishu.is_some()
                && (account.id == FEISHU_ID || account.package_name == FEISHU_PACKAGE))
        {
            return Err(invalid());
        }
        let hosts: BTreeSet<_> = account.authorization_hosts.into_iter().collect();
        accounts.insert(
            account.id.clone(),
            Account {
                id: account.id,
                package_name: account.package_name,
                title: account.title,
                hint: account.hint,
                program: account.program,
                executable: PathBuf::from(account.executable),
                scripts: account.scripts,
                authorization_hosts: hosts,
                operations: account.operations,
            },
        );
    }
    Ok(Config {
        command_timeout_ms: document.command_timeout_ms,
        accounts,
        wecom: document.wecom,
        feishu: document.feishu,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn configured() -> Value {
        let executable = if cfg!(windows) {
            "C:\\CLI tools\\vendor.exe"
        } else {
            "/opt/cli tools/vendor"
        };
        json!({"accounts":[{
            "id":"vendor", "packageName":"@acme/vendor", "title":"Vendor account",
            "program":"vendor-cli", "executable":executable,
            "authorizationHosts":["vendor.example","xn--bcher-kva.example"],
            "operations":{
                "check":{"label":"Check","args":["auth","status"],"result":{"type":"exit-codes","connected":0,"disconnected":1}},
                "connect":{"label":"Connect","args":["auth","login","argument with spaces"],"waitForUser":true,"cancellable":true},
                "profile":{"label":"Profile","args":[],"result":{"type":"json"}}
            }
        }]})
    }

    fn read(value: &Value) -> io::Result<Config> {
        parse(value.as_object().unwrap())
    }

    #[test]
    fn empty_settings_are_inert_and_configured_arguments_are_preserved() {
        let empty = read(&json!({})).unwrap();
        assert_eq!(empty.command_timeout_ms, 30_000);
        assert!(empty.accounts.is_empty());
        let config = read(&configured()).unwrap();
        let account = &config.accounts["vendor"];
        assert_eq!(
            account.operations["connect"].args[2],
            "argument with spaces"
        );
        assert_eq!(account.operations["connect"].result, ResultMode::Unchanged);
        assert!(account.operations["connect"].cancellable);
        assert!(account.operations["connect"].wait_for_user);
        assert_eq!(account.authorization_hosts.len(), 2);
        assert!(read(&json!({"commandTimeoutMs":1})).is_ok());
        assert!(read(&json!({"commandTimeoutMs":2_147_483_647u64})).is_ok());
    }

    #[test]
    fn registrations_refuse_duplicate_names_and_duplicate_package_ownership() {
        let original = configured();
        let mut duplicate = original.clone();
        duplicate["accounts"]
            .as_array_mut()
            .unwrap()
            .push(original["accounts"][0].clone());
        assert!(read(&duplicate).is_err());
        duplicate["accounts"][1]["id"] = json!("another");
        assert!(read(&duplicate).is_err());
        duplicate["accounts"][1]["packageName"] = json!("@acme/another");
        assert_eq!(read(&duplicate).unwrap().accounts.len(), 2);
    }

    #[test]
    fn check_requires_unambiguous_state_results_and_known_fields() {
        for result in [
            json!({"type":"unchanged"}),
            json!({"type":"exit-codes","connected":0,"disconnected":0}),
            json!({"type":"json","secret":true}),
        ] {
            let mut value = configured();
            value["accounts"][0]["operations"]["check"]["result"] = result;
            assert!(read(&value).is_err());
        }
        for field in ["authorizationHost", "operationsTypo"] {
            let mut value = configured();
            value["accounts"][0][field] = json!(true);
            assert!(read(&value).is_err());
        }
        let mut value = configured();
        value["accounts"][0]["operations"]
            .as_object_mut()
            .unwrap()
            .remove("check");
        assert!(read(&value).is_err());
        assert!(read(&json!({"accountsTypo":[]})).is_err());
    }

    #[test]
    fn malformed_values_fail_without_echoing_command_or_url_content() {
        for host in [
            "https://vendor.example/login?secret=private",
            "*.vendor.example",
            "Vendor.example",
            "vendor.example:443",
            "127.0.0.1",
            "127.00.0.1",
            "0x7f.0.0.0x1",
            "vendor.example.",
            "vendor..example",
        ] {
            let mut value = configured();
            value["accounts"][0]["authorizationHosts"] = json!([host]);
            let error = read(&value).unwrap_err().to_string();
            assert_eq!(error, "invalid CLI account settings");
        }
        for timeout in [json!(0), json!(2_147_483_648u64), json!(-1), json!(1.5)] {
            assert!(read(&json!({"commandTimeoutMs":timeout})).is_err());
        }
        for path in ["vendor-cli", "../vendor", "C:\\vendor.exe\0private"] {
            let mut value = configured();
            value["accounts"][0]["executable"] = json!(path);
            assert!(read(&value).is_err());
        }
        let mut value = configured();
        value["accounts"][0]["operations"]["connect"]["args"] = json!(["private\0argument"]);
        assert_eq!(
            read(&value).unwrap_err().to_string(),
            "invalid CLI account settings"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_accepts_native_local_paths_and_refuses_shell_or_device_paths() {
        for path in [
            r"C:\CLI tools\vendor.exe",
            r"C:\CLI tools\vendor.COM",
            r"\\?\C:\CLI tools\vendor.exe",
        ] {
            assert!(executable(path), "{path}");
        }
        for path in [
            r"C:\vendor.cmd",
            r"C:\vendor.bat",
            r"\\host\share\vendor.exe",
            r"\\?\UNC\host\share\vendor.exe",
            r"\\.\vendor.exe",
            r"C:\vendor.exe:stream.exe",
            r"C:vendor.exe",
            r"C:\parent\..\vendor.exe",
        ] {
            assert!(!executable(path), "{path}");
        }
    }
}
