//! Saved top-level visits for the Browser's local history manager.
use super::{
    external_link, page_title,
    profile_store::{self, ELECTRON_RECORDS},
};
use cap_std::fs::Dir;
use gtk::glib;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    io,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Once},
};
use tauri::Url;
use webkit2gtk::{BackForwardListExt, BackForwardListItemExt, LoadEvent, WebView, WebViewExt};

const RECORDS: &str = "visits.json";
const MAX_VISITS: usize = 1000;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Visit {
    id: String,
    url: String,
    title: String,
    visited_at: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    entries: Vec<Visit>,
    electron_imported: bool,
}

pub(super) struct VisitHistory {
    directory: PathBuf,
    electron_directory: Option<PathBuf>,
    host: Url,
    migration: Once,
}

impl VisitHistory {
    pub(super) fn new(directory: PathBuf, electron_directory: Option<PathBuf>, host: Url) -> Self {
        Self {
            directory,
            electron_directory,
            host,
            migration: Once::new(),
        }
    }

    fn record(&self, url: &str, title: &str) -> io::Result<Option<String>> {
        let Ok(url) = external_link(url, &self.host) else {
            return Ok(None);
        };
        self.migrate();
        let mut recorded = None;
        self.edit(|ledger| {
            let latest = ledger
                .entries
                .first_mut()
                .filter(|entry| entry.url == url.as_str());
            let id = latest.as_ref().map_or_else(
                || glib::uuid_string_random().to_string(),
                |entry| entry.id.clone(),
            );
            let entry = Visit {
                id: id.clone(),
                title: page_title(title, url.as_str()),
                url: url.to_string(),
                visited_at: profile_store::timestamp(),
            };
            if let Some(latest) = latest {
                *latest = entry;
            } else {
                ledger.entries.insert(0, entry);
            }
            recorded = Some(id);
        })?;
        Ok(recorded)
    }

    fn fill_title(&self, id: &str, title: &str) -> io::Result<()> {
        self.edit(|ledger| {
            if let Some(entry) = ledger
                .entries
                .iter_mut()
                .find(|entry| entry.id == id && entry.title == entry.url)
            {
                entry.title = page_title(title, &entry.url);
            }
        })
    }

    pub(super) fn list(&self) -> io::Result<Value> {
        self.migrate();
        Ok(serde_json::to_value(self.read()?.entries)?)
    }

