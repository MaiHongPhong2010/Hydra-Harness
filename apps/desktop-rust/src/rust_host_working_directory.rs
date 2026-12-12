//! Durable local working-directory selection and its required model context.

use serde_json::{json, Value};
use std::{
    io,
    path::{Component, Path},
};
use uuid::Uuid;

pub(super) const CHANGE: &str = "workspace-root/change";
const SECTION: &str = "working-directory:current";
const SOURCE: &str = "@hydraharness/harness-system-prompt";
const NOTICE_KIND: &str = "working-directory";
const CONTEXT_PREFIX: &str =
    "Current runtime context. This snapshot supersedes earlier runtime-context snapshots.\n\n";

/// Validated directory and the unavailable prior selection when recovery is required.
pub(super) struct Resolved {
    pub path: String,
    pub recovered_from: Option<String>,
}

fn malformed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "WORKING_DIRECTORY_INVALID: an absolute directory path is required",
    )
}

fn outside() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "WORKING_DIRECTORY_INVALID: the directory is outside the original project",
    )
}

fn absolute(value: &str) -> io::Result<&Path> {
    let path = Path::new(value);
    if value.is_empty() || value.contains('\0') || !path.is_absolute() {
        return Err(malformed());
    }
    Ok(path)
}

fn contains(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        let fold = |part: Component<'_>| part.as_os_str().to_string_lossy().to_uppercase();
        let mut parts = path.components().map(fold);
        root.components()
            .map(fold)
            .all(|part| parts.next().as_ref() == Some(&part))
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

fn directory(path: &Path) -> io::Result<String> {
    if !path.metadata()?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "WORKING_DIRECTORY_NOT_FOUND: the path is not a directory",
        ));
    }
    super::workspace::canonical_directory(path)
}

fn original_root(original: &str) -> io::Result<String> {
    let saved = absolute(original)?;
    let canonical = directory(saved)?;
    let current = Path::new(&canonical);
    if !contains(saved, current) || !contains(current, saved) {
        return Err(outside());
    }
    Ok(canonical)
}

/// Fold this Session's selected events without inheriting its parent's directory moves.
pub(super) fn current(events: &[Value], seed_length: u64) -> io::Result<Option<String>> {
    let mut current = None;
    for event in events {
        if event["type"] != CHANGE {
            continue;
        }
        let seq = event["seq"].as_u64().ok_or_else(malformed)?;
        if seq < seed_length {
            continue;
        }
        let cwd = event["data"]["cwd"].as_str().ok_or_else(malformed)?;
        absolute(cwd)?;
        current = Some(cwd.to_owned());
    }
    Ok(current)
}

/// Validate an absolute Host-selected directory within the original project grant.
pub(super) fn requested(original: &str, input: &str) -> io::Result<String> {
    let root = original_root(original)?;
    let target = absolute(input)?;
    if target.components().any(|part| part == Component::ParentDir)
        || !contains(Path::new(&root), target)
    {
        return Err(outside());
    }
    let canonical = directory(target)?;
    if !contains(Path::new(&root), Path::new(&canonical)) {
        return Err(outside());
    }
    Ok(canonical)
}

/// Recover a missing or unsafe recorded selection only while its original project is valid.
pub(super) fn resolve(original: &str, recorded: Option<&str>) -> io::Result<Resolved> {
    let root = original_root(original)?;
    let Some(recorded) = recorded else {
        return Ok(Resolved {
            path: root,
            recovered_from: None,
        });
    };
    let target = match absolute(recorded) {
        Ok(target)
            if !target.components().any(|part| part == Component::ParentDir)
                && contains(Path::new(&root), target) =>
        {
            target
        }
        _ => {
            return Ok(Resolved {
                path: root,
                recovered_from: Some(recorded.to_owned()),
            })
        }
    };
    match directory(target) {
        Ok(canonical) if contains(Path::new(&root), Path::new(&canonical)) => Ok(Resolved {
            path: canonical,
            recovered_from: None,
        }),
        Ok(_) => Ok(Resolved {
            path: root,
            recovered_from: Some(recorded.to_owned()),
        }),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(Resolved {
                path: root,
                recovered_from: Some(recorded.to_owned()),
            })
        }
        Err(error) => Err(error),
    }
}

fn line(path: &str) -> String {
    format!("Current working directory: {}.", json!(path))
}

/// Create the required context from literal path bytes and retain its named attribution.
pub(super) fn snapshot(path: &str) -> Value {
    let line = line(path);
    json!({
        "role":"user","id":Uuid::new_v4().to_string(),
        "content":[{"type":"text","text":format!("{CONTEXT_PREFIX}{line}")}],
        "source":{"kind":"plugin","plugin":SOURCE,"form":"snapshot",
            "sections":[{"name":SECTION,"text":line}]}
    })
}

