//! Publish checked imported bundles without executing their content.

use cap_std::fs::OpenOptions;
use std::io::Write;

use super::*;

impl Runtime {
    /// Copy a local bundle into immutable storage and select its validated revision.
    /// New records and newly declared MCP servers start disabled.
    pub fn install(
        &self,
        root: &Path,
        source: Value,
        expected_name: Option<&str>,
    ) -> io::Result<String> {
        validate_source(&source)?;
        let input = WorkspaceFiles::open(root.to_owned())?;
        let (manifest, portable, claude) = manifest(&input, root)?;
        validate_manifest(&input, root, &manifest, claude)?;
        let name = manifest["name"]
            .as_str()
            .filter(|name| safe_name(name, 100) && !name.ends_with('.'))
            .ok_or_else(invalid)?;
        let version = manifest["version"].as_str().unwrap_or(if portable {
            "1.0.0"
        } else if claude {
            "unknown"
        } else {
            ""
        });
        if !safe_name(version, 100)
            || version.ends_with('.')
            || expected_name.is_some_and(|expected| expected != name)
            || (!portable && !claude && semver::Version::parse(version).is_err())
        {
            return Err(invalid());
        }
        let identity = format!("{name}@{}", source["sourceId"].as_str().unwrap());
        let files = WorkspaceFiles::open(self.profile.clone())?;
        let plugins = self.profile.join("plugins");
        let directory = files.open_private_directory(&plugins, true)?;
        let _lock = documents::lock(&directory, "registry.json", Duration::from_secs(2))?;
        let mut registry = registry(&files)?;
        for (other_identity, record) in records(&registry)? {
            locations(&files, other_identity, record)?;
            if other_identity != &identity && record["name"] == name {
                return Err(documents::invalid(
                    "this plugin name is already installed from another source",
                ));
            }
        }
        let previous = registry["plugins"].get(&identity).cloned();
        if previous.is_none() && records(&registry)?.len() >= 128 {
            return Err(invalid());
        }
        let mut versions = previous
            .as_ref()
            .and_then(|record| record["versions"].as_object().cloned())
            .unwrap_or_default();
        versions.insert(version.into(), json!({}));
        let mut record = json!({"name":name,"source":source,"activeVersion":version,
            "versions":versions,"enabled":previous.as_ref().is_some_and(|record| record["enabled"] == true),
            "mcp":previous.as_ref().map(|record| record["mcp"].clone()).unwrap_or_else(|| json!({}))});
        if let Some(trust) = previous
            .as_ref()
            // A new version may replace scripts referenced by an unchanged command.
            .filter(|record| record["activeVersion"] == version)
            .and_then(|record| record.get("hookTrustDigest"))
        {
            record["hookTrustDigest"] = trust.clone();
        }
        let (target, data) = locations(&files, &identity, &record)?;
        create_directories(&files, target.parent().ok_or_else(invalid)?)?;
        create_directories(&files, &data)?;
        let parent = target.parent().ok_or_else(invalid)?;
        let stage = parent.join(format!(".staging-{}", uuid::Uuid::new_v4()));
        files.open_private_directory(&stage, true)?;
        let result = (|| {
            copy_tree(&input, root, &files, &stage)?;
            let staged = Entry::read_at(&files, &identity, &record, stage.clone(), data.clone())?;
            validate_manifest(&files, &stage, &staged.manifest, claude)?;
            let mut mcp = Map::new();
            for server in &staged.servers {
                let saved = record["mcp"].get(&server.name).cloned().unwrap_or_else(
                    || json!({"enabled":false,"defaultToolsApprovalMode":"ask","toolApproval":{}}),
                );
                mcp.insert(server.name.clone(), saved);
            }
            record["mcp"] = Value::Object(mcp);
            record["versions"][version] = json!({
                "installedAt":chrono::Utc::now().to_rfc3339(), "sha256":staged.revision,
            });
            match files.open_private_directory(&target, false) {
                Ok(_) => {
                    if tree_digest(&files, &target)? != staged.revision {
                        return Err(documents::invalid(
                            "an immutable plugin version already exists with different bytes",
                        ));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let parent = files.open_private_directory(parent, false)?;
                    parent.rename(stage.file_name().unwrap(), &parent, version)?;
                }
                Err(error) => return Err(error),
            }
            Entry::read(&files, &identity, &record)?;
            registry["plugins"][&identity] = record;
            publish(&directory, &registry)?;
            Ok(identity.clone())
        })();
        match files.delete(&stage) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if result.is_ok() => return Err(error),
            Err(_) => {} // Preserve the installation error when staging cleanup also fails.
        }
        result
    }

