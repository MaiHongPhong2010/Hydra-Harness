use super::*;
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Barrier},
};

fn source(root: &Path, document: &str) -> PathBuf {
    let directory = root.join("electron");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("browser-management.json"), document).unwrap();
    directory
}
fn candidate(origin: &str, access: Access) -> Site {
    Site {
        origin: origin.into(),
        access,
        media: Access::Block,
        location: Access::Block,
        notifications: Access::Block,
    }
}
fn ledger(directory: &Path) -> Value {
    serde_json::from_slice(&fs::read(directory.join(FILE)).unwrap()).unwrap()
}

#[test]
fn imports_the_electron_a18_object_and_preserves_exact_origin_decisions() {
    let root = tempfile::tempdir().unwrap();
    let original = include_str!("../tests/fixtures/browser-electron-sites.json");
    let electron = source(root.path(), original);
    let native = root.path().join("native");
    migrate(&native, Some(&electron)).unwrap();
    assert_eq!(list(&native).unwrap().len(), 3);
    assert!(!allowed(
        &native,
        &Url::parse("https://blocked.example.test/page").unwrap()
    )
    .unwrap());
    for address in [
        "http://blocked.example.test",
        "https://child.blocked.example.test",
        "https://blocked.example.test:8443",
    ] {
        assert!(allowed(&native, &Url::parse(address).unwrap()).unwrap());
    }
    let consent = Url::parse("https://consent.example.test").unwrap();
    assert!(can_request(&native, &consent, Permission::Camera).unwrap());
    assert!(can_request(&native, &consent, Permission::Microphone).unwrap());
    assert!(!can_request(&native, &consent, Permission::Location).unwrap());
    assert!(!can_request(&native, &consent, Permission::Notifications).unwrap());
    assert_eq!(ledger(&native)["electronImported"], true);
    assert_eq!(
        fs::read_to_string(electron.join("browser-management.json")).unwrap(),
        original
    );
    fs::write(
        electron.join("browser-management.json"),
        json!({"sites":{"https://new.example.test":{"access":"block","media":"block"}}})
            .to_string(),
    )
    .unwrap();
    migrate(&native, Some(&electron)).unwrap();
    assert_eq!(list(&native).unwrap().len(), 3);
    assert_eq!(list(&root.path().join("other-profile")).unwrap().len(), 0);
}

#[test]
fn ignores_invalid_origins_decisions_and_unsupported_electron_fields() {
    let root = tempfile::tempdir().unwrap();
    let electron = source(root.path(), &json!({"sites":{
        "https://good.test":{"access":"allow","media":"allow","location":"allow","notifications":"allow","unknown":"ignored"},
        "https://UPPER.test":{"access":"block","media":"block"},
        "https://path.test/page":{"access":"block","media":"block"},
        "https://port.test:443":{"access":"block","media":"block"},
        "https://name:secret@credential.test":{"access":"block","media":"block"},
        "file:///private":{"access":"block","media":"block"},
        "https://missing.test":{"access":"block"},
        "https://ask.test":{"access":"ask","media":"block"},
        "https://string.test":"block"
    }}).to_string());
    let native = root.path().join("native");
    migrate(&native, Some(&electron)).unwrap();
    let rows = list(&native).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].origin, "https://good.test");
    assert_eq!(rows[0].location, Access::Block);
    assert_eq!(rows[0].notifications, Access::Block);
}

#[test]
fn native_edits_win_a_stale_import_and_old_native_records_upgrade_atomically() {
    let root = tempfile::tempdir().unwrap();
    let native = root.path().join("native");
    fs::create_dir(&native).unwrap();
    fs::write(
        native.join(FILE),
        r#"{"sites":[{"origin":"https://kept.test","access":"block","media":"block"}]}"#,
    )
    .unwrap();
    let stale = vec![
        candidate("https://edited.test", Access::Block),
        candidate("https://kept.test", Access::Allow),
    ];
    let mut edited = candidate("https://edited.test", Access::Allow);
    edited.notifications = Access::Allow;
    set(&native, edited).unwrap();
    merge(&native, stale).unwrap();
    let rows = list(&native).unwrap();
    assert_eq!(
        rows.iter()
            .find(|row| row.origin == "https://edited.test")
            .unwrap()
            .notifications,
        Access::Allow
    );
    assert!(allowed(&native, &Url::parse("https://edited.test").unwrap()).unwrap());
    assert!(!allowed(&native, &Url::parse("https://kept.test").unwrap()).unwrap());
    assert_eq!(ledger(&native)["electronImported"], true);
    let removed = root.path().join("stale-after-removal");
    let snapshot = vec![candidate("https://removed.test", Access::Block)];
    remove(&removed, "https://removed.test").unwrap();
    merge(&removed, snapshot).unwrap();
    assert!(list(&removed).unwrap().is_empty());
}

