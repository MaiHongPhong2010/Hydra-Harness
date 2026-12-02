//! Operator bookmarks shared by the embedded Browser windows.
use super::{external_link, favicon, page_title, profile_store};
use cap_std::fs::Dir;
use gtk::glib;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::Once,
};
use tauri::Url;

const RECORDS: &str = "bookmarks.json";
const MAX_BOOKMARKS: usize = 500;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Bookmark {
    id: String,
    url: String,
    title: String,
    created_at: String,
    #[serde(
        default,
        deserialize_with = "favicon::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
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
    electron_directory: Option<PathBuf>,
    host: Url,
    migration: Once,
    icon_migration: Once,
}

impl Bookmarks {
    pub(super) fn new(directory: PathBuf, electron_directory: Option<PathBuf>, host: Url) -> Self {
        Self {
            directory,
            electron_directory,
            host,
            migration: Once::new(),
            icon_migration: Once::new(),
        }
    }

    pub(super) fn list(&self) -> io::Result<Vec<Bookmark>> {
        self.migrate();
        Ok(self.read()?.entries)
    }

    pub(super) fn url(&self, id: &str) -> io::Result<Url> {
        let entry = self
            .list()?
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| io::Error::other("This bookmark has been removed"))?;
        external_link(&entry.url, &self.host).map_err(io::Error::other)
    }

    pub(super) fn set(
        &self,
        url: &str,
        title: &str,
        saved: bool,
        favicon: Option<String>,
    ) -> io::Result<()> {
        let url = external_link(url, &self.host).map_err(io::Error::other)?;
        self.migrate();
        self.edit(|ledger| {
            if !saved {
                ledger.entries.retain(|entry| entry.url != url.as_str());
            } else if !ledger.entries.iter().any(|entry| entry.url == url.as_str()) {
                if ledger.entries.len() >= MAX_BOOKMARKS {
                    return Err(io::Error::other("Remove a bookmark before adding another"));
                }
                ledger.entries.push(Bookmark {
                    id: glib::uuid_string_random().to_string(),
                    title: page_title(title, url.as_str()),
                    url: url.into(),
                    created_at: profile_store::timestamp(),
                    favicon,
                });
            }
            Ok(())
        })
    }

    pub(super) fn remember_icon(
        &self,
        url: &Url,
        id: Option<&str>,
        favicon: String,
    ) -> io::Result<bool> {
        let needs_icon = |entry: &Bookmark| {
            entry.url == url.as_str()
                && id.is_none_or(|id| entry.id == id)
                && entry.favicon.is_none()
        };
        self.migrate();
        if !self.read()?.entries.iter().any(needs_icon) {
            return Ok(false);
        }
        let mut changed = false;
        self.edit(|ledger| {
            if let Some(entry) = ledger.entries.iter_mut().find(|entry| needs_icon(entry)) {
                entry.favicon = Some(favicon);
                changed = true;
            }
            Ok(())
        })?;
        Ok(changed)
    }

    pub(super) fn take_icon_sources(
        &self,
        entries: &[Bookmark],
    ) -> io::Result<Vec<(String, Url, Url)>> {
        let mut sources = Ok(Vec::new());
        self.icon_migration.call_once(|| {
            sources = self.icon_sources(entries);
        });
        sources
    }

    fn icon_sources(&self, entries: &[Bookmark]) -> io::Result<Vec<(String, Url, Url)>> {
        let mut missing: HashMap<_, _> = entries
            .iter()
            .filter(|entry| entry.favicon.is_none())
            .map(|entry| (entry.id.as_str(), entry.url.as_str()))
            .collect();
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .legacy_rows()?
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                let id = row.get("id")?.as_str()?;
                let page = external_link(row.get("url")?.as_str()?, &self.host).ok()?;
                if missing.get(id).copied()? != page.as_str() {
                    return None;
                }
                let source = favicon::source_url(row.get("favicon")?.as_str()?, &self.host)?;
                missing.remove(id);
                Some((id.to_owned(), page, source))
            })
            .collect())
    }

    pub(super) fn remove(&self, id: &str) -> io::Result<()> {
        self.migrate();
        self.edit(|ledger| {
            ledger.entries.retain(|entry| entry.id != id);
            Ok(())
        })
    }

    fn read(&self) -> io::Result<Ledger> {
        profile_store::open(&self.directory)?
            .as_ref()
            .map_or_else(|| Ok(Ledger::default()), read_ledger)
    }

    fn edit(&self, edit: impl FnOnce(&mut Ledger) -> io::Result<()>) -> io::Result<()> {
        profile_store::update(&self.directory, RECORDS, "bookmarks.lock", |directory| {
            let mut ledger = read_ledger(directory)?;
            edit(&mut ledger)?;
            Ok(ledger)
        })
    }

    fn migrate(&self) {
        self.migration.call_once(|| {
            if let Err(error) = self.import_electron() {
                eprintln!(
                    "hydra desktop: could not import Electron bookmarks ({:?})",
                    error.kind()
                );
            }
        });
    }

    fn legacy_rows(&self) -> io::Result<Option<Vec<serde_json::Value>>> {
        let Some(source) = &self.electron_directory else {
            return Ok(None);
        };
        let Some(directory) = profile_store::open(source)? else {
            return Ok(None);
        };
        let Some(bytes) = profile_store::read_bounded(&directory, profile_store::ELECTRON_RECORDS)?
        else {
            return Ok(None);
        };
        #[derive(Deserialize)]
        struct ElectronBookmarks {
            #[serde(default)]
            bookmarks: Vec<serde_json::Value>,
        }
        let legacy: ElectronBookmarks = serde_json::from_slice(&bytes)?;
        Ok(Some(
            legacy.bookmarks.into_iter().take(MAX_BOOKMARKS).collect(),
        ))
    }

    fn import_electron(&self) -> io::Result<()> {
        if self.read()?.electron_imported {
            return Ok(());
        }
        let Some(rows) = self.legacy_rows()? else {
            return Ok(());
        };
        self.edit(|ledger| {
            if ledger.electron_imported {
                return Ok(());
            }
            let mut urls: HashSet<_> = ledger
                .entries
                .iter()
                .map(|entry| entry.url.clone())
                .collect();
            let mut ids: HashSet<_> = ledger
                .entries
                .iter()
                .map(|entry| entry.id.clone())
                .collect();
            let imported = rows.into_iter().filter_map(|row| {
                let mut entry: Bookmark = serde_json::from_value(row).ok()?;
                let url = external_link(&entry.url, &self.host).ok()?;
                if entry.id.is_empty()
                    || entry.id.len() > 400
                    || entry.created_at.len() > 64
                    || glib::DateTime::from_iso8601(&entry.created_at, None).is_err()
                    || urls.contains(url.as_str())
                    || !ids.insert(entry.id.clone())
                {
                    return None;
                }
                entry.title = page_title(&entry.title, url.as_str());
                entry.url = url.into();
                urls.insert(entry.url.clone());
                Some(entry)
            });
            ledger
                .entries
                .extend(imported.take(MAX_BOOKMARKS.saturating_sub(ledger.entries.len())));
            ledger.electron_imported = true;
            Ok(())
        })
    }
}

