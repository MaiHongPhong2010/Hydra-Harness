//! Bundled interpreter metadata and in-place payload resolution for the workspace dependency tool.

use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// Canonical runtime metadata. Legacy component fields are normalized when read.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PrimaryRuntimeManifest {
    pub desktop_version: String,
    pub platform: String,
    pub arch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload_digest: Option<String>,
    pub python: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pnpm: Option<String>,
    pub python_packages: BTreeMap<String, String>,
}

/// Absolute interpreter and package paths with the distributions recorded by the payload builder.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkspaceDependencies {
    pub python: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pnpm: Option<PathBuf>,
    pub python_packages: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_packages: Option<PathBuf>,
    pub python_distributions: BTreeMap<String, String>,
}

/// Stable preparation error reported by the model tool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct WorkspaceDependencyError {
    code: &'static str,
    message: String,
}

impl WorkspaceDependencyError {
    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn invalid_payload(message: impl Into<String>) -> Self {
        Self {
            code: "WORKSPACE_DEPENDENCY_INVALID_PAYLOAD",
            message: message.into(),
        }
    }

    pub fn preparation_failed(message: impl Into<String>) -> Self {
        Self {
            code: "WORKSPACE_DEPENDENCY_PREPARATION_FAILED",
            message: message.into(),
        }
    }

    fn filesystem(error: io::Error, missing: impl FnOnce() -> String) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::invalid_payload(missing())
        } else {
            Self::preparation_failed(format!("primary runtime: preparation failed: {error}"))
        }
    }
}

impl fmt::Display for WorkspaceDependencyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WorkspaceDependencyError {}

fn invalid_metadata() -> WorkspaceDependencyError {
    WorkspaceDependencyError::invalid_payload("primary runtime: invalid metadata")
}

fn version(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    let bytes = text.as_bytes();
    let mut offset = 0;
    for component in 0..3 {
        let start = offset;
        while offset < bytes.len() && bytes[offset].is_ascii_digit() {
            offset += 1;
        }
        if start == offset {
            return None;
        }
        if component < 2 {
            if bytes.get(offset) != Some(&b'.') {
                return None;
            }
            offset += 1;
        }
    }
    if offset == bytes.len() {
        return Some(text);
    }
    if !matches!(bytes[offset], b'-' | b'+') || offset + 1 == bytes.len() {
        return None;
    }
    bytes[offset + 1..]
        .iter()
        .copied()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        .then_some(text)
}

fn optional_version(value: Option<&Value>) -> Result<Option<String>, WorkspaceDependencyError> {
    value
        .map(|value| {
            version(value)
                .map(str::to_owned)
                .ok_or_else(invalid_metadata)
        })
        .transpose()
}

fn normalized_distribution(name: &str) -> String {
    let mut normalized = String::with_capacity(name.len());
    let mut separator = false;
    for byte in name.bytes() {
        if matches!(byte, b'-' | b'_' | b'.') {
            if !separator {
                normalized.push('-');
            }
            separator = true;
        } else {
            normalized.push(byte.to_ascii_lowercase() as char);
            separator = false;
        }
    }
    normalized
}

fn distribution_map(value: &Value) -> Result<BTreeMap<String, String>, WorkspaceDependencyError> {
    let object = value.as_object().ok_or_else(invalid_metadata)?;
    let mut names = BTreeSet::new();
    let mut distributions = BTreeMap::new();
    for (name, value) in object {
        let valid_name = name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
        let recorded_version = value.as_str().ok_or_else(invalid_metadata)?;
        let valid_version = recorded_version
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit)
            && recorded_version.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'!' | b'+' | b'-')
            });
        if !valid_name || !valid_version || !names.insert(normalized_distribution(name)) {
            return Err(invalid_metadata());
        }
        distributions.insert(name.clone(), recorded_version.to_owned());
    }
    Ok(distributions)
}