#[test]
fn unavailable_or_bad_sources_retry_but_user_removal_permanently_closes_import() {
    let root = tempfile::tempdir().unwrap();
    let electron = root.path().join("electron");
    let native = root.path().join("native");
    migrate(&native, Some(&electron)).unwrap();
    assert!(!native.join(FILE).exists());
    source(root.path(), "{broken");
    migrate(&native, Some(&electron)).unwrap();
    assert!(!native.join(FILE).exists());
    let repaired = json!({"sites":{"https://retry.test":{"access":"block","media":"block"}}});
    source(root.path(), &repaired.to_string());
    migrate(&native, Some(&electron)).unwrap();
    assert_eq!(list(&native).unwrap().len(), 1);
    remove(&native, "https://retry.test/path").unwrap();
    migrate(&native, Some(&electron)).unwrap();
    assert!(list(&native).unwrap().is_empty());
    let removed_while_missing = root.path().join("removed-before-source");
    remove(&removed_while_missing, "https://retry.test").unwrap();
    migrate(&removed_while_missing, Some(&electron)).unwrap();
    assert!(list(&removed_while_missing).unwrap().is_empty());
}

#[test]
fn missing_site_object_is_empty_but_wrong_section_and_large_files_remain_retryable() {
    let root = tempfile::tempdir().unwrap();
    for document in ["{\"sites\":[]}", "{\"sites\":null}", "[]"] {
        let electron = source(root.path(), document);
        let native = root.path().join("native");
        migrate(&native, Some(&electron)).unwrap();
        assert!(!native.join(FILE).exists());
    }
    let electron = source(root.path(), "{}");
    let file = fs::OpenOptions::new()
        .write(true)
        .open(electron.join("browser-management.json"))
        .unwrap();
    file.set_len(16 * 1024 * 1024 + 1).unwrap();
    migrate(&root.path().join("oversize"), Some(&electron)).unwrap();
    assert!(!root.path().join("oversize").join(FILE).exists());
    source(root.path(), "{}");
    let native = root.path().join("empty");
    migrate(&native, Some(&electron)).unwrap();
    assert!(list(&native).unwrap().is_empty());
    assert_eq!(ledger(&native)["electronImported"], true);
}

#[test]
fn capped_import_keeps_native_rows_and_prioritizes_remaining_block_rules() {
    let root = tempfile::tempdir().unwrap();
    let native = root.path().join("native");
    fs::create_dir(&native).unwrap();
    let sites = (0..499)
        .map(|id| candidate(&format!("https://native-{id}.test"), Access::Allow))
        .collect();
    fs::write(
        native.join(FILE),
        serde_json::to_vec(&Records {
            sites,
            electron_imported: false,
        })
        .unwrap(),
    )
    .unwrap();
    let electron = source(
        root.path(),
        &json!({"sites":{
            "https://a-allow.test":{"access":"allow","media":"block"},
            "https://z-block.test":{"access":"block","media":"block"}
        }})
        .to_string(),
    );
    migrate(&native, Some(&electron)).unwrap();
    assert_eq!(list(&native).unwrap().len(), MAX_SITES);
    assert!(!allowed(&native, &Url::parse("https://z-block.test").unwrap()).unwrap());
    assert!(!list(&native)
        .unwrap()
        .iter()
        .any(|row| row.origin == "https://a-allow.test"));
    let before = fs::read(native.join(FILE)).unwrap();
    assert!(set(&native, candidate("https://extra.test", Access::Block)).is_err());
    assert_eq!(fs::read(native.join(FILE)).unwrap(), before);
}

