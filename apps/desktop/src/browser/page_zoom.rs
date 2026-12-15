//! Saved page zoom for Browser hosts, independent of the Hydra window zoom.
use super::profile_store;
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::PathBuf, sync::Once};
use tauri::Url;
use webkit2gtk::{WebView, WebViewExt};

const RECORDS: &str = "page-zoom.json";
const DEFAULT: u16 = 100;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    In,
    Out,
    Reset,
}

impl Action {
    pub(super) fn apply(self, percent: u16) -> u16 {
        match self {
            Self::In => (percent + 10).min(300),
            Self::Out => percent.saturating_sub(10).max(30),
            Self::Reset => DEFAULT,
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    hosts: BTreeMap<String, u16>,
    electron_imported: bool,
}

pub(super) struct Zoom {
    directory: PathBuf,
    electron_partition: Option<PathBuf>,
    migration: Once,
}

impl Zoom {
    pub(super) fn new(directory: PathBuf, electron_directory: Option<PathBuf>) -> Self {
        Self {
            directory,
            electron_partition: electron_directory
                .map(|root| root.join("Partitions/hydra-controlled-browser")),
            migration: Once::new(),
        }
    }

    fn stored(&self, host: &str) -> io::Result<u16> {
        self.migrate();
        Ok(self
            .read()?
            .hosts
            .get(host)
            .copied()
            .unwrap_or(DEFAULT)
            .clamp(30, 300))
    }

    pub(super) fn apply_to(&self, view: &WebView) {
        let percent = host(view).map_or(Ok(DEFAULT), |host| self.stored(&host));
        view.set_zoom_level(
            f64::from(percent.unwrap_or_else(|error| {
                eprintln!(
                    "hydra desktop: could not read page zoom ({:?})",
                    error.kind()
                );
                DEFAULT
            })) / 100.0,
        );
    }

    pub(super) fn save(&self, host: &str, percent: u16) -> io::Result<()> {
        self.migrate();
        self.edit(|ledger| {
            if percent == DEFAULT {
                ledger.hosts.remove(host);
            } else {
                ledger.hosts.insert(host.to_owned(), percent);
            }
        })
    }

    fn read(&self) -> io::Result<Ledger> {
        profile_store::open(&self.directory)?
            .as_ref()
            .map_or_else(|| Ok(Ledger::default()), read_ledger)
    }

    fn edit(&self, edit: impl FnOnce(&mut Ledger)) -> io::Result<()> {
        profile_store::update(&self.directory, RECORDS, "page-zoom.lock", |directory| {
            let mut ledger = read_ledger(directory)?;
            edit(&mut ledger);
            Ok(ledger)
        })
    }

    fn migrate(&self) {
        self.migration.call_once(|| {
            if let Err(error) = self.import() {
                eprintln!(
                    "hydra desktop: could not import Electron page zoom ({:?})",
                    error.kind()
                );
            }
        });
    }

    fn import(&self) -> io::Result<()> {
        let Some(partition) = &self.electron_partition else {
            return Ok(());
        };
        if self.read()?.electron_imported {
            return Ok(());
        }
        let Some(directory) = profile_store::open(partition)? else {
            return Ok(());
        };
        let Some(bytes) = profile_store::read_bounded(&directory, "Preferences")? else {
            return Ok(());
        };
        let preferences: serde_json::Value = serde_json::from_slice(&bytes)?;
        let imported = preferences
            .pointer("/partition/per_host_zoom_levels")
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flat_map(|partitions| partitions.values())
            .filter_map(serde_json::Value::as_object)
            .flat_map(|hosts| hosts.iter())
            .filter_map(|(host, level)| {
                let url = Url::parse(&format!("http://{host}/")).ok()?;
                if url.host_str() != Some(host.as_str()) {
                    return None;
                }
                let percent = (1.2_f64.powf(level.as_f64()?) * 100.0)
                    .round()
                    .clamp(30.0, 300.0) as u16;
                (percent != DEFAULT).then_some((host.clone(), percent))
            });
        self.edit(|ledger| {
            if !ledger.electron_imported {
                for (host, percent) in imported {
                    ledger.hosts.entry(host).or_insert(percent);
                }
                ledger.electron_imported = true;
            }
        })
    }
}

pub(super) fn host(view: &WebView) -> Option<String> {
    let url = Url::parse(&view.uri()?).ok()?;
    if matches!(url.scheme(), "http" | "https") {
        url.host_str().map(str::to_owned)
    } else {
        None
    }
}

pub(super) fn percent(view: &WebView) -> u16 {
    (view.zoom_level() * 100.0).round().clamp(30.0, 300.0) as u16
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

    #[test]
    fn imports_electron_zoom_once_and_keeps_resets() {
        let root = std::env::temp_dir().join(gtk::glib::uuid_string_random().as_str());
        let native = root.join("native");
        let electron = root.join("electron");
        let partition = electron.join("Partitions/hydra-controlled-browser");
        std::fs::create_dir_all(&partition).unwrap();
        let preferences = partition.join("Preferences");
        let original = r#"{"partition":{"per_host_zoom_levels":{"3993038054317093863":{
          "localhost":0.5227586988632231,"invalid:123":1,"minimum.test":-99,"maximum.test":99
        }}}}"#;
        std::fs::write(&preferences, original).unwrap();
        let zoom = Zoom::new(native.clone(), Some(electron.clone()));
        assert_eq!(zoom.stored("localhost").unwrap(), 110);
        assert_eq!(zoom.stored("invalid:123").unwrap(), 100);
        assert_eq!(Action::Out.apply(zoom.stored("minimum.test").unwrap()), 30);
        assert_eq!(Action::In.apply(zoom.stored("maximum.test").unwrap()), 300);
        zoom.save("localhost", Action::In.apply(110)).unwrap();
        let reopened = Zoom::new(native.clone(), Some(electron.clone()));
        assert_eq!(reopened.stored("localhost").unwrap(), 120);
        reopened
            .save("localhost", Action::Reset.apply(120))
            .unwrap();
        assert_eq!(
            Zoom::new(native, Some(electron))
                .stored("localhost")
                .unwrap(),
            100
        );
        assert_eq!(std::fs::read_to_string(preferences).unwrap(), original);
        std::fs::remove_dir_all(root).unwrap();
    }
}
