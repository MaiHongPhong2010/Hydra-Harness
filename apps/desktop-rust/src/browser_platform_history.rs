//! Bounded personal Browser visits shared by the trusted desktop windows.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use serde_json::Value;
use std::{io, path::PathBuf};
use tauri::Url;

const MAX_VISITS: usize = 1000;
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Visit {
    id: String,
    url: String,
    title: String,
    visited_at: String,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    entries: Vec<Visit>,
    electron_imported: bool,
}

impl<'de> Deserialize<'de> for Ledger {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Ledger { entries: Vec<Visit>, #[serde(default, rename = "electronImported")] electron_imported: bool },
            Entries(Vec<Visit>),
        }
        Ok(match Stored::deserialize(deserializer)? {
            Stored::Ledger { entries, electron_imported } => Self { entries, electron_imported },
            Stored::Entries(entries) => Self { entries, electron_imported: false },
        })
    }
}

#[derive(Clone)]
pub(super) struct History {
    directory: PathBuf,
    host: Url,
    electron: Option<PathBuf>,
}

impl History {
    pub(super) fn new(directory: PathBuf, host: Url) -> Self {
        Self { directory, host, electron: None }
    }

    pub(super) fn with_electron(mut self, directory: Option<PathBuf>) -> Self {
        self.electron = directory;
        self
    }

    fn address(&self, input: &str) -> io::Result<Url> {
        let mut url = Url::parse(input).map_err(io::Error::other)?;
        if !super::allowed(&url, &self.host, None) {
            return Err(io::Error::other("The visit cannot be opened in the Browser"));
        }
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_fragment(None);
        if url.as_str().len() > 8192 {
            return Err(io::Error::other("The visit address is too long"));
        }
        Ok(url)
    }

    pub(super) fn record(&self, url: &str, title: &str) -> io::Result<()> {
        let Ok(url) = self.address(url) else { return Ok(()) };
        self.edit(|entries| {
            let title = title.chars().take(512).collect::<String>();
            let title = if title.trim().is_empty() { url.as_str().into() } else { title };
            let entry = Visit {
                id: entries.first().filter(|entry| entry.url == url.as_str())
                    .map_or_else(|| uuid::Uuid::new_v4().to_string(), |entry| entry.id.clone()),
                url: url.into(),
                title,
                visited_at: super::agent::timestamp(),
            };
            if entries.first().is_some_and(|prior| prior.url == entry.url) {
                entries[0] = entry;
            } else {
                entries.insert(0, entry);
            }

        })
    }

    pub(super) fn list(&self) -> io::Result<Value> {
        Ok(serde_json::to_value(self.read()?)?)
    }

    pub(super) fn search(&self, query: &str, limit: usize) -> io::Result<Value> {
        let query = query.trim();
        if query.is_empty() || query.encode_utf16().count() > 256 || !(1..=20).contains(&limit) {
            return Err(io::Error::other("Invalid Browser history search"));
        }
        let query = query.to_lowercase();
        let matches = self.read()?.into_iter().filter_map(|entry| {
            let url = self.address(&entry.url).ok()?;
            if url.as_str().encode_utf16().count() > 2048 || entry.visited_at.len() > 64
                || !(entry.title.to_lowercase().contains(&query) || url.as_str().to_lowercase().contains(&query)) {
                return None;
            }
            let mut units = 0;
            let title: String = entry.title.chars().take_while(|character| {
                units += character.len_utf16();
                units <= 512
            }).collect();
            Some(serde_json::json!({ "url": url, "title": title, "visitedAt": entry.visited_at }))
        }).take(limit).collect::<Vec<_>>();
        Ok(Value::Array(matches))
    }

    pub(super) fn url(&self, id: &str) -> io::Result<Url> {
        let entry = self.read()?.into_iter().find(|entry| entry.id == id)
            .ok_or_else(|| io::Error::other("The visit is no longer in Browser history"))?;
        self.address(&entry.url)
    }

    pub(super) fn remove(&self, id: &str) -> io::Result<()> {
        self.migrate()?;
        super::store::update::<Ledger>(&self.directory, "visits.json", MAX_BYTES, |ledger| {
            ledger.entries.retain(|entry| entry.id != id);
            ledger.electron_imported = true;
        })
    }