fn read_ledger(directory: &Dir) -> io::Result<Ledger> {
    match profile_store::read_bounded(directory, RECORDS)? {
        Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        None => Ok(Ledger::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn imports_valid_bookmarks_once_and_keeps_removals_on_reopen() {
        let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        let electron = root.join("electron");
        fs::create_dir_all(&electron).unwrap();
        let legacy = electron.join(profile_store::ELECTRON_RECORDS);
        let record = |id: &str, url: &str| {
            json!({
                "id": id, "url": url, "title": "Saved page", "createdAt": "2025-01-01T00:00:00.000Z",
                "favicon": "https://example.test/legacy.png"
            })
        };
        let original = json!({"bookmarks": [
            record("saved", "https://example.test/page"),
            record("duplicate", "https://example.test/page"),
            record("host", "http://localhost:3030"),
            record("file", "file:///tmp/private"),
        ]})
        .to_string();
        fs::write(&legacy, &original).unwrap();
        let new_store = || {
            Bookmarks::new(
                root.join("native"),
                Some(electron.clone()),
                Url::parse("http://127.0.0.1:3030").unwrap(),
            )
        };
        let bookmarks = new_store();
        let list = bookmarks.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "saved");
        assert!(list[0].favicon.is_none());
        let url = bookmarks.url("saved").unwrap();
        assert_eq!(url.as_str(), "https://example.test/page");
        let reopened = new_store();
        let backfill = reopened
            .take_icon_sources(&reopened.list().unwrap())
            .unwrap();
        assert_eq!(
            backfill,
            vec![(
                "saved".into(),
                url.clone(),
                Url::parse("https://example.test/legacy.png").unwrap()
            )]
        );
        assert!(reopened.take_icon_sources(&list).unwrap().is_empty());
        bookmarks
            .set(url.as_str(), "Another name", true, None)
            .unwrap();
        assert_eq!(bookmarks.list().unwrap().len(), 1);
        let png = concat!(
            "data:image/png;base64,",
            "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGUlEQVR4nGM85CzJQApgIkn1qIZRDUNKAwCeigE+BKCynAAAAABJRU5ErkJggg=="
        );
        assert!(bookmarks
            .remember_icon(&url, Some("saved"), png.into())
            .unwrap());
        assert_eq!(new_store().list().unwrap()[0].favicon.as_deref(), Some(png));
        bookmarks.remove("saved").unwrap();
        assert!(!bookmarks
            .remember_icon(&url, Some("saved"), png.into())
            .unwrap());
        assert!(new_store().list().unwrap().is_empty());
        assert_eq!(fs::read_to_string(legacy).unwrap(), original);
        fs::remove_dir_all(root).unwrap();
    }
}
