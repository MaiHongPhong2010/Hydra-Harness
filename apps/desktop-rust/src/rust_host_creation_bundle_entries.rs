//! Pure built-entry discovery for admitted generated packages; files remain unchecked.
//!
//! Default node/import/default conditions follow resolve.exports 2.0.3 declaration
//! order. Discovery selects its first target before checking the JavaScript suffix.
//! The package stage must subsequently check containment, existence and portability.

use super::creation_bundle_manifest::{ExportValue, Manifest};
use regex::Regex;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EntryKind {
    Runtime,
    Client,
}

/// A discovered target, not evidence that a contained built file exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub kind: EntryKind,
    pub row_id: Option<String>,
    pub specifier: String,
    pub target: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    MissingExport,
    InvalidPattern,
    UnsupportedRuntime,
    MissingClientExport,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::MissingExport => "generated runtime export is unavailable",
            Self::InvalidPattern => "generated export pattern is unsupported",
            Self::UnsupportedRuntime => "generated entries require built JavaScript targets",
            Self::MissingClientExport => "generated client packages require a built client export",
        })
    }
}

impl std::error::Error for Error {}

/// Discover every row target and required client export without reading or running files.
pub(super) fn resolve(manifest: &Manifest) -> Result<Vec<Entry>, Error> {
    let mut entries = Vec::with_capacity(manifest.rows.len() + usize::from(manifest.client));
    for row in &manifest.rows {
        let target = match &manifest.exports {
            Some(exports) => exported(exports, &subpath(&manifest.name, &row.name))?
                .ok_or(Error::MissingExport)?,
            None if row.name == manifest.name => {
                manifest.main.clone().unwrap_or_else(|| "./index.js".into())
            }
            None => format!(
                "./{}",
                row.name
                    .strip_prefix(&format!("{}/", manifest.name))
                    .ok_or(Error::MissingExport)?
            ),
        };
        built(&target)?;
        entries.push(Entry {
            kind: EntryKind::Runtime,
            row_id: Some(row.id.clone()),
            specifier: row.name.clone(),
            target,
        });
    }
    if manifest.client {
        let target = manifest
            .exports
            .as_ref()
            .ok_or(Error::MissingClientExport)
            .and_then(|exports| exported(exports, "./client")?.ok_or(Error::MissingClientExport))?;
        built(&target).map_err(|_| Error::MissingClientExport)?;
        entries.push(Entry {
            kind: EntryKind::Client,
            row_id: None,
            specifier: format!("{}/client", manifest.name),
            target,
        });
    }
    Ok(entries)
}

fn built(target: &str) -> Result<(), Error> {
    match std::path::Path::new(target)
        .extension()
        .and_then(|extension| extension.to_str())
    {
        Some("js" | "mjs" | "cjs") => Ok(()),
        _ => Err(Error::UnsupportedRuntime),
    }
}

fn subpath(name: &str, specifier: &str) -> String {
    if name == specifier || specifier == "." {
        return ".".into();
    }
    let suffix = specifier
        .strip_prefix(&format!("{name}/"))
        .unwrap_or(specifier);
    if suffix.starts_with("./") {
        suffix.into()
    } else {
        format!("./{suffix}")
    }
}

fn exported(exports: &ExportValue, entry: &str) -> Result<Option<String>, Error> {
    let mapping = match exports {
        ExportValue::Object(values)
            if values.first().is_some_and(|(key, _)| key.starts_with('.')) =>
        {
            values
        }
        _ => return Ok((entry == ".").then(|| first_target(exports)).flatten()),
    };
    if let Some((_, value)) = mapping.iter().find(|(key, _)| key == entry) {
        return Ok(first_target(value));
    }
    let mut selected: Option<(&str, &ExportValue, String)> = None;
    for (key, value) in mapping {
        if selected.as_ref().is_some_and(|(previous, _, _)| {
            key.encode_utf16().count() < previous.encode_utf16().count()
        }) {
            continue;
        }
        let replacement = if key.ends_with('/') && entry.starts_with(key) {
            Some(entry[key.len()..].to_owned())
        } else if key.len() > 1 {
            match key
                .char_indices()
                .find(|(index, character)| *index > 0 && *character == '*')
                .map(|(index, _)| index)
            {
                Some(star) => {
                    // Upstream interpolates the prefix and suffix into an anchored RegExp.
                    let expression = format!("^{}(.*){}$", &key[..star], &key[star + 1..]);
                    let pattern = Regex::new(&expression).map_err(|_| Error::InvalidPattern)?;
                    pattern
                        .captures(entry)
                        .and_then(|matches| matches.get(1))
                        .filter(|capture| !capture.as_str().is_empty())
                        .map(|capture| capture.as_str().to_owned())
                }
                None => None,
            }
        } else {
            None
        };
        if let Some(replacement) = replacement {
            selected = Some((key, value, replacement));
        }
    }
    let Some((_, value, replacement)) = selected else {
        return Ok(None);
    };
    Ok(first_target(value).map(|target| {
        if replacement.is_empty() {
            target
        } else if target.contains('*') {
            target.replace('*', &replacement)
        } else if target.ends_with('/') {
            target + &replacement
        } else {
            target
        }
    }))
}

