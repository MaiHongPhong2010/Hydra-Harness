//! Discover confined imported hook documents and bind trust to their definitions.

use super::*;

#[derive(Default)]
pub(super) struct Content {
    pub labels: Vec<String>,
    pub digest: Option<String>,
    pub definitions: Vec<hooks::Hook>,
}

impl Content {
    pub fn trusted(&self, record: &Value) -> bool {
        self.digest
            .as_deref()
            .is_some_and(|digest| record["hookTrustDigest"].as_str() == Some(digest))
    }
}

pub(super) fn discover(
    files: &WorkspaceFiles,
    root: &Path,
    manifest: &Value,
    claude: bool,
) -> io::Result<Content> {
    let declaration = manifest
        .get("extensions")
        .and_then(|value| value.get("com.openai"))
        .and_then(|value| value.get("hooks"))
        .or_else(|| manifest.get("hooks"));
    let mut documents = Vec::new();
    if let Some(declaration) = declaration {
        let declarations = match declaration {
            Value::Array(values) => values.iter().collect::<Vec<_>>(),
            value => vec![value],
        };
        for (index, value) in declarations.into_iter().enumerate() {
            if let Some(path) = value.as_str() {
                let raw =
                    read_json(files, &inside(root, path)?, MAX_DOCUMENT)?.ok_or_else(invalid)?;
                documents.push((path.to_owned(), raw));
            } else if value.is_object() {
                documents.push((format!("manifest hooks {}", index + 1), value.clone()));
            } else {
                return Err(documents::invalid(
                    "manifest hooks must be paths or objects",
                ));
            }
        }
    } else {
        for path in ["hooks/hooks.json", "hooks.json"] {
            if let Some(raw) = read_json(files, &root.join(path), MAX_DOCUMENT)? {
                documents.push((path.into(), raw));
            }
        }
    }
    let mut content = Content::default();
    for (label, raw) in &documents {
        if !raw.is_object() {
            return Err(documents::invalid("hook configuration must be an object"));
        }
        let dialect = if claude { "claude-code" } else { "codex" };
        // Imported roots are supplied as environment variables at execution so path bytes stay out of shell source.
        let parsed = hooks::parse(raw, dialect, Some(root), None, 600_000)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if parsed.is_empty() {
            return Err(documents::invalid(
                "hook configuration contains no supported synchronous command hooks",
            ));
        }
        content.labels.push(label.clone());
        content.definitions.extend(parsed);
    }
    if !documents.is_empty() {
        let raw = Value::Array(documents.into_iter().map(|(_, raw)| raw).collect());
        content.digest = Some(hex(&Sha256::digest(stable_json(&raw).as_bytes())));
    }
    Ok(content)
}