#[test]
fn invalid_native_records_are_not_rewritten_even_when_the_import_snapshot_is_stale() {
    let root = tempfile::tempdir().unwrap();
    let native = root.path().join("native");
    fs::create_dir(&native).unwrap();
    for invalid in [
        b"{broken".as_slice(),
        br#"{"sites":[{"origin":"https://bad.test/path","access":"block","media":"block"}]}"#,
    ] {
        fs::write(native.join(FILE), invalid).unwrap();
        assert!(merge(&native, vec![candidate("https://new.test", Access::Block)]).is_err());
        assert!(set(&native, candidate("https://edit.test", Access::Block)).is_err());
        assert!(remove(&native, "https://bad.test").is_err());
        assert_eq!(fs::read(native.join(FILE)).unwrap(), invalid);
    }
}

#[test]
fn concurrent_stale_import_cannot_restore_a_removed_rule_or_overwrite_an_edit() {
    let root = tempfile::tempdir().unwrap();
    for iteration in 0..16 {
        let native = root.path().join(iteration.to_string());
        let barrier = Arc::new(Barrier::new(2));
        let writer_directory = native.clone();
        let writer_barrier = Arc::clone(&barrier);
        let writer = std::thread::spawn(move || {
            writer_barrier.wait();
            merge(
                &writer_directory,
                vec![
                    candidate("https://removed.test", Access::Block),
                    candidate("https://edited.test", Access::Block),
                ],
            )
            .unwrap();
        });
        barrier.wait();
        set(&native, candidate("https://edited.test", Access::Allow)).unwrap();
        remove(&native, "https://removed.test").unwrap();
        writer.join().unwrap();
        assert!(!list(&native)
            .unwrap()
            .iter()
            .any(|row| row.origin == "https://removed.test"));
        assert!(allowed(&native, &Url::parse("https://edited.test").unwrap()).unwrap());
        assert_eq!(ledger(&native)["electronImported"], true);
    }
}

#[test]
fn array_legacy_reader_keeps_its_existing_behavior_after_guarded_read_extraction() {
    let root = tempfile::tempdir().unwrap();
    let electron = source(root.path(), r#"{"history":[{"id":"visit"}],"sites":{}}"#);
    assert_eq!(
        super::super::legacy::rows(&electron, "history", 1)
            .unwrap()
            .unwrap(),
        vec![json!({"id":"visit"})]
    );
    assert!(super::super::legacy::rows(&electron, "missing", 1)
        .unwrap()
        .unwrap()
        .is_empty());
    assert!(super::super::legacy::rows(&electron, "sites", 1).is_err());
}

#[test]
fn long_compatible_source_origins_respect_the_native_byte_limit() {
    let root = tempfile::tempdir().unwrap();
    let mut entries = serde_json::Map::new();
    for id in 0..500 {
        let origin = format!("https://{id}.{}.test", "a".repeat(1800));
        assert_eq!(canonical(&origin).unwrap(), origin);
        entries.insert(origin, json!({"access":"block","media":"block"}));
    }
    let electron = source(root.path(), &json!({"sites":entries}).to_string());
    let native = root.path().join("native");
    migrate(&native, Some(&electron)).unwrap();
    assert!(fs::metadata(native.join(FILE)).unwrap().len() <= MAX_BYTES);
    let rows = list(&native).unwrap();
    assert!(!rows.is_empty() && rows.len() < MAX_SITES);
    assert!(rows.iter().all(|row| row.access == Access::Block));
    assert_eq!(ledger(&native)["electronImported"], true);
}

#[test]
fn existing_atomic_update_still_writes_and_a_failed_edit_leaves_exact_bytes() {
    let root = tempfile::tempdir().unwrap();
    store::update::<Value>(root.path(), "probe.json", 1024, |value| {
        *value = json!({"kept":"native"})
    })
    .unwrap();
    let before = fs::read(root.path().join("probe.json")).unwrap();
    assert!(
        store::try_update::<Value>(root.path(), "probe.json", 1024, |value| {
            *value = json!({"discarded":"partial edit"});
            Err(io::Error::other("synthetic validation failure"))
        })
        .is_err()
    );
    assert_eq!(fs::read(root.path().join("probe.json")).unwrap(), before);
    assert!(!fs::read_dir(root.path()).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));
}