/// Validate untrusted runtime JSON and normalize the legacy component representation.
pub(super) fn parse_primary_runtime(
    value: &Value,
) -> Result<PrimaryRuntimeManifest, WorkspaceDependencyError> {
    let object = value.as_object().ok_or_else(invalid_metadata)?;
    let legacy = object.contains_key("components");
    let versions = if legacy {
        if ["python", "node", "pnpm"]
            .iter()
            .any(|key| object.contains_key(*key))
        {
            return Err(invalid_metadata());
        }
        object["components"]
            .as_object()
            .ok_or_else(invalid_metadata)?
    } else {
        object
    };
    let text = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(invalid_metadata)
    };
    let desktop_version = text("desktopVersion")?;
    let platform = text("platform")?;
    let arch = text("arch")?;
    if desktop_version.is_empty()
        || !["win32", "darwin", "linux"].contains(&platform)
        || !["x64", "arm64"].contains(&arch)
    {
        return Err(invalid_metadata());
    }
    let python = versions
        .get("python")
        .and_then(version)
        .ok_or_else(invalid_metadata)?;
    let node = optional_version(versions.get("node"))?;
    let pnpm = optional_version(versions.get("pnpm"))?;
    if pnpm.is_some() && node.is_none() {
        return Err(invalid_metadata());
    }
    let payload_digest = object
        .get("payloadDigest")
        .map(|value| {
            value
                .as_str()
                .filter(|text| {
                    text.len() == 64
                        && text
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                })
                .map(str::to_owned)
                .ok_or_else(invalid_metadata)
        })
        .transpose()?;
    let empty_map = Value::Object(Default::default());
    let packages = match object.get("pythonPackages") {
        Some(value) => value,
        None if legacy => &empty_map,
        None => return Err(invalid_metadata()),
    };
    let python_packages = distribution_map(packages)?;
    if legacy {
        for name in ["numpy", "pandas"] {
            let declared = versions
                .get(name)
                .and_then(version)
                .ok_or_else(invalid_metadata)?;
            if python_packages
                .iter()
                .any(|(key, recorded)| normalized_distribution(key) == name && recorded != declared)
            {
                return Err(WorkspaceDependencyError::invalid_payload(format!(
                    "primary runtime: conflicting {name} distribution version"
                )));
            }
        }
    }
    Ok(PrimaryRuntimeManifest {
        desktop_version: desktop_version.to_owned(),
        platform: platform.to_owned(),
        arch: arch.to_owned(),
        payload_digest,
        python: python.to_owned(),
        node,
        pnpm,
        python_packages,
    })
}

/// Read metadata without rewriting either supported representation.
pub(super) fn read_primary_runtime(
    root: &Path,
) -> Result<PrimaryRuntimeManifest, WorkspaceDependencyError> {
    let path = root.join("runtime.json");
    let bytes = fs::read(&path).map_err(|error| {
        WorkspaceDependencyError::filesystem(error, || {
            "primary runtime: runtime.json is missing".into()
        })
    })?;
    let value = serde_json::from_slice(&bytes).map_err(|error| {
        WorkspaceDependencyError::invalid_payload(format!(
            "primary runtime: runtime.json is not valid JSON: {error}"
        ))
    })?;
    parse_primary_runtime(&value)
}

/// Read metadata and reject a payload targeting another process platform or architecture.
pub(super) fn compatible_manifest(
    root: &Path,
) -> Result<PrimaryRuntimeManifest, WorkspaceDependencyError> {
    if !root.is_absolute() {
        return Err(WorkspaceDependencyError::invalid_payload(
            "workspace dependencies: source must be an absolute path",
        ));
    }
    let manifest = read_primary_runtime(root)?;
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    if manifest.platform != platform || manifest.arch != arch {
        return Err(WorkspaceDependencyError {
            code: "WORKSPACE_DEPENDENCY_UNSUPPORTED_PLATFORM",
            message: "primary runtime: incompatible platform or architecture".into(),
        });
    }
    Ok(manifest)
}

fn python_series(manifest: &PrimaryRuntimeManifest) -> String {
    manifest
        .python
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".")
}

/// Derive paths from already validated metadata. The root must be absolute.
pub(super) fn workspace_dependency_paths(
    root: &Path,
    manifest: &PrimaryRuntimeManifest,
) -> WorkspaceDependencies {
    let dependencies = root.join("dependencies");
    let windows = manifest.platform == "win32";
    let python = dependencies.join("python");
    let package_parent = if windows {
        python.join("Lib")
    } else {
        python
            .join("lib")
            .join(format!("python{}", python_series(manifest)))
    };
    WorkspaceDependencies {
        python: python.join(if windows { "python.exe" } else { "bin/python3" }),
        node: manifest.node.as_ref().map(|_| {
            dependencies
                .join("node")
                .join("bin")
                .join(if windows { "node.exe" } else { "node" })
        }),
        pnpm: manifest
            .pnpm
            .as_ref()
            .map(|_| dependencies.join("pnpm").join("bin").join("pnpm.mjs")),
        python_packages: package_parent.join("site-packages"),
        node_packages: manifest
            .node
            .as_ref()
            .map(|_| dependencies.join("node").join("node_modules")),
        python_distributions: manifest.python_packages.clone(),
    }
}