fn first_target(value: &ExportValue) -> Option<String> {
    match value {
        ExportValue::String(value) => (!value.is_empty()).then(|| value.clone()),
        ExportValue::Array(values) => values.iter().find_map(first_target),
        ExportValue::Object(values) => values
            .iter()
            .find(|(condition, _)| matches!(condition.as_str(), "node" | "import" | "default"))
            .and_then(|(_, value)| first_target(value)),
        ExportValue::Null | ExportValue::Bool(_) | ExportValue::Number(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::creation_bundle_manifest::validate;
    use super::*;
    use serde_json::json;

    const NAME: &str = "@dsh-local/view-fixture";

    fn package(
        exports: Option<&str>,
        main: Option<&str>,
        modules: &[&str],
        client: bool,
    ) -> Manifest {
        let mut source = format!(
            r#"{{"name":"{NAME}","version":"1","dsh":{{"bundle":{{"patch":"./cordis.patch.yml"}}{}}}"#,
            if client { ",\"client\":{}" } else { "" }
        );
        if let Some(exports) = exports {
            source.push_str(&format!(",\"exports\":{exports}"));
        }
        if let Some(main) = main {
            source.push_str(&format!(",\"main\":{}", json!(main)));
        }
        source.push('}');
        let rows: Vec<_> = modules
            .iter()
            .enumerate()
            .map(|(index, module)| json!({"id":format!("{NAME}:{index}"),"name":module}))
            .collect();
        validate(
            NAME,
            source.as_bytes(),
            json!([{"insert":rows}]).to_string().as_bytes(),
        )
        .unwrap()
    }

    fn target(exports: &str) -> Result<String, Error> {
        resolve(&package(Some(exports), None, &[NAME], false))
            .map(|entries| entries[0].target.clone())
    }

    #[test]
    fn conditions_use_declaration_order_and_block_later_fallbacks() {
        assert_eq!(
            target(r#"{"default":"./default.js","node":"./node.js"}"#).unwrap(),
            "./default.js"
        );
        assert_eq!(
            target(r#"{"node":"./node.js","import":"./import.js"}"#).unwrap(),
            "./node.js"
        );
        assert_eq!(
            target(r#"{"require":"./require.js","import":"./import.mjs"}"#).unwrap(),
            "./import.mjs"
        );
        assert_eq!(
            target(r#"{"node":null,"default":"./fallback.js"}"#),
            Err(Error::MissingExport)
        );
        assert_eq!(
            target(r#"[null,{"browser":"./browser.js"},"./first.cjs","./second.js"]"#).unwrap(),
            "./first.cjs"
        );
        assert_eq!(
            target(r#"["./first.ts","./second.js"]"#),
            Err(Error::UnsupportedRuntime)
        );
    }

    #[test]
    fn exact_patterns_and_folders_preserve_module_identity() {
        let manifest = package(
            Some(
                r#"{"./*":"./all/*.js","./feature/*":"./specific/*.mjs","./feature/exact":"./exact.cjs","./legacy/":"./dist/"}"#,
            ),
            None,
            &[
                &format!("{NAME}/feature/exact"),
                &format!("{NAME}/feature/one"),
                &format!("{NAME}/legacy/two.js"),
            ],
            false,
        );
        let entries = resolve(&manifest).unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.target.as_str())
                .collect::<Vec<_>>(),
            ["./exact.cjs", "./specific/one.mjs", "./dist/two.js"]
        );
        assert_eq!(
            entries[0].row_id.as_deref(),
            Some(format!("{NAME}:0").as_str())
        );
        let blocked = package(
            Some(r#"{"./blocked":null,"./*":"./*.js"}"#),
            None,
            &[&format!("{NAME}/blocked")],
            false,
        );
        assert_eq!(resolve(&blocked), Err(Error::MissingExport));
    }

    #[test]
    fn absent_exports_allows_legacy_targets_but_explicit_null_never_does() {
        let manifest = package(None, None, &[NAME, &format!("{NAME}/worker.mjs")], false);
        assert_eq!(
            resolve(&manifest)
                .unwrap()
                .iter()
                .map(|entry| entry.target.as_str())
                .collect::<Vec<_>>(),
            ["./index.js", "./worker.mjs"]
        );
        assert_eq!(
            resolve(&package(None, Some("./main.cjs"), &[NAME], false)).unwrap()[0].target,
            "./main.cjs"
        );
        assert_eq!(target("null"), Err(Error::MissingExport));
        assert_eq!(
            target(r#"{"./other":"./other.js"}"#),
            Err(Error::MissingExport)
        );
        assert_eq!(target(r#""./unbuilt.ts""#), Err(Error::UnsupportedRuntime));
    }

    #[test]
    fn client_requires_its_own_built_export_without_legacy_fallback() {
        let manifest = package(
            Some(r#"{".":"./runtime.js","./client":{"import":"./client.mjs"}}"#),
            None,
            &[NAME],
            true,
        );
        let entries = resolve(&manifest).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].kind, EntryKind::Client);
        assert_eq!(entries[1].row_id, None);
        assert_eq!(entries[1].target, "./client.mjs");
        assert_eq!(
            resolve(&package(None, None, &[NAME], true)),
            Err(Error::MissingClientExport)
        );
        assert_eq!(
            resolve(&package(
                Some(r#"{".":"./runtime.js","./client":null}"#),
                None,
                &[NAME],
                true
            )),
            Err(Error::MissingClientExport)
        );
        assert_eq!(
            resolve(&package(
                Some(r#"{".":"./runtime.js","./client":"./client.ts"}"#),
                None,
                &[NAME],
                true
            )),
            Err(Error::MissingClientExport)
        );
    }
}
