//! Browser-owned records shared by trusted desktop windows.
use super::profile_store::{self, read_bounded, timestamp, ELECTRON_RECORDS};
use cap_std::fs::Dir;
use gtk::glib;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, Once},
};
use tauri::Url;

const RECORDS: &str = "downloads.json";
const MAX_RECORDS: usize = 500;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Progressing,
    Completed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    url: String,
    filename: String,
    file: Option<String>,
    state: State,
    started_at: String,
    ended_at: Option<String>,
}

impl Entry {
    fn path(&self) -> Option<PathBuf> {
        Url::parse(self.file.as_deref()?).ok()?.to_file_path().ok()
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    entries: Vec<Entry>,
    electron_imported: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Ledger(Ledger),
    Entries(Vec<Entry>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElectronEntry {
    id: String,
    url: String,
    filename: String,
    path: String,
    state: State,
    started_at: String,
    ended_at: Option<String>,
}

impl ElectronEntry {
    fn import(self) -> Option<Entry> {
        if self.id.is_empty()
            || self.id.len() > 400
            || self.url.is_empty()
            || self.url.len() > 8192
            || self.filename.is_empty()
            || self.filename.len() > 2048
            || self.path.len() > 4096
            || !valid_date(&self.started_at)
        {
            return None;
        }
        let state = if self.state == State::Progressing {
            State::Interrupted
        } else {
            self.state
        };
        let file = if state == State::Completed {
            Url::from_file_path(Path::new(&self.path))
                .ok()
                .map(|url| url.to_string())
        } else {
            None
        };
        Some(Entry {
            id: self.id,
            url: self.url,
            filename: self.filename,
            file,
            state,
            started_at: self.started_at,
            ended_at: self.ended_at.filter(|date| valid_date(date)),
        })
    }
}

fn valid_date(value: &str) -> bool {
    value.len() <= 64 && glib::DateTime::from_iso8601(value, None).is_ok()
}

pub(super) struct History {
    directory: PathBuf,
    electron_directory: Option<PathBuf>,
    migration: Once,
    pending: Mutex<Vec<Entry>>,
}

impl History {
    pub(super) fn new(directory: PathBuf, electron_directory: Option<PathBuf>) -> Self {
        Self {
            directory,
            electron_directory,
            migration: Once::new(),
            pending: Mutex::default(),
        }
    }

    pub(super) fn start(&self, filename: &str, url: &Url) -> String {
        let id = glib::uuid_string_random().to_string();
        self.pending
            .lock()
            .expect("download history lock")
            .push(Entry {
                id: id.clone(),
                url: url.as_str().into(),
                filename: filename.into(),
                file: None,
                state: State::Progressing,
                started_at: timestamp(),
                ended_at: None,
            });
        id
    }

    pub(super) fn finish(&self, id: &str, state: State, destination: Option<&Url>) {
        self.migrate();
        let mut pending = self.pending.lock().expect("download history lock");
        let Some(index) = pending.iter().position(|entry| entry.id == id) else {
            return;
        };
        let entry = &mut pending[index];
        entry.state = state;
        entry.file = destination.map(|url| url.as_str().to_owned());
        entry.ended_at = Some(timestamp());
        if self
            .update(|ledger| ledger.entries.push(entry.clone()))
            .is_ok()
        {
            pending.remove(index);
        } else {
            eprintln!("hydra desktop: could not save download history");
        }
    }

    pub(super) fn list(&self) -> io::Result<Value> {
        self.migrate();
        let pending = self.pending.lock().expect("download history lock");
        let mut entries = self.read()?.entries;
        entries.extend(pending.iter().cloned());
        order(&mut entries);
        Ok(Value::Array(entries.into_iter().map(|entry| {
            let mut value = json!({
                "id": entry.id, "url": entry.url, "filename": entry.filename,
                "path": entry.path().map_or_else(String::new, |path| path.to_string_lossy().into_owned()),
                "state": entry.state, "startedAt": entry.started_at,
            });
            if let Some(ended_at) = entry.ended_at {
                value["endedAt"] = ended_at.into();
            }
            value
        }).collect()))
    }

    pub(super) fn remove(&self, id: &str) -> io::Result<()> {
        self.migrate();
        let mut pending = self.pending.lock().expect("download history lock");
        self.update(|ledger| ledger.entries.retain(|entry| entry.id != id))?;
        pending.retain(|entry| entry.id != id);
        Ok(())
    }

    pub(super) fn clear(&self) -> io::Result<()> {
        self.migrate();
        let mut pending = self.pending.lock().expect("download history lock");
        self.update(|ledger| ledger.entries.clear())?;
        pending.clear();
        Ok(())
    }

    pub(super) fn open(&self, id: &str) -> io::Result<()> {
        self.migrate();
        let pending = self.pending.lock().expect("download history lock");
        let path = self
            .read()?
            .entries
            .iter()
            .chain(pending.iter())
            .find(|entry| entry.id == id && entry.state == State::Completed)
            .and_then(Entry::path)
            .ok_or_else(|| io::Error::other("the downloaded file is unavailable"))?;
        drop(pending);
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::other("the downloaded file is unavailable"));
        }
        crate::files_ipc::open_system(&path)
    }

    fn migrate(&self) {
        self.migration.call_once(|| {
            if let Err(error) = self.import_electron() {
                eprintln!(
                    "hydra desktop: could not import Electron download history ({:?})",
                    error.kind()
                );
            }
        });
    }

    fn import_electron(&self) -> io::Result<()> {
        let Some(source) = &self.electron_directory else {
            return Ok(());
        };
        if self.read()?.electron_imported {
            return Ok(());
        }
        let Some(directory) = profile_store::open(source)? else {
            return Ok(());
        };
        let Some(bytes) = read_bounded(&directory, ELECTRON_RECORDS)? else {
            return Ok(());
        };
        #[derive(Deserialize)]
        struct ElectronDownloads {
            #[serde(default)]
            downloads: Vec<Value>,
        }
        let records: ElectronDownloads = serde_json::from_slice(&bytes)?;
        let imported = records
            .downloads
            .into_iter()
            .take(MAX_RECORDS)
            .filter_map(|record| {
                serde_json::from_value::<ElectronEntry>(record)
                    .ok()?
                    .import()
            });
        self.update(|ledger| {
            if ledger.electron_imported {
                return;
            }
            let mut ids: HashSet<_> = ledger
                .entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect();
            ledger
                .entries
                .extend(imported.filter(|entry| ids.insert(entry.id.clone())));
            ledger.electron_imported = true;
        })
    }

    fn read(&self) -> io::Result<Ledger> {
        profile_store::open(&self.directory)?
            .as_ref()
            .map_or_else(|| Ok(Ledger::default()), read_ledger)
    }

    fn update(&self, edit: impl FnOnce(&mut Ledger)) -> io::Result<()> {
        profile_store::update(&self.directory, RECORDS, "downloads.lock", |directory| {
            let mut ledger = read_ledger(directory)?;
            edit(&mut ledger);
            order(&mut ledger.entries);
            Ok(ledger)
        })
    }
}

fn order(entries: &mut Vec<Entry>) {
    entries.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    entries.truncate(MAX_RECORDS);
}

fn read_ledger(directory: &Dir) -> io::Result<Ledger> {
    let Some(bytes) = read_bounded(directory, RECORDS)? else {
        return Ok(Ledger::default());
    };
    match serde_json::from_slice(&bytes)? {
        Stored::Ledger(ledger) => Ok(ledger),
        Stored::Entries(entries) => Ok(Ledger {
            entries,
            ..Ledger::default()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt};

    #[test]
    fn finishing_a_removed_transfer_does_not_restore_its_record() {
        let directory = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        let history = History::new(directory.clone(), None);
        let url = Url::parse("https://example.test/report.txt").unwrap();
        let id = history.start("report.txt", &url);
        assert_eq!(history.list().unwrap()[0]["state"], "progressing");
        history.remove(&id).unwrap();
        history.finish(&id, State::Completed, None);
        let saved = History::new(directory.clone(), None).list().unwrap();
        fs::remove_dir_all(directory).unwrap();
        assert_eq!(saved, json!([]));
    }

    #[test]
    fn upgrades_a_rust_array_and_imports_an_electron_profile_once() {
        let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        let rust = root.join("rust");
        let electron = root.join("electron");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&rust)
            .unwrap();
        fs::create_dir(&electron).unwrap();
        let prior = json!({ "id": "prior", "url": "https://example.test/native", "filename": "native", "state": "cancelled",
            "startedAt": "2025-01-02T00:00:00.000Z" });
        fs::write(rust.join(RECORDS), json!([prior]).to_string()).unwrap();
        let complete = json!({ "id": "old", "url": "https://example.test/old", "filename": "old report.txt",
            "path": root.join("old report.txt"), "state": "completed", "startedAt": "2025-01-01T00:00:00.000Z" });
        let mut pending = complete.clone();
        pending["id"] = "pending".into();
        pending["state"] = "progressing".into();
        let mut duplicate = complete.clone();
        duplicate["id"] = "prior".into();
        let source =
            json!({ "downloads": [complete, pending, duplicate, {"id":"invalid"}], "history": [] })
                .to_string();
        fs::write(electron.join(ELECTRON_RECORDS), &source).unwrap();
        let history = History::new(rust.clone(), Some(electron.clone()));
        let first = history.list().unwrap();
        let rows = first.as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["filename"], "native");
        assert!(rows
            .iter()
            .any(|row| row["id"] == "old" && row["path"] == json!(root.join("old report.txt"))));
        assert!(rows.iter().any(|row| row["id"] == "pending"
            && row["state"] == "interrupted"
            && row["path"] == ""));
        history.remove("old").unwrap();
        let reopened = History::new(rust.clone(), Some(electron.clone()));
        assert_eq!(reopened.list().unwrap().as_array().unwrap().len(), 2);
        reopened.clear().unwrap();
        assert_eq!(
            History::new(rust, Some(electron.clone())).list().unwrap(),
            json!([])
        );
        assert_eq!(
            fs::read_to_string(electron.join(ELECTRON_RECORDS)).unwrap(),
            source
        );
        fs::remove_dir_all(root).unwrap();
    }
}
