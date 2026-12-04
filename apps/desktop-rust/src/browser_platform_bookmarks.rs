//! Personal bookmarks with one-time import of compatible Electron records.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, io, path::PathBuf};
use tauri::Url;

const MAX_BOOKMARKS: usize = 500;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Bookmark {
    id: String,
    url: String,
    title: String,
    created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    favicon: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    entries: Vec<Bookmark>,
    electron_imported: bool,
}

pub(super) struct Bookmarks {
    directory: PathBuf,
    electron: Option<PathBuf>,
    host: Url,
}

impl Bookmarks {
    pub(super) fn new(directory: PathBuf, electron: Option<PathBuf>, host: Url) -> Self {
        Self { directory, electron, host }
    }

    fn address(&self, input: &str) -> io::Result<Url> {
        let url = Url::parse(input).map_err(io::Error::other)?;
        if input.len() > 8192 || !super::allowed(&url, &self.host, None)
            || !url.username().is_empty() || url.password().is_some() {
            return Err(io::Error::other("This address cannot be bookmarked"));
        }
        Ok(url)
    }

    pub(super) fn list(&self) -> io::Result<Value> {
        self.migrate()?;
        let ledger: Ledger = super::store::read(&self.directory, "bookmarks.json", MAX_BYTES)?;
        if ledger.entries.len() > MAX_BOOKMARKS {
            return Err(io::Error::other("The Browser bookmark list contains too many entries"));
        }
        Ok(serde_json::to_value(ledger.entries)?)
    }

    pub(super) fn url(&self, id: &str) -> io::Result<Url> {
        let entries = self.list()?;
        let entry = entries.as_array().expect("Bookmark list is an array").iter()
            .find(|entry| entry["id"] == id)
            .ok_or_else(|| io::Error::other("This bookmark has been removed"))?;
        self.address(entry["url"].as_str().ok_or_else(|| io::Error::other("Invalid bookmark address"))?)
    }

    pub(super) fn set(&self, url: &str, title: &str, saved: bool, favicon: Option<String>) -> io::Result<()> {
        let url = self.address(url)?;
        self.migrate()?;
        let mut full = false;
        super::store::update::<Ledger>(&self.directory, "bookmarks.json", MAX_BYTES, |ledger| {
            if !saved {
                ledger.entries.retain(|entry| entry.url != url.as_str());
            } else if let Some(entry) = ledger.entries.iter_mut().find(|entry| entry.url == url.as_str()) {
                if let Some(icon) = favicon.and_then(valid_icon) { entry.favicon = Some(icon); }
            } else if ledger.entries.len() >= MAX_BOOKMARKS {
                full = true;
            } else {
                let title: String = title.chars().filter(|character| !character.is_control()).take(512).collect();
                ledger.entries.push(Bookmark {
                    id: uuid::Uuid::new_v4().to_string(), url: url.to_string(),
                    title: if title.trim().is_empty() { url.to_string() } else { title },
                    created_at: super::agent::timestamp(), favicon: favicon.and_then(valid_icon),
                });
            }
        })?;
        if full { return Err(io::Error::other("Remove a bookmark before adding another")); }
        Ok(())
    }

    pub(super) fn remove(&self, id: &str) -> io::Result<()> {
        self.migrate()?;
        super::store::update::<Ledger>(&self.directory, "bookmarks.json", MAX_BYTES,
            |ledger| ledger.entries.retain(|entry| entry.id != id))
    }