    /// Withdraw one installed record while retaining immutable files and private data.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let files = WorkspaceFiles::open(self.profile.clone())?;
        let directory = files.open_private_directory(&self.profile.join("plugins"), true)?;
        let _lock = documents::lock(&directory, "registry.json", Duration::from_secs(2))?;
        let mut catalog = Catalog::read(&self.profile)?;
        let identity = catalog.select(name.trim())?.identity.clone();
        catalog.registry["plugins"]
            .as_object_mut()
            .unwrap()
            .remove(&identity);
        publish(&directory, &catalog.registry)
    }

    /// Change all records from a marketplace atomically, or withdraw them when absent.
    pub fn cascade(&self, source: &str, enable: Option<bool>) -> io::Result<()> {
        let files = WorkspaceFiles::open(self.profile.clone())?;
        let directory = files.open_private_directory(&self.profile.join("plugins"), true)?;
        let _lock = documents::lock(&directory, "registry.json", Duration::from_secs(2))?;
        let mut catalog = Catalog::read(&self.profile)?;
        let selected: Vec<_> = catalog
            .entries
            .iter()
            .filter(|entry| entry.record["source"]["marketplace"] == source)
            .collect();
        if enable == Some(true) && selected.iter().any(|entry| !entry.supported) {
            return Err(documents::invalid(
                "this marketplace contains installed capabilities not yet available in the Rust Host",
            ));
        }
        let records = catalog.registry["plugins"].as_object_mut().unwrap();
        for entry in selected {
            match enable {
                Some(value) => records.get_mut(&entry.identity).unwrap()["enabled"] = json!(value),
                None => {
                    records.remove(&entry.identity);
                }
            }
        }
        publish(&directory, &catalog.registry)
    }
}

