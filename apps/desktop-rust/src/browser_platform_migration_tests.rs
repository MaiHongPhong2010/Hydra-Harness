use super::{downloads, history, legacy};
use serde_json::{json, Value};
use std::{fs, path::{Path, PathBuf}, sync::{Arc, Barrier}};
use tauri::Url;

fn host() -> Url { Url::parse("http://127.0.0.1:3030/").unwrap() }
fn visit(id: &str, url: &str, date: &str) -> Value {
    json!({"id":id,"url":url,"title":"Imported visit","visitedAt":date})
}
fn receipt(id: &str, path: &Path, state: &str) -> Value {
    json!({"id":id,"url":"https://example.test/report","filename":"report.txt","path":path,
        "state":state,"startedAt":"2025-01-01T00:00:00.000Z"})
}
fn source(root: &Path, document: Value) -> PathBuf {
    let electron = root.join("electron");
    fs::create_dir_all(&electron).unwrap();
    fs::write(electron.join("browser-management.json"), document.to_string()).unwrap();
    electron
}
fn visits(root: &Path, electron: &Path) -> history::History {
    history::History::new(root.join("native"), host()).with_electron(Some(electron.to_owned()))
}
fn downloads(root: &Path, electron: &Path) -> downloads::History {
    downloads::History::new(root.join("native")).with_electron(Some(electron.to_owned()), host())
}

#[test]
fn imports_visits_once_and_upgrades_existing_native_array_without_changing_electron() {
    let root = tempfile::tempdir().unwrap();
    let electron = source(root.path(), json!({"history":[
        visit("imported","https://name:secret@example.test/page#fragment","2025-01-01T00:00:00.000Z"),
        visit("imported","https://example.test/duplicate","2025-01-01T00:00:00.000Z"),
        visit("native","https://example.test/collision","2025-01-01T00:00:00.000Z"),
        visit("host","http://localhost:3030/private","2025-01-01T00:00:00.000Z"),
        visit("file","file:///private","2025-01-01T00:00:00.000Z"),
        visit("bad-date","https://example.test/date","2025-02-31T00:00:00.000Z"), Value::Null
    ]}));
    let original = fs::read(electron.join("browser-management.json")).unwrap();
    fs::create_dir(root.path().join("native")).unwrap();
    fs::write(root.path().join("native/visits.json"), json!([visit("native","https://example.test/native","2026-01-01T00:00:00.000Z")]).to_string()).unwrap();
    let entries = visits(root.path(), &electron).list().unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 2);
    assert_eq!(entries[0]["url"], "https://example.test/native");
    assert_eq!(entries[1]["url"], "https://example.test/page");
    assert!(!entries.to_string().contains("secret"));
    let native: Value = serde_json::from_slice(&fs::read(root.path().join("native/visits.json")).unwrap()).unwrap();
    assert_eq!(native["electronImported"], true);
    visits(root.path(), &electron).remove("imported").unwrap();
    assert_eq!(visits(root.path(), &electron).list().unwrap().as_array().unwrap().len(), 1);
    visits(root.path(), &electron).clear().unwrap();
    assert!(visits(root.path(), &electron).list().unwrap().as_array().unwrap().is_empty());
    assert_eq!(fs::read(electron.join("browser-management.json")).unwrap(), original);
}

#[test]
fn imports_download_metadata_only_and_never_resumes_electron_transfers() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("report.txt");
    fs::write(&file, "keep downloaded bytes").unwrap();
    let electron = source(root.path(), json!({"downloads":[
        receipt("completed",&file,"completed"), receipt("completed",&file,"completed"),
        receipt("active",&file,"progressing"), receipt("cancelled",&file,"cancelled"),
        receipt("relative",Path::new("relative.txt"),"completed"),
        receipt("unc",Path::new(r"\\server\share\report.txt"),"completed"),
        receipt("ads",Path::new(r"C:\report.txt:secret"),"completed"),
        receipt("device",Path::new(r"\\.\NUL"),"completed"), Value::Null
    ]}));
    let original = fs::read(electron.join("browser-management.json")).unwrap();
    let history = downloads(root.path(), &electron);
    history.recover().unwrap();
    let entries = history.list().unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 3);
    let active = entries.as_array().unwrap().iter().find(|entry| entry["id"] == "active").unwrap();
    assert_eq!(active["state"], "interrupted");
    assert_eq!(active["path"], "");
    history.remove("completed").unwrap();
    assert!(!downloads(root.path(), &electron).list().unwrap().as_array().unwrap().iter().any(|entry| entry["id"] == "completed"));
    history.clear().unwrap();
    assert_eq!(downloads(root.path(), &electron).list().unwrap(), json!([]));
    assert_eq!(fs::read_to_string(file).unwrap(), "keep downloaded bytes");
    assert_eq!(fs::read(electron.join("browser-management.json")).unwrap(), original);
}