/// Return relocatable POSIX interpreter aliases after checking their exact sibling targets.
pub(super) fn primary_runtime_python_aliases(
    root: &Path,
    manifest: &PrimaryRuntimeManifest,
) -> Result<BTreeMap<PathBuf, PathBuf>, WorkspaceDependencyError> {
    let mut aliases = BTreeMap::new();
    if manifest.platform == "win32" {
        return Ok(aliases);
    }
    let interpreter = PathBuf::from(format!("python{}", python_series(manifest)));
    for name in ["python", "python3"] {
        let relative = PathBuf::from("dependencies/python/bin").join(name);
        let path = root.join(&relative);
        let entry = match fs::symlink_metadata(&path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(WorkspaceDependencyError::preparation_failed(format!(
                    "primary runtime: preparation failed: {error}"
                )))
            }
        };
        if !entry.file_type().is_symlink() {
            continue;
        }
        let target = fs::read_link(&path).map_err(|error| {
            WorkspaceDependencyError::filesystem(error, || {
                format!(
                    "primary runtime: invalid Python alias {}",
                    relative.display()
                )
            })
        })?;
        let sibling = path
            .parent()
            .expect("interpreter has a parent")
            .join(&interpreter);
        let regular_target = match fs::symlink_metadata(&sibling) {
            Ok(entry) => entry.is_file(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(WorkspaceDependencyError::preparation_failed(format!(
                    "primary runtime: preparation failed: {error}"
                )))
            }
        };
        if target.as_os_str() != interpreter.as_os_str() || !regular_target {
            return Err(WorkspaceDependencyError::invalid_payload(format!(
                "primary runtime: invalid Python alias {}",
                relative.display()
            )));
        }
        aliases.insert(relative, interpreter.clone());
    }
    Ok(aliases)
}

/// Require all declared commands to be files and package roots to be directories.
pub(super) fn validate_payload_entries(
    paths: &WorkspaceDependencies,
) -> Result<(), WorkspaceDependencyError> {
    for (path, directory) in [
        (Some(&paths.python), false),
        (paths.node.as_ref(), false),
        (paths.pnpm.as_ref(), false),
        (Some(&paths.python_packages), true),
        (paths.node_packages.as_ref(), true),
    ] {
        let Some(path) = path else { continue };
        let kind = if directory { "directory" } else { "file" };
        let missing = || format!("primary runtime: expected {kind} at {}", path.display());
        let entry = fs::metadata(path)
            .map_err(|error| WorkspaceDependencyError::filesystem(error, missing))?;
        if (directory && !entry.is_dir()) || (!directory && !entry.is_file()) {
            return Err(WorkspaceDependencyError::invalid_payload(missing()));
        }
    }
    Ok(())
}