    pub(super) fn clear(&self) -> io::Result<()> {
        super::store::update::<Ledger>(&self.directory, "visits.json", MAX_BYTES, |ledger| {
            ledger.entries.clear();
            ledger.electron_imported = true;
        })
    }

    fn read(&self) -> io::Result<Vec<Visit>> {
        self.migrate()?;
        let ledger: Ledger = super::store::read(&self.directory, "visits.json", MAX_BYTES)?;
        if ledger.entries.len() > MAX_VISITS {
            return Err(io::Error::other("The Browser visit history contains too many entries"));
        }
        Ok(ledger.entries)
    }

    fn edit(&self, change: impl FnOnce(&mut Vec<Visit>)) -> io::Result<()> {
        self.migrate()?;
        super::store::update::<Ledger>(&self.directory, "visits.json", MAX_BYTES, |ledger| {
            change(&mut ledger.entries);
            trim(&mut ledger.entries);
        })
    }

    fn migrate(&self) -> io::Result<()> {
        let Some(source) = &self.electron else { return Ok(()); };
        let ledger: Ledger = super::store::read(&self.directory, "visits.json", MAX_BYTES)?;
        if ledger.entries.len() > MAX_VISITS {
            return Err(io::Error::other("The Browser visit history contains too many entries"));
        }
        if ledger.electron_imported { return Ok(()); }
        let rows = match super::legacy::rows(source, "history", MAX_VISITS) {
            Ok(Some(rows)) => rows,
            Ok(None) => return Ok(()),
            Err(error) => {
                eprintln!("hydra desktop: Electron visits import pending ({:?})", error.kind());
                return Ok(());
            }
        };
        let imported = rows.into_iter().filter_map(|row| {
            let mut entry: Visit = serde_json::from_value(row).ok()?;
            if !super::legacy::valid_id(&entry.id, 100) || entry.url.len() > 8192
                || !super::legacy::valid_date(&entry.visited_at) { return None; }
            let mut url = Url::parse(&entry.url).ok()?;
            url.set_username("").ok()?;
            url.set_password(None).ok()?;
            let url = self.address(url.as_str()).ok()?;
            entry.url = url.to_string();
            entry.title = entry.title.chars().filter(|character| !character.is_control()).take(512).collect();
            if entry.title.trim().is_empty() { entry.title = url.to_string(); }
            Some(entry)
        });
        super::store::update::<Ledger>(&self.directory, "visits.json", MAX_BYTES, |ledger| {
            if ledger.electron_imported { return; }
            let mut ids: HashSet<_> = ledger.entries.iter().map(|entry| entry.id.clone()).collect();
            ledger.entries.extend(imported.filter(|entry| ids.insert(entry.id.clone())));
            ledger.entries.sort_by(|left, right| right.visited_at.cmp(&left.visited_at));
            trim(&mut ledger.entries);
            ledger.electron_imported = true;
        })
    }
}