#[test]
fn retrying_a_repaired_source_imports_once_but_clearing_an_unavailable_source_stays_cleared() {
    let root = tempfile::tempdir().unwrap();
    let electron = source(root.path(), json!({}));
    fs::write(electron.join("browser-management.json"), b"{broken").unwrap();
    let history = visits(root.path(), &electron);
    let transfers = downloads(root.path(), &electron);
    assert_eq!(history.list().unwrap(), json!([]));
    transfers.recover().unwrap();
    assert_eq!(transfers.list().unwrap(), json!([]));
    fs::write(electron.join("browser-management.json"), json!({"history":[visit("retry","https://example.test/retry","2025-01-01T00:00:00.000Z")],
        "downloads":[receipt("retry",Path::new(""),"cancelled")]}).to_string()).unwrap();
    assert_eq!(history.list().unwrap().as_array().unwrap().len(), 1);
    assert_eq!(transfers.list().unwrap().as_array().unwrap().len(), 1);
    history.clear().unwrap();
    transfers.clear().unwrap();
    assert_eq!(visits(root.path(), &electron).list().unwrap(), json!([]));
    assert_eq!(downloads(root.path(), &electron).list().unwrap(), json!([]));
    let missing = root.path().join("missing");
    let native = root.path().join("after-clear");
    history::History::new(native.clone(), host()).with_electron(Some(missing.clone())).clear().unwrap();
    downloads::History::new(native.clone()).with_electron(Some(missing.clone()), host()).clear().unwrap();
    fs::create_dir(&missing).unwrap();
    fs::copy(electron.join("browser-management.json"), missing.join("browser-management.json")).unwrap();
    assert_eq!(history::History::new(native.clone(), host()).with_electron(Some(missing.clone())).list().unwrap(), json!([]));
    assert_eq!(downloads::History::new(native).with_electron(Some(missing), host()).list().unwrap(), json!([]));
}

#[test]
fn concurrent_import_and_clear_never_resurrect_legacy_records() {
    let root = tempfile::tempdir().unwrap();
    let electron = source(root.path(), json!({"history":[visit("old","https://example.test/old","2025-01-01T00:00:00.000Z")],
        "downloads":[receipt("old",Path::new(""),"cancelled")]}));
    for index in 0..8 {
        let native = root.path().join(format!("run-{index}"));
        let barrier = Arc::new(Barrier::new(2));
        let ready = barrier.clone();
        let profile = native.clone();
        let legacy = electron.clone();
        let reading = std::thread::spawn(move || {
            ready.wait();
            history::History::new(profile.clone(), host()).with_electron(Some(legacy.clone())).list().unwrap();
            downloads::History::new(profile).with_electron(Some(legacy), host()).list().unwrap();
        });
        barrier.wait();
        history::History::new(native.clone(), host()).with_electron(Some(electron.clone())).clear().unwrap();
        downloads::History::new(native.clone()).with_electron(Some(electron.clone()), host()).clear().unwrap();
        reading.join().unwrap();
        assert_eq!(history::History::new(native.clone(), host()).with_electron(Some(electron.clone())).list().unwrap(), json!([]));
        assert_eq!(downloads::History::new(native).with_electron(Some(electron.clone()), host()).list().unwrap(), json!([]));
    }
}