/// Validate a carrier in place and return explicit paths without executing commands or changing PATH.
pub(super) fn resolve_primary_runtime(
    source: &Path,
) -> Result<WorkspaceDependencies, WorkspaceDependencyError> {
    let manifest = compatible_manifest(source)?;
    primary_runtime_python_aliases(source, &manifest)?;
    let paths = workspace_dependency_paths(source, &manifest);
    validate_payload_entries(&paths)?;
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata() -> Value {
        json!({
            "desktopVersion": "0.9.0", "platform": "win32", "arch": "x64",
            "python": "3.12.10", "pythonPackages": {"Pillow": "11.2.0", "numpy": "2.2.6"}
        })
    }

    #[test]
    fn manifest_preserves_distribution_versions_and_normalizes_legacy_components() {
        let flat = metadata();
        let parsed = parse_primary_runtime(&flat).unwrap();
        assert_eq!(parsed.python_packages["Pillow"], "11.2.0");
        let legacy = json!({
            "desktopVersion": "0.9.0", "platform": "win32", "arch": "x64",
            "components": {"python": "3.12.10", "numpy": "2.2.6", "pandas": "2.2.3"},
            "pythonPackages": flat["pythonPackages"]
        });
        assert_eq!(parse_primary_runtime(&legacy).unwrap(), parsed);
        let mut no_distributions = legacy;
        no_distributions
            .as_object_mut()
            .unwrap()
            .remove("pythonPackages");
        assert!(parse_primary_runtime(&no_distributions)
            .unwrap()
            .python_packages
            .is_empty());
    }

    #[test]
    fn malformed_mixed_and_colliding_metadata_is_rejected() {
        let mut cases = Vec::new();
        for (key, invalid) in [
            ("python", json!("3.12")),
            ("python", json!("3.12.10+")),
            ("platform", json!("windows")),
            ("arch", json!("x86")),
            ("desktopVersion", json!("")),
            ("node", Value::Null),
            ("pnpm", json!("10.0.0")),
            ("payloadDigest", json!("A".repeat(64))),
            (
                "pythonPackages",
                json!({"Pillow": "11.0.0", "pillow": "11.0.0"}),
            ),
            ("pythonPackages", json!({"a._-b": "1", "a-b": "2"})),
            ("pythonPackages", json!({"bad/name": "1.0"})),
            ("pythonPackages", json!({"good": "invalid"})),
        ] {
            let mut value = metadata();
            value[key] = invalid;
            cases.push(value);
        }
        let mut mixed = metadata();
        mixed["components"] = json!({"python": "3.12.10", "numpy": "2.2.6", "pandas": "2.2.3"});
        cases.push(mixed);
        let mut missing = metadata();
        missing.as_object_mut().unwrap().remove("pythonPackages");
        cases.push(missing);
        cases.push(json!({"desktopVersion":"1","platform":"linux","arch":"x64","components":{"python":"3.12.1","numpy":"1.2.3","pandas":"2.2.3"},"pythonPackages":{"NumPy":"2.0.0"}}));
        for value in cases {
            assert_eq!(
                parse_primary_runtime(&value).unwrap_err().code(),
                "WORKSPACE_DEPENDENCY_INVALID_PAYLOAD",
                "{value}"
            );
        }
    }

    #[test]
    fn path_derivation_omits_unbundled_commands_and_uses_platform_layout() {
        let mut manifest = parse_primary_runtime(&metadata()).unwrap();
        let root = Path::new("payload");
        let windows = workspace_dependency_paths(root, &manifest);
        assert_eq!(windows.python, root.join("dependencies/python/python.exe"));
        assert_eq!(
            windows.python_packages,
            root.join("dependencies/python/Lib/site-packages")
        );
        assert!(windows.node.is_none() && windows.pnpm.is_none());
        manifest.platform = "linux".into();
        manifest.node = Some("24.0.0".into());
        manifest.pnpm = Some("10.0.0".into());
        let unix = workspace_dependency_paths(root, &manifest);
        assert_eq!(unix.python, root.join("dependencies/python/bin/python3"));
        assert_eq!(
            unix.python_packages,
            root.join("dependencies/python/lib/python3.12/site-packages")
        );
        assert_eq!(unix.node, Some(root.join("dependencies/node/bin/node")));
        assert_eq!(unix.pnpm, Some(root.join("dependencies/pnpm/bin/pnpm.mjs")));
        assert_eq!(
            serde_json::to_value(&unix).unwrap()["pythonDistributions"]["Pillow"],
            "11.2.0"
        );
    }

    #[test]
    fn manifest_accepts_recorded_prereleases_and_python_distribution_versions() {
        let mut value = metadata();
        value["python"] = json!("3.13.0-rc.1");
        value["node"] = json!("24.0.0+build.42");
        value["pnpm"] = json!("10.1.0");
        value["payloadDigest"] = json!("abcdef0123456789".repeat(4));
        value["pythonPackages"] = json!({"some_package": "1!2.0.0rc1+local.1"});
        let manifest = parse_primary_runtime(&value).unwrap();
        assert_eq!(manifest.python, "3.13.0-rc.1");
        assert_eq!(manifest.node.as_deref(), Some("24.0.0+build.42"));
        assert_eq!(
            manifest.python_packages["some_package"],
            "1!2.0.0rc1+local.1"
        );
    }

    fn native_metadata() -> Value {
        let mut value = metadata();
        value["platform"] = json!(match std::env::consts::OS {
            "windows" => "win32",
            "macos" => "darwin",
            other => other,
        });
        value["arch"] = json!(match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        });
        value
    }

    #[test]
    fn in_place_resolution_checks_all_declared_entries_and_target_without_execution() {
        let root = tempfile::tempdir().unwrap();
        let metadata = native_metadata();
        let manifest = parse_primary_runtime(&metadata).unwrap();
        fs::write(root.path().join("runtime.json"), metadata.to_string()).unwrap();
        let paths = workspace_dependency_paths(root.path(), &manifest);
        fs::create_dir_all(paths.python.parent().unwrap()).unwrap();
        fs::create_dir_all(&paths.python_packages).unwrap();
        assert_eq!(
            resolve_primary_runtime(root.path()).unwrap_err().code(),
            "WORKSPACE_DEPENDENCY_INVALID_PAYLOAD"
        );
        fs::write(&paths.python, b"fixture executable is never run").unwrap();
        assert_eq!(resolve_primary_runtime(root.path()).unwrap(), paths);
        assert_eq!(
            fs::read_to_string(root.path().join("runtime.json")).unwrap(),
            metadata.to_string()
        );
        fs::remove_dir(&paths.python_packages).unwrap();
        fs::write(&paths.python_packages, b"not a package directory").unwrap();
        assert!(resolve_primary_runtime(root.path()).is_err());
        let mut foreign = metadata;
        foreign["platform"] = json!(if manifest.platform == "win32" {
            "linux"
        } else {
            "win32"
        });
        fs::write(root.path().join("runtime.json"), foreign.to_string()).unwrap();
        assert_eq!(
            resolve_primary_runtime(root.path()).unwrap_err().code(),
            "WORKSPACE_DEPENDENCY_UNSUPPORTED_PLATFORM"
        );
        assert_eq!(
            compatible_manifest(Path::new("relative"))
                .unwrap_err()
                .code(),
            "WORKSPACE_DEPENDENCY_INVALID_PAYLOAD"
        );
    }

    #[test]
    fn optional_node_and_pnpm_require_every_declared_command_and_package_root() {
        let root = tempfile::tempdir().unwrap();
        let mut metadata = native_metadata();
        metadata["node"] = json!("24.0.0");
        metadata["pnpm"] = json!("10.0.0");
        fs::write(root.path().join("runtime.json"), metadata.to_string()).unwrap();
        let manifest = parse_primary_runtime(&metadata).unwrap();
        let paths = workspace_dependency_paths(root.path(), &manifest);
        fs::create_dir_all(paths.python.parent().unwrap()).unwrap();
        fs::create_dir_all(&paths.python_packages).unwrap();
        fs::write(&paths.python, b"python fixture").unwrap();
        let node = paths.node.as_ref().unwrap();
        let pnpm = paths.pnpm.as_ref().unwrap();
        for command in [node, pnpm] {
            assert_eq!(
                resolve_primary_runtime(root.path()).unwrap_err().code(),
                "WORKSPACE_DEPENDENCY_INVALID_PAYLOAD"
            );
            fs::create_dir_all(command.parent().unwrap()).unwrap();
            fs::write(command, b"command fixture").unwrap();
        }
        assert!(resolve_primary_runtime(root.path()).is_err());
        fs::create_dir_all(paths.node_packages.as_ref().unwrap()).unwrap();
        assert_eq!(resolve_primary_runtime(root.path()).unwrap(), paths);
        fs::write(root.path().join("runtime.json"), [0xff, 0xfe]).unwrap();
        assert_eq!(
            resolve_primary_runtime(root.path()).unwrap_err().code(),
            "WORKSPACE_DEPENDENCY_INVALID_PAYLOAD"
        );
    }

    #[cfg(unix)]
    #[test]
    fn python_aliases_accept_only_exact_regular_sibling_targets() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let mut manifest = parse_primary_runtime(&metadata()).unwrap();
        manifest.platform = "linux".into();
        let bin = root.path().join("dependencies/python/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("python3.12"), b"interpreter").unwrap();
        symlink("python3.12", bin.join("python3")).unwrap();
        assert_eq!(
            primary_runtime_python_aliases(root.path(), &manifest)
                .unwrap()
                .len(),
            1
        );
        fs::remove_file(bin.join("python3")).unwrap();
        symlink("./python3.12", bin.join("python3")).unwrap();
        assert!(primary_runtime_python_aliases(root.path(), &manifest).is_err());
        fs::remove_file(bin.join("python3")).unwrap();
        fs::remove_file(bin.join("python3.12")).unwrap();
        symlink("elsewhere", bin.join("python3.12")).unwrap();
        symlink("python3.12", bin.join("python3")).unwrap();
        assert!(primary_runtime_python_aliases(root.path(), &manifest).is_err());
    }
}