fn validate_source(source: &Value) -> io::Result<()> {
    if !source.is_object()
        || !matches!(
            source["kind"].as_str(),
            Some("local" | "git" | "marketplace-local" | "marketplace-git")
        )
        || source["source"].as_str().is_none_or(|value| {
            value.is_empty() || value.len() > 2048 || value.chars().any(char::is_control)
        })
        || source["sourceId"].as_str().is_none_or(|value| {
            value.len() != 16 || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        || ["ref", "path", "marketplace"].into_iter().any(|field| {
            source.get(field).is_some_and(|value| {
                value.as_str().is_none_or(|value| {
                    value.is_empty() || value.len() > 2048 || value.chars().any(char::is_control)
                })
            })
        })
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_manifest(
    files: &WorkspaceFiles,
    root: &Path,
    manifest: &Value,
    claude: bool,
) -> io::Result<()> {
    if !manifest.is_object()
        || manifest
            .get("version")
            .is_some_and(|value| !value.is_string())
        || [
            "description",
            "application",
            "homepage",
            "repository",
            "license",
        ]
        .into_iter()
        .any(|field| manifest.get(field).is_some_and(|value| !value.is_string()))
    {
        return Err(invalid());
    }
    if claude {
        for field in [
            "commands",
            "agents",
            "lspServers",
            "monitors",
            "outputStyles",
            "themes",
            "settings",
            "dependencies",
            "bin",
            "apps",
            "interface",
        ] {
            if manifest.get(field).is_some() {
                return Err(documents::invalid(
                    "this Claude manifest declares an unsupported component",
                ));
            }
        }
        let directory = files.open_private_directory(root, false)?;
        for component in [
            "agents",
            "output-styles",
            "themes",
            "monitors",
            "bin",
            ".lsp.json",
            "settings.json",
        ] {
            match directory.symlink_metadata(component) {
                Ok(_) => {
                    return Err(documents::invalid(
                        "this Claude bundle contains an unsupported component",
                    ))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn create_directories(files: &WorkspaceFiles, path: &Path) -> io::Result<()> {
    let relative = path.strip_prefix(&files.root).map_err(|_| invalid())?;
    let mut current = files.root.clone();
    for component in relative.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(invalid());
        }
        current.push(component);
        files.open_private_directory(&current, true)?;
    }
    Ok(())
}

fn copy_tree(
    input: &WorkspaceFiles,
    root: &Path,
    output: &WorkspaceFiles,
    target: &Path,
) -> io::Result<()> {
    let mut pending = vec![(root.to_owned(), target.to_owned(), 0)];
    let (mut count, mut total) = (0, 0);
    while let Some((source, target, depth)) = pending.pop() {
        if depth > 64 {
            return Err(invalid());
        }
        let input_directory = input.open_private_directory(&source, false)?;
        let output_directory = output.open_private_directory(&target, false)?;
        for child in input_directory.entries()? {
            let child = child?;
            count += 1;
            if count > 4000 {
                return Err(invalid());
            }
            let name = child.file_name();
            if name.as_encoded_bytes().eq_ignore_ascii_case(b".git") {
                continue;
            }
            if name.to_str().is_none() {
                return Err(invalid());
            }
            let kind = child.file_type()?;
            let from = source.join(&name);
            let to = target.join(&name);
            if kind.is_dir() {
                input.open_private_directory(&from, false)?;
                output.open_private_directory(&to, true)?;
                pending.push((from, to, depth + 1));
            } else if kind.is_file() {
                let snapshot = input.snapshot(&from, MAX_FILE)?.ok_or_else(invalid)?;
                total += snapshot.bytes.len();
                if total > MAX_BUNDLE {
                    return Err(invalid());
                }
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use cap_std::fs::OpenOptionsExt;
                    options.mode(if snapshot.executable { 0o700 } else { 0o600 });
                }
                let mut file = output_directory.open_with(&name, &options)?;
                file.write_all(&snapshot.bytes)?;
                file.sync_all()?;
            } else {
                return Err(documents::invalid(
                    "imported bundles require regular files and directories",
                ));
            }
        }
    }
    Ok(())
}

fn publish(directory: &cap_std::fs::Dir, registry: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(registry)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_REGISTRY {
        return Err(invalid());
    }
    documents::publish(directory, "registry.json", &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(parent: &Path, name: &str, format: &str) -> PathBuf {
        let root = parent.join(name);
        fs::create_dir_all(root.join(format)).unwrap();
        fs::write(
            root.join(format).join("plugin.json"),
            serde_json::to_vec(&json!({"name":name,"version":"1.0.0"})).unwrap(),
        )
        .unwrap();
        root
    }

    fn source(root: &Path, id: &str) -> Value {
        json!({"kind":"marketplace-local","source":root,"sourceId":id,"marketplace":"example/catalog"})
    }

    #[test]
    fn codex_and_claude_publish_disabled_and_share_marketplace_lifecycle() {
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let runtime = Runtime::open(&profile).unwrap();
        for (name, format, id) in [
            ("codex", ".codex-plugin", "1111111111111111"),
            ("claude", ".claude-plugin", "2222222222222222"),
        ] {
            let root = fixture(temporary.path(), name, format);
            let identity = runtime
                .install(&root, source(&root, id), Some(name))
                .unwrap();
            let catalog = runtime.read().unwrap();
            let entry = catalog.select(&identity).unwrap();
            assert!(!enabled(&entry.record).unwrap());
            assert!(entry.supported);
            assert!(entry.data.is_dir());
            assert!(entry.root.join(format).join("plugin.json").is_file());
        }
        runtime.cascade("example/catalog", Some(true)).unwrap();
        assert!(runtime
            .read()
            .unwrap()
            .entries
            .iter()
            .all(|entry| enabled(&entry.record).unwrap()));
        runtime.cascade("example/catalog", Some(false)).unwrap();
        assert!(runtime
            .read()
            .unwrap()
            .entries
            .iter()
            .all(|entry| !enabled(&entry.record).unwrap()));
        let catalog = runtime.read().unwrap();
        let data = catalog.entries[0].data.clone();
        let root = catalog.entries[0].root.clone();
        runtime.cascade("example/catalog", None).unwrap();
        assert!(runtime.read().unwrap().entries.is_empty());
        assert!(data.is_dir() && root.is_dir());
    }

    #[test]
    fn immutable_versions_reject_changed_bytes_and_cached_tampering() {
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let runtime = Runtime::open(&profile).unwrap();
        let root = fixture(temporary.path(), "sample", ".codex-plugin");
        let source = source(&root, "1111111111111111");
        let identity = runtime.install(&root, source.clone(), None).unwrap();
        runtime
            .edit(Operation::Enable, &json!({"identityOrName":identity}))
            .unwrap();
        runtime.install(&root, source.clone(), None).unwrap();
        assert!(enabled(&runtime.read().unwrap().select(&identity).unwrap().record).unwrap());
        fs::write(root.join("changed.txt"), "new bytes").unwrap();
        assert!(runtime.install(&root, source, None).is_err());
        let catalog = runtime.read().unwrap();
        let entry = catalog.select(&identity).unwrap();
        assert!(entry.supported);
        fs::write(entry.root.join("tampered.txt"), "unexpected bytes").unwrap();
        assert!(!runtime.read().unwrap().select(&identity).unwrap().supported);
    }

    #[test]
    fn invalid_content_and_duplicate_names_never_publish() {
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let runtime = Runtime::open(&profile).unwrap();
        let root = fixture(temporary.path(), "sample", ".claude-plugin");
        assert!(runtime
            .install(&root, source(&root, "1111111111111111"), Some("different"))
            .is_err());
        fs::write(root.join(".mcp.json"), "{\"remote\":{\"url\":123}}").unwrap();
        assert!(runtime
            .install(&root, source(&root, "1111111111111111"), None)
            .is_err());
        assert!(runtime.read().unwrap().entries.is_empty());
        fs::remove_file(root.join(".mcp.json")).unwrap();
        runtime
            .install(&root, source(&root, "1111111111111111"), None)
            .unwrap();
        assert!(runtime
            .install(&root, source(&root, "2222222222222222"), None)
            .is_err());
        runtime.remove("sample").unwrap();
        assert!(runtime.read().unwrap().entries.is_empty());
    }

    #[test]
    fn hard_links_are_rejected_before_publication() {
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let runtime = Runtime::open(&profile).unwrap();
        let root = fixture(temporary.path(), "sample", ".codex-plugin");
        let outside = temporary.path().join("outside.txt");
        fs::write(&outside, "private").unwrap();
        fs::hard_link(&outside, root.join("linked.txt")).unwrap();
        assert!(runtime
            .install(&root, source(&root, "1111111111111111"), None)
            .is_err());
        assert!(runtime.read().unwrap().entries.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_rejected_even_when_the_target_is_inside() {
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let runtime = Runtime::open(&profile).unwrap();
        let root = fixture(temporary.path(), "sample", ".claude-plugin");
        std::os::unix::fs::symlink(".claude-plugin/plugin.json", root.join("linked.json")).unwrap();
        assert!(runtime
            .install(&root, source(&root, "1111111111111111"), None)
            .is_err());
        assert!(runtime.read().unwrap().entries.is_empty());
    }
}