    fn migrate(&self) -> io::Result<()> {
        let ledger: Ledger = super::store::read(&self.directory, "bookmarks.json", MAX_BYTES)?;
        if ledger.electron_imported { return Ok(()); }
        let Some(electron) = &self.electron else { return Ok(()); };
        if !electron.join("browser-management.json").try_exists()? { return Ok(()); }
        #[derive(Default, Deserialize)]
        struct Legacy { #[serde(default)] bookmarks: Vec<Value> }
        let legacy: Legacy = super::store::read(electron, "browser-management.json", MAX_BYTES)?;
        super::store::update::<Ledger>(&self.directory, "bookmarks.json", MAX_BYTES, |ledger| {
            if ledger.electron_imported { return; }
            let mut urls: HashSet<_> = ledger.entries.iter().map(|entry| entry.url.clone()).collect();
            let mut ids: HashSet<_> = ledger.entries.iter().map(|entry| entry.id.clone()).collect();
            for row in legacy.bookmarks.into_iter().take(MAX_BOOKMARKS) {
                if ledger.entries.len() >= MAX_BOOKMARKS { break; }
                let Ok(mut entry) = serde_json::from_value::<Bookmark>(row) else { continue; };
                let Ok(url) = self.address(&entry.url) else { continue; };
                if entry.id.is_empty() || entry.id.len() > 100 || entry.created_at.is_empty()
                    || entry.created_at.len() > 64 || urls.contains(url.as_str()) || !ids.insert(entry.id.clone()) {
                    continue;
                }
                entry.title = entry.title.chars().filter(|character| !character.is_control()).take(512).collect();
                if entry.title.trim().is_empty() { entry.title = url.to_string(); }
                entry.url = url.to_string();
                entry.favicon = entry.favicon.and_then(valid_icon);
                urls.insert(entry.url.clone());
                ledger.entries.push(entry);
            }
            ledger.electron_imported = true;
        })
    }
}

fn valid_icon(value: String) -> Option<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let data = value.strip_prefix("data:image/png;base64,")?;
    if data.len() > 16 * 1024 { return None; }
    let png = STANDARD.decode(data).ok()?;
    if png.len() < 24 || !png.starts_with(b"\x89PNG\r\n\x1a\n") || &png[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png[20..24].try_into().ok()?);
    ((1..=256).contains(&width) && (1..=256).contains(&height)).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn imports_once_and_retains_removals_without_modifying_electron() {
        let root = tempfile::tempdir().unwrap();
        let electron = root.path().join("electron");
        std::fs::create_dir(&electron).unwrap();
        let row = |id: &str, url: &str| json!({"id":id,"url":url,"title":"Saved","createdAt":"2026-01-01T00:00:00.000Z","favicon":"https://example.test/icon.png"});
        let legacy = json!({"bookmarks":[row("saved","https://example.test/a"), row("duplicate","https://example.test/a"),row("host","http://127.0.0.1:3030/"),row("file","file:///private"),row("credentials","https://user:secret@example.test/")]}).to_string();
        std::fs::write(electron.join("browser-management.json"), &legacy).unwrap();
        let open = || Bookmarks::new(root.path().join("native"), Some(electron.clone()), Url::parse("http://127.0.0.1:3030/").unwrap());
        let store = open();
        assert_eq!(store.list().unwrap().as_array().unwrap().len(), 1);
        assert!(store.list().unwrap()[0]["favicon"].is_null());
        assert_eq!(store.url("saved").unwrap().as_str(), "https://example.test/a");
        store.remove("saved").unwrap();
        assert!(open().list().unwrap().as_array().unwrap().is_empty());
        assert!(open().url("saved").is_err());
        assert_eq!(std::fs::read_to_string(electron.join("browser-management.json")).unwrap(), legacy);
    }

    #[test]
    fn deduplicates_and_persists_local_icons_and_fragment_addresses() {
        let root = tempfile::tempdir().unwrap();
        let open = || Bookmarks::new(root.path().to_owned(), None, Url::parse("http://127.0.0.1:3030/").unwrap());
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGUlEQVR4nGM85CzJQApgIkn1qIZRDUNKAwCeigE+BKCynAAAAABJRU5ErkJggg==";
        open().set("https://example.test/a#section", "Saved", true, Some(png.into())).unwrap();
        open().set("https://example.test/a#section", "Duplicate", true, None).unwrap();
        let list = open().list().unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["favicon"], png);
        assert_eq!(list[0]["title"], "Saved");
        assert_eq!(open().url(list[0]["id"].as_str().unwrap()).unwrap().fragment(), Some("section"));
        for url in ["http://localhost:3030/", "file:///private", "https://user:secret@example.test/"] {
            assert!(open().set(url, "Rejected", true, None).is_err());
        }
        open().set("https://example.test/a#section", "Saved", false, None).unwrap();
        assert!(open().list().unwrap().as_array().unwrap().is_empty());
    }

    #[test]
    fn rejects_new_entries_at_the_limit_and_keeps_the_existing_list() {
        let root = tempfile::tempdir().unwrap();
        let entries = (0..MAX_BOOKMARKS).map(|id| json!({"id":id.to_string(),
            "url":format!("https://example.test/{id}"),"title":"Saved","createdAt":"2026-01-01T00:00:00.000Z"})).collect::<Vec<_>>();
        let original = json!({"entries":entries,"electronImported":true}).to_string();
        std::fs::write(root.path().join("bookmarks.json"), original).unwrap();
        let store = Bookmarks::new(root.path().to_owned(), None, Url::parse("http://127.0.0.1:3030/").unwrap());
        assert!(store.set("https://example.test/new", "New", true, None).is_err());
        assert_eq!(store.list().unwrap().as_array().unwrap().len(), MAX_BOOKMARKS);
        store.remove("0").unwrap();
        store.set("https://example.test/new", "New", true, None).unwrap();
        assert_eq!(store.list().unwrap().as_array().unwrap().len(), MAX_BOOKMARKS);
    }
}