/// Match the owned snapshot message while ignoring event envelopes and generated message IDs.
pub(super) fn matches_snapshot(event: &Value, path: &str) -> bool {
    if event["type"] != "user/message" {
        return false;
    }
    let message = &event["data"];
    let expected_line = line(path);
    message["role"] == "user"
        && message["content"]
            == json!([{"type":"text","text":format!("{CONTEXT_PREFIX}{expected_line}")}])
        && message["source"]
            == json!({"kind":"plugin","plugin":SOURCE,"form":"snapshot",
                "sections":[{"name":SECTION,"text":expected_line}]})
}

/// Describe a committed move with the source reserved for directory transition notices.
pub(super) fn notice(previous: &str, current: &str, recovered: bool) -> Value {
    let previous = json!(previous);
    let current = json!(current);
    let text = if recovered {
        format!("The working directory {previous} is unavailable. The working directory is now {current}.")
    } else {
        format!("The working directory changed from {previous} to {current}.")
    };
    json!({"role":"user","id":Uuid::new_v4().to_string(),
        "content":[{"type":"text","text":text}],"source":{"kind":NOTICE_KIND}})
}

/// Identify a directory notice in the inbox before the first turn.
pub(super) fn is_notice(message: &Value) -> bool {
    message["role"] == "user" && message["source"]["kind"] == NOTICE_KIND
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn canonical(path: &Path) -> String {
        super::super::workspace::canonical_directory(path).unwrap()
    }

    #[test]
    fn replay_ignores_inherited_and_model_selected_directory_changes() {
        let root = tempfile::tempdir().unwrap();
        let root = canonical(root.path());
        let inherited = json!({"type":CHANGE,"seq":0,"data":{"cwd":"invalid inherited path"}});
        let legacy = json!({"type":"working-directory/change","seq":2,"data":{"cwd":root}});
        assert_eq!(current(&[inherited.clone(), legacy], 1).unwrap(), None);
        let selected = json!({"type":CHANGE,"seq":1,"data":{"cwd":root}});
        assert_eq!(current(&[inherited, selected], 1).unwrap(), Some(root));
        assert!(current(
            &[json!({"type":CHANGE,"seq":1,"data":{"cwd":"relative"}})],
            0
        )
        .is_err());
    }

    #[test]
    fn directory_selection_stays_in_the_original_root_and_recovers_missing_children() {
        let root = tempfile::tempdir().unwrap();
        let sibling = tempfile::tempdir().unwrap();
        let original = canonical(root.path());
        let nested = root.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let selected = canonical(&nested);
        assert_eq!(requested(&original, &selected).unwrap(), selected);
        assert!(requested(&original, &canonical(sibling.path())).is_err());
        assert!(requested(&original, "relative").is_err());
        assert!(requested(&original, &format!("{original}/../outside")).is_err());
        assert!(resolve(&original, Some(&selected))
            .unwrap()
            .recovered_from
            .is_none());
        fs::remove_dir(&nested).unwrap();
        let recovered = resolve(&original, Some(&selected)).unwrap();
        assert_eq!(recovered.path, original);
        assert_eq!(recovered.recovered_from, Some(selected));
        let file = root.path().join("file");
        fs::write(&file, "data").unwrap();
        let recovered = resolve(&original, file.to_str()).unwrap();
        assert_eq!(recovered.path, original);
        assert!(recovered.recovered_from.is_some());
        assert!(resolve(&format!("{original}/absent"), None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn linked_targets_cannot_move_the_recorded_project_authority() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let sibling = tempfile::tempdir().unwrap();
        let original = canonical(root.path());
        let link = root.path().join("outside");
        symlink(sibling.path(), &link).unwrap();
        assert!(requested(&original, link.to_str().unwrap()).is_err());
        let resolved = resolve(&original, link.to_str()).unwrap();
        assert_eq!(resolved.path, original);
        assert!(resolved.recovered_from.is_some());
        assert!(resolve(link.to_str().unwrap(), None).is_err());
    }

    #[test]
    fn snapshots_and_notices_quote_paths_as_literal_json() {
        let path = "C:\\a\"quoted\\{{model}}";
        let message = snapshot(path);
        let event = json!({"type":"user/message","data":message});
        assert!(matches_snapshot(&event, path));
        assert!(!matches_snapshot(&event, "another"));
        assert_eq!(
            event["data"]["source"]["sections"][0]["text"],
            format!("Current working directory: {}.", json!(path))
        );
        let mut malformed = event.clone();
        malformed["data"]["content"][0]["text"] = json!("different text");
        assert!(!matches_snapshot(&malformed, path));
        let moved = notice("/before", "/after", false);
        assert_eq!(moved["source"]["kind"], "working-directory");
        assert_eq!(
            moved["content"][0]["text"],
            "The working directory changed from \"/before\" to \"/after\"."
        );
        let recovered = notice("/before", "/after", true);
        assert_eq!(recovered["content"][0]["text"], "The working directory \"/before\" is unavailable. The working directory is now \"/after\".");
    }
}