    pub(super) fn url(&self, id: &str) -> io::Result<String> {
        self.migrate();
        let entry = self
            .read()?
            .entries
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| io::Error::other("The visit is no longer in Browser history"))?;
        external_link(&entry.url, &self.host)
            .map(|url| url.into())
            .map_err(io::Error::other)
    }

    pub(super) fn remove(&self, id: &str) -> io::Result<()> {
        self.migrate();
        self.edit(|ledger| ledger.entries.retain(|entry| entry.id != id))
    }

    pub(super) fn clear(&self) -> io::Result<()> {
        self.migrate();
        self.edit(|ledger| ledger.entries.clear())
    }

    fn read(&self) -> io::Result<Ledger> {
        profile_store::open(&self.directory)?
            .as_ref()
            .map_or_else(|| Ok(Ledger::default()), read_ledger)
    }

    fn edit(&self, edit: impl FnOnce(&mut Ledger)) -> io::Result<()> {
        profile_store::update(&self.directory, RECORDS, "visits.lock", |directory| {
            let mut ledger = read_ledger(directory)?;
            edit(&mut ledger);
            ledger.entries.truncate(MAX_VISITS);
            Ok(ledger)
        })
    }

    fn migrate(&self) {
        self.migration.call_once(|| {
            if let Err(error) = self.import_electron() {
                eprintln!(
                    "hydra desktop: could not import Electron browsing history ({:?})",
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
        let Some(bytes) = profile_store::read_bounded(&directory, ELECTRON_RECORDS)? else {
            return Ok(());
        };
        #[derive(Deserialize)]
        struct ElectronVisits {
            #[serde(default)]
            history: Vec<Value>,
        }
        let records: ElectronVisits = serde_json::from_slice(&bytes)?;
        let entries = records
            .history
            .into_iter()
            .take(MAX_VISITS)
            .filter_map(|record| {
                let mut entry: Visit = serde_json::from_value(record).ok()?;
                let mut url = Url::parse(&entry.url).ok()?;
                url.set_username("").ok()?;
                url.set_password(None).ok()?;
                external_link(url.as_str(), &self.host).ok()?;
                if entry.id.is_empty()
                    || entry.id.len() > 400
                    || entry.visited_at.len() > 64
                    || glib::DateTime::from_iso8601(&entry.visited_at, None).is_err()
                {
                    return None;
                }
                entry.title = page_title(&entry.title, url.as_str());
                entry.url = url.into();
                Some(entry)
            });
        self.edit(|ledger| {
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
                .extend(entries.filter(|entry| ids.insert(entry.id.clone())));
            ledger
                .entries
                .sort_by(|a, b| b.visited_at.cmp(&a.visited_at));
            ledger.electron_imported = true;
        })
    }
}

fn read_ledger(directory: &Dir) -> io::Result<Ledger> {
    match profile_store::read_bounded(directory, RECORDS)? {
        Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        None => Ok(Ledger::default()),
    }
}

pub(super) fn attach(view: &WebView, history: Arc<VisitHistory>) {
    let recorded = Rc::new(RefCell::new(None::<(String, Option<String>)>));
    let committed = Rc::new(Cell::new(false));
    let failed = committed.clone();
    view.connect_load_failed(move |_, _, _, _| {
        failed.set(false);
        false
    });
    let remember = {
        let recorded = recorded.clone();
        let history = history.clone();
        move |view: &WebView| {
            if super::is_failed_web_page(view) {
                return;
            }
            let Some(url) = view.uri() else { return };
            let title = view.title().unwrap_or_default();
            let id = match history.record(&url, &title) {
                Ok(id) => id.filter(|_| title.is_empty()),
                Err(error) => {
                    eprintln!(
                        "hydra desktop: could not save browsing history ({:?})",
                        error.kind()
                    );
                    None
                }
            };
            recorded.replace(Some((url.into(), id)));
        }
    };
    // WebKit can finish a document before the page title reaches this process.
    let title_record = recorded.clone();
    view.connect_title_notify(move |view| {
        let (Some(uri), Some(title)) = (view.uri(), view.title()) else {
            return;
        };
        if title.is_empty() || view.is_loading() {
            return;
        }
        let id = title_record
            .borrow_mut()
            .as_mut()
            .filter(|(url, _)| url == uri.as_str())
            .and_then(|(_, pending)| pending.take());
        if let Some(id) = id {
            if let Err(error) = history.fill_title(&id, &title) {
                eprintln!(
                    "hydra desktop: could not update a browsing history title ({:?})",
                    error.kind()
                );
            }
        }
    });
    let loaded = remember.clone();
    view.connect_load_changed(move |view, event| match event {
        LoadEvent::Started => committed.set(false),
        LoadEvent::Committed => committed.set(true),
        LoadEvent::Finished if committed.replace(false) => loaded(view),
        _ => (),
    });
    view.connect_uri_notify(move |view| {
        let Some(uri) = view.uri() else { return };
        if !view.is_loading()
            && !recorded
                .borrow()
                .as_ref()
                .is_some_and(|(url, _)| url == uri.as_str())
            && view
                .back_forward_list()
                .and_then(|list| list.current_item())
                .and_then(|item| item.uri())
                .as_deref()
                == Some(uri.as_str())
        {
            remember(view);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_the_latest_visit_and_clearing_does_not_repeat_the_import() {
        let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        let native = root.join("native");
        let electron = root.join("electron");
        std::fs::create_dir_all(&electron).unwrap();
        let records = electron.join(ELECTRON_RECORDS);
        let original = json!({"history": [
            {"id": "saved", "url": "https://name:password@example.test/old", "title": "Old",
                "visitedAt": "2025-01-01T00:00:00.000Z"},
            {"id": "invalid", "url": "file:///tmp/private", "title": "Local file",
                "visitedAt": "2025-01-01T00:00:00.000Z"},
        ]});
        std::fs::write(&records, original.to_string()).unwrap();
        let host = Url::parse("http://127.0.0.1:3030").unwrap();
        let history = VisitHistory::new(native.clone(), Some(electron.clone()), host.clone());
        assert_eq!(history.url("saved").unwrap(), "https://example.test/old");
        history.record(host.as_str(), "Host").unwrap();
        let id = history
            .record("https://example.test/", "")
            .unwrap()
            .unwrap();
        let before = history.list().unwrap();
        history.fill_title(&id, "Late title").unwrap();
        assert_eq!(history.list().unwrap()[0]["title"], "Late title");
        history.record("https://example.test/", "Reloaded").unwrap();
        let after = history.list().unwrap();
        assert_eq!(after.as_array().unwrap().len(), 2);
        assert_eq!(after[0]["id"], before[0]["id"]);
        assert_eq!(after[0]["title"], "Reloaded");
        assert!(!after[0]["visitedAt"].as_str().unwrap().starts_with("1970-"));
        history.clear().unwrap();
        history.fill_title(&id, "After clearing").unwrap();
        let reopened = VisitHistory::new(native, Some(electron), host);
        assert_eq!(reopened.list().unwrap(), json!([]));
        assert_eq!(
            std::fs::read_to_string(records).unwrap(),
            original.to_string()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