#[test]
fn importer_accepts_only_real_iso_dates_and_local_disk_download_paths() {
    assert!(legacy::valid_date("2024-02-29T23:59:59.999Z"));
    for date in ["2025-02-29T00:00:00.000Z", "2025-01-01T24:00:00.000Z", "2025-01-01T00:00:00Z", "2025-01-01T00:00:00.000+01:00"] {
        assert!(!legacy::valid_date(date), "{date}");
    }
    assert!(legacy::local_download_path(r"D:\Downloads\report.txt"));
    for path in [r"D:\Downloads\..\report.txt", r"\\server\share\report.txt", r"\\?\UNC\server\share\report.txt", r"C:\report.txt:secret", r"\\.\NUL", r"\report.txt", r"C:\NUL.txt", r"C:\report.txt."] {
        assert!(!legacy::local_download_path(path), "{path}");
    }
}

#[test]
fn removing_before_a_source_repair_closes_import_for_both_native_ledgers() {
    let root = tempfile::tempdir().unwrap();
    let electron = source(root.path(), json!({}));
    let native = root.path().join("native");
    fs::create_dir(&native).unwrap();
    fs::write(native.join("visits.json"), json!([visit("removed","https://example.test/removed","2025-01-01T00:00:00.000Z")]).to_string()).unwrap();
    fs::write(native.join("downloads.json"), json!({"entries":[receipt("removed",Path::new(""),"cancelled")]}).to_string()).unwrap();
    fs::write(electron.join("browser-management.json"), b"{broken").unwrap();
    visits(root.path(), &electron).remove("removed").unwrap();
    downloads(root.path(), &electron).remove("removed").unwrap();
    fs::write(electron.join("browser-management.json"), json!({
        "history":[visit("removed","https://example.test/removed","2025-01-01T00:00:00.000Z")],
        "downloads":[receipt("removed",Path::new(""),"cancelled")]
    }).to_string()).unwrap();
    assert_eq!(visits(root.path(), &electron).list().unwrap(), json!([]));
    assert_eq!(downloads(root.path(), &electron).list().unwrap(), json!([]));
}

#[test]
fn import_caps_preserve_existing_native_download_ids_and_leave_other_profiles_separate() {
    let root = tempfile::tempdir().unwrap();
    let history: Vec<_> = (0..1010).map(|id| visit(&id.to_string(), &format!("https://example.test/{id}"), "2025-01-01T00:00:00.000Z")).collect();
    let transfers: Vec<_> = (0..510).map(|id| receipt(&id.to_string(), Path::new(""), "cancelled")).collect();
    let electron = source(root.path(), json!({"history":history,"downloads":transfers}));
    let native = root.path().join("native");
    fs::create_dir(&native).unwrap();
    let mut existing = receipt("0", Path::new(""), "cancelled");
    existing["filename"] = json!("native-wins.txt");
    fs::write(native.join("downloads.json"), json!({"entries":[existing]}).to_string()).unwrap();
    assert_eq!(visits(root.path(), &electron).list().unwrap().as_array().unwrap().len(), 1000);
    let downloads = downloads(root.path(), &electron).list().unwrap();
    assert_eq!(downloads.as_array().unwrap().len(), 500);
    assert_eq!(downloads.as_array().unwrap().iter().find(|entry| entry["id"] == "0").unwrap()["filename"], "native-wins.txt");
    assert_eq!(history::History::new(root.path().join("other"), host()).list().unwrap(), json!([]));
    assert_eq!(downloads::History::new(root.path().join("other")).list().unwrap(), json!([]));
}

#[test]
fn invalid_native_counts_and_oversized_legacy_files_are_not_rewritten_by_import() {
    let root = tempfile::tempdir().unwrap();
    let electron = source(root.path(), json!({"history":[]}));
    let native = root.path().join("native");
    fs::create_dir(&native).unwrap();
    let entries: Vec<_> = (0..1001).map(|id| visit(&id.to_string(), "https://example.test/native", "2025-01-01T00:00:00.000Z")).collect();
    let original = json!(entries).to_string();
    fs::write(native.join("visits.json"), &original).unwrap();
    assert!(visits(root.path(), &electron).list().is_err());
    assert_eq!(fs::read_to_string(native.join("visits.json")).unwrap(), original);
    fs::OpenOptions::new().write(true).open(electron.join("browser-management.json")).unwrap().set_len(16 * 1024 * 1024 + 1).unwrap();
    assert!(legacy::rows(&electron, "history", 1000).is_err());
}