/// Match the Node importer's sorted JSON, including JavaScript number rendering and key ordering.
fn stable_json(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(stable_json).collect::<Vec<_>>().join(",")
        ),
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|key| format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap(),
                        stable_json(&object[key])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        Value::Number(number) => {
            let number = number.as_f64().unwrap();
            if number == 0.0 {
                "0".into()
            } else {
                dragonbox_ecma::Buffer::new().format_finite(number).into()
            }
        }
        _ => serde_json::to_string(value).unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn command(text: &str) -> Value {
        json!({"hooks":{"PreToolUse":[{"matcher":"write","hooks":[{"type":"command","command":text}]}]}})
    }

    #[test]
    fn default_documents_and_explicit_declarations_share_stable_trust() {
        let temporary = tempfile::tempdir().unwrap();
        let files = WorkspaceFiles::open(temporary.path().into()).unwrap();
        fs::create_dir(temporary.path().join("hooks")).unwrap();
        let raw = command("exit 2");
        fs::write(temporary.path().join("hooks/hooks.json"), raw.to_string()).unwrap();
        let discovered = discover(&files, temporary.path(), &json!({}), false).unwrap();
        let declared = discover(
            &files,
            temporary.path(),
            &json!({"hooks":"hooks/hooks.json"}),
            false,
        )
        .unwrap();
        let inline = discover(
            &files,
            temporary.path(),
            &json!({"extensions":{"com.openai":{"hooks":raw}}}),
            false,
        )
        .unwrap();
        assert_eq!(discovered.labels, ["hooks/hooks.json"]);
        assert_eq!(discovered.definitions.len(), 1);
        assert_eq!(discovered.digest, declared.digest);
        assert_eq!(declared.digest, inline.digest);
        assert!(!discovered.trusted(&json!({})));
        assert!(discovered.trusted(&json!({"hookTrustDigest":discovered.digest})));
        assert_ne!(
            discovered.digest,
            discover(
                &files,
                temporary.path(),
                &json!({"hooks":command("exit 0")}),
                false,
            )
            .unwrap()
            .digest
        );
    }

    #[test]
    fn unsupported_empty_and_escaping_hook_documents_fail_validation() {
        let temporary = tempfile::tempdir().unwrap();
        let files = WorkspaceFiles::open(temporary.path().into()).unwrap();
        for value in [
            json!({}),
            json!(false),
            json!("../outside.json"),
            json!({"PreToolUse":[{"hooks":[{"type":"prompt","prompt":"ignored"}]}]}),
        ] {
            assert!(discover(&files, temporary.path(), &json!({"hooks":value}), false).is_err());
        }
        assert!(discover(&files, temporary.path(), &json!({}), false)
            .unwrap()
            .digest
            .is_none());
    }

    #[test]
    fn canonical_digest_matches_javascript_number_and_utf16_key_order() {
        let raw: Value = serde_json::from_str("{\"b\":1.0,\"a\":-0.0,\"big\":1e21,\"small\":1e-7,\"tiny\":0.000001,\"😀\":1,\"\\ue000\":2}").unwrap();
        assert_eq!(stable_json(&raw), "{\"a\":0,\"b\":1,\"big\":1e+21,\"small\":1e-7,\"tiny\":0.000001,\"😀\":1,\"\u{e000}\":2}");
    }

    #[test]
    fn claude_bundle_preserves_dialect_and_shell_variable_references() {
        let temporary = tempfile::tempdir().unwrap();
        let files = WorkspaceFiles::open(temporary.path().into()).unwrap();
        let raw = command("echo \"${CLAUDE_PLUGIN_ROOT}\"");
        let content = discover(&files, temporary.path(), &json!({"hooks":raw}), true).unwrap();
        assert_eq!(content.definitions[0].dialect, "claude-code");
        assert_eq!(
            content.definitions[0].command,
            "echo \"${CLAUDE_PLUGIN_ROOT}\""
        );
    }

    #[test]
    fn trust_and_revoke_control_only_current_enabled_valid_definitions() {
        let temporary = tempfile::tempdir().unwrap();
        let profile = temporary.path().join("profile");
        let root = temporary.path().join("bundle");
        fs::create_dir(&profile).unwrap();
        fs::create_dir_all(root.join(".codex-plugin")).unwrap();
        fs::write(
            root.join(".codex-plugin/plugin.json"),
            json!({"name":"hook-bundle","version":"1.0.0"}).to_string(),
        )
        .unwrap();
        fs::write(root.join("hooks.json"), command("exit 2").to_string()).unwrap();
        let runtime = Runtime::open(&profile).unwrap();
        let source = json!({"kind":"local","source":root,"sourceId":"1111111111111111"});
        let identity = runtime.install(&root, source.clone(), None).unwrap();
        let args = json!({"identityOrName":identity});
        assert!(runtime.active_hooks().unwrap().is_empty());
        runtime.edit(Operation::Enable, &args).unwrap();
        assert!(runtime.active_hooks().unwrap().is_empty());
        let digest = runtime
            .read()
            .unwrap()
            .select(&identity)
            .unwrap()
            .hooks
            .digest
            .clone()
            .unwrap();
        let review = |version: &str, digest: &str| json!({"identityOrName":identity,"review":{"version":version,"digest":digest}});
        assert!(runtime
            .edit(Operation::Trust, &review("1.0.0", "stale"))
            .is_err());
        assert!(runtime
            .edit(Operation::Trust, &review("0.9.0", &digest))
            .is_err());
        assert!(runtime.active_hooks().unwrap().is_empty());
        runtime
            .edit(Operation::Trust, &review("1.0.0", &digest))
            .unwrap();
        let active = runtime.active_hooks().unwrap();
        assert_eq!(active.len(), 1);
        assert!(runtime
            .active_hook_bundle(&identity, &active[0].revision, &active[0].digest)
            .unwrap());
        let reopened = Runtime::open(&profile).unwrap();
        assert_eq!(reopened.active_hooks().unwrap().len(), 1);
        reopened.edit(Operation::Untrust, &args).unwrap();
        assert!(reopened.active_hooks().unwrap().is_empty());
        assert!(!reopened
            .active_hook_bundle(&identity, &active[0].revision, &active[0].digest)
            .unwrap());
        assert!(enabled(&reopened.read().unwrap().select(&identity).unwrap().record).unwrap());
        reopened.edit(Operation::Trust, &args).unwrap();
        reopened.edit(Operation::Disable, &args).unwrap();
        assert!(reopened.active_hooks().unwrap().is_empty());
        reopened.edit(Operation::Enable, &args).unwrap();
        fs::write(
            root.join(".codex-plugin/plugin.json"),
            json!({"name":"hook-bundle","version":"1.1.0"}).to_string(),
        )
        .unwrap();
        // Even identical hook JSON may launch a different script after upgrading.
        fs::write(root.join("helper.txt"), "new version").unwrap();
        reopened.install(&root, source, None).unwrap();
        assert!(reopened.active_hooks().unwrap().is_empty());
        reopened.edit(Operation::Trust, &args).unwrap();
        let active = reopened.active_hooks().unwrap();
        assert_eq!(active.len(), 1);
        fs::write(active[0].plugin_root.join("changed.txt"), "tampered").unwrap();
        assert!(reopened.active_hooks().unwrap().is_empty());
        assert!(!reopened
            .active_hook_bundle(&identity, &active[0].revision, &active[0].digest)
            .unwrap());
    }
}