fn trim(entries: &mut Vec<Visit>) {
    entries.truncate(MAX_VISITS);
    let mut bytes = 128;
    let keep = entries.iter().take_while(|entry| {
        bytes += serde_json::to_vec(entry).expect("Browser visits serialize").len() + 1;
        bytes < MAX_BYTES as usize
    }).count();
    entries.truncate(keep);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_personal_visits_across_instances_and_rejects_the_host() {
        let root = tempfile::tempdir().unwrap();
        let host = Url::parse("http://127.0.0.1:3030/").unwrap();
        let history = History::new(root.path().to_owned(), host.clone());
        history.record("https://name:secret@example.test/first#fragment", "First").unwrap();
        history.record("https://example.test/first", "Reloaded").unwrap();
        history.record(host.as_str(), "Host").unwrap();
        history.record("file:///private", "File").unwrap();
        let entries = history.list().unwrap();
        assert_eq!(entries.as_array().unwrap().len(), 1);
        assert_eq!(entries[0]["url"], "https://example.test/first");
        assert_eq!(entries[0]["title"], "Reloaded");
        let reopened = History::new(root.path().to_owned(), host);
        let id = entries[0]["id"].as_str().unwrap();
        assert_eq!(reopened.url(id).unwrap().as_str(), "https://example.test/first");
        reopened.remove(id).unwrap();
        assert!(history.list().unwrap().as_array().unwrap().is_empty());
        history.record("https://example.test/second", "Second").unwrap();
        reopened.clear().unwrap();
        assert!(history.url(id).is_err());
        assert!(history.list().unwrap().as_array().unwrap().is_empty());
    }

    #[test]
    fn serializes_concurrent_writers_and_retains_both_visits() {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned(), Url::parse("http://127.0.0.1:3030/").unwrap());
        let other = history.clone();
        let write = std::thread::spawn(move || other.record("https://example.test/a", "A").unwrap());
        history.record("https://example.test/b", "B").unwrap();
        write.join().unwrap();
        assert_eq!(history.list().unwrap().as_array().unwrap().len(), 2);
    }

    #[test]
    fn clearing_during_a_visit_save_never_restores_older_visits_or_changes_other_records() {
        let root = tempfile::tempdir().unwrap();
        let host = Url::parse("http://127.0.0.1:3030/").unwrap();
        let history = History::new(root.path().to_owned(), host.clone());
        let unrelated = root.path().join("synthetic-site-settings.json");
        std::fs::write(&unrelated, b"{\"fixture\":true}\n").unwrap();
        for _ in 0..16 {
            history.clear().unwrap();
            history.record("https://example.test/old", "Old").unwrap();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
            let writer = history.clone();
            let writing = barrier.clone();
            let write = std::thread::spawn(move || {
                writing.wait();
                writer.record("https://example.test/new", "New").unwrap();
            });
            let cleaner = history.clone();
            let clearing = barrier.clone();
            let clear = std::thread::spawn(move || {
                clearing.wait();
                cleaner.clear().unwrap();
            });
            barrier.wait();
            write.join().unwrap();
            clear.join().unwrap();
            let entries = History::new(root.path().to_owned(), host.clone()).list().unwrap();
            let entries = entries.as_array().unwrap();
            assert!(entries.len() <= 1);
            assert!(entries.iter().all(|entry| entry["url"] == "https://example.test/new"));
            assert_eq!(std::fs::read(&unrelated).unwrap(), b"{\"fixture\":true}\n");
        }
    }

    #[test]
    fn searches_only_bounded_matching_metadata_in_the_personal_profile() {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().join("personal"), Url::parse("http://127.0.0.1:3030/").unwrap());
        let other = History::new(root.path().join("other"), history.host.clone());
        history.record("https://example.test/orders", "ORDERS").unwrap();
        history.record("https://example.test/unrelated", "Other").unwrap();
        other.record("https://private.test/orders", "Other profile").unwrap();
        let matches = history.search(" orders ", 20).unwrap();
        assert_eq!(matches.as_array().unwrap().len(), 1);
        assert_eq!(matches[0]["url"], "https://example.test/orders");
        assert_eq!(matches[0].as_object().unwrap().len(), 3);
        assert!(matches[0]["visitedAt"].is_string());
        history.record("https://example.test/orders/second", &"🦀".repeat(512)).unwrap();
        let matches = history.search("orders", 1).unwrap();
        assert_eq!(matches.as_array().unwrap().len(), 1);
        assert_eq!(matches[0]["title"].as_str().unwrap().encode_utf16().count(), 512);
        for (query, limit) in [("", 20), (" ", 20), ("orders", 0), ("orders", 21)] {
            assert!(history.search(query, limit).is_err());
        }
        assert!(history.search(&"🦀".repeat(129), 20).is_err());
    }

    #[test]
    fn evicts_oldest_visits_to_leave_room_for_new_records_under_the_byte_limit() {
        let root = tempfile::tempdir().unwrap();
        let history = History::new(root.path().to_owned(), Url::parse("http://127.0.0.1:3030/").unwrap());
        let address = format!("https://example.test/{}", "x".repeat(8000));
        history.edit(|entries| {
            for number in 0..480 {
                entries.push(Visit { id: number.to_string(), url: format!("{address}/{number}"),
                    title: "Older".into(), visited_at: super::super::agent::timestamp() });
            }
        }).unwrap();
        for number in 0..50 {
            history.record(&format!("{address}/new/{number}"), "Fresh").unwrap();
        }
        let entries = history.read().unwrap();
        assert!(entries.len() < 530);
        assert!(entries[0].url.ends_with("/new/49"));
        assert_eq!(entries[50].id, "0");
        assert!(std::fs::metadata(root.path().join("visits.json")).unwrap().len() <= MAX_BYTES);
    }
}
