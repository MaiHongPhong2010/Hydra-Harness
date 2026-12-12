//! Durable Windows launcher choice, owned for one desktop process lifetime.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(crate) const NATIVE: &str = "native";

pub(crate) fn hydra_home(
    configured: Option<&OsStr>,
    user_profile: impl FnOnce() -> Option<PathBuf>,
) -> io::Result<PathBuf> {
    let profile = || user_profile().ok_or_else(|| io::Error::other("Windows profile directory unavailable"));
    let path = match configured.filter(|path| !path.to_string_lossy().trim().is_empty()) {
        Some(path) => {
            if let Some(relative) = path.to_str().and_then(|value| {
                if value == "~" { Some("") } else { value.strip_prefix("~/").or_else(|| value.strip_prefix(r"~\")) }
            }) {
                profile()?.join(relative)
            } else {
                PathBuf::from(path)
            }
        }
        None => profile()?.join(".hydra"),
    };
    std::path::absolute(path)
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Record {
    pub(crate) active: String,
    pub(crate) selected: String,
    clean: bool,
}

impl Default for Record {
    fn default() -> Self {
        Self { active: NATIVE.into(), selected: NATIVE.into(), clean: true }
    }
}

pub(crate) fn distro(value: &str) -> io::Result<Option<&str>> {
    if value == NATIVE {
        return Ok(None);
    }
    value.strip_prefix("wsl:")
        .filter(|name| crate::wsl_share::valid_distro(name))
        .map(Some)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid desktop environment"))
}

pub(crate) struct Store {
    directory: PathBuf,
    record: Mutex<Record>,
    launcher_lock: File,
}

impl Drop for Store {
    fn drop(&mut self) {
        // A child between fork and exec can still hold a duplicate of this file description.
        // Closing the handle remains the fallback if the OS refuses an explicit unlock.
        let _ = self.launcher_lock.unlock();
    }
}

impl Store {
    pub(crate) fn open(home: &Path) -> io::Result<Self> {
        let directory = home.join("desktop-rust");
        fs::create_dir_all(&directory)?;
        let lock = OpenOptions::new().write(true).create(true).truncate(false)
            .open(directory.join("environment.lock"))?;
        lock.try_lock().map_err(|error| {
            io::Error::other(format!("Could not lock the desktop environment for this profile: {error}"))
        })?;
        let record = if let Some(record) = read_json::<Record>(&directory.join("environment.json"))? {
            distro(&record.active)?;
            distro(&record.selected)?;
            record
        } else {
            legacy(home).unwrap_or_default()
        };
        Ok(Self { directory, record: Mutex::new(record), launcher_lock: lock })
    }

    pub(crate) fn snapshot(&self) -> io::Result<Record> {
        Ok(self.record.lock().map_err(|_| io::Error::other("Desktop environment unavailable"))?.clone())
    }

    pub(crate) fn boot_choice(&self) -> io::Result<String> {
        let record = self.snapshot()?;
        Ok(if record.clean { record.selected } else { record.active })
    }

    pub(crate) fn started(&self, choice: &str) -> io::Result<()> {
        distro(choice)?;
        self.update(|record| {
            record.active = choice.into();
            record.clean = false;
        })
    }

    pub(crate) fn select(&self, choice: &str) -> io::Result<()> {
        distro(choice)?;
        self.update(|record| record.selected = choice.into())
    }

    pub(crate) fn finished(&self) -> io::Result<()> {
        self.update(|record| record.clean = true)
    }

    fn update(&self, change: impl FnOnce(&mut Record)) -> io::Result<()> {
        let mut record = self.record.lock().map_err(|_| io::Error::other("Desktop environment unavailable"))?;
        let mut next = record.clone();
        change(&mut next);
        let temporary = self.directory.join(format!("environment.{}.tmp", uuid::Uuid::new_v4()));
        let mut file = File::create_new(&temporary)?;
        let result = (|| -> io::Result<()> {
            serde_json::to_writer(&mut file, &next)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, self.directory.join("environment.json"))
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(temporary);
            return Err(error);
        }
        *record = next;
        Ok(())
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut raw = Vec::new();
    file.take(65_537).read_to_end(&mut raw)?;
    if raw.len() > 65_536 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Desktop environment record is too large"));
    }
    serde_json::from_slice(&raw).map(Some).map_err(Into::into)
}

fn legacy(home: &Path) -> Option<Record> {
    #[derive(Deserialize)]
    struct Selection { value: String }
    #[derive(Deserialize)]
    struct Legacy { active: Selection, requested: Selection, clean: bool }

    let record = read_json::<Legacy>(&home.join("desktop-electron").join("environment.json")).ok()??;
    distro(&record.active.value).ok()?;
    distro(&record.requested.value).ok()?;
    Some(Record { active: record.active.value, selected: record.requested.value, clean: record.clean })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_uses_the_same_default_and_tilde_home_as_the_native_cli() {
        let directory = std::env::temp_dir().join("Windows profile");
        let profile = || Some(directory.clone());
        assert_eq!(hydra_home(None, profile).unwrap(), directory.join(".hydra"));
        assert_eq!(hydra_home(Some(OsStr::new("  ")), profile).unwrap(), directory.join(".hydra"));
        assert_eq!(hydra_home(Some(OsStr::new(r"~\Hydra #")), profile).unwrap(), directory.join("Hydra #"));
        assert_eq!(hydra_home(Some(OsStr::new("~")), profile).unwrap(), directory);
    }

    #[test]
    fn retains_active_environment_after_crash_then_applies_saved_choice_after_clean_exit() {
        let home = std::env::temp_dir().join(format!("hydra-env-{}", uuid::Uuid::new_v4()));
        let store = Store::open(&home).unwrap();
        assert_eq!(store.boot_choice().unwrap(), NATIVE);
        assert!(Store::open(&home).is_err());
        store.started(NATIVE).unwrap();
        store.select("wsl:Ubuntu tiếng Việt").unwrap();
        assert!(store.select("wsl:--exec").is_err());
        drop(store);

        let store = Store::open(&home).unwrap();
        assert_eq!(store.boot_choice().unwrap(), NATIVE);
        assert_eq!(store.snapshot().unwrap().selected, "wsl:Ubuntu tiếng Việt");
        store.finished().unwrap();
        drop(store);

        let store = Store::open(&home).unwrap();
        assert_eq!(store.boot_choice().unwrap(), "wsl:Ubuntu tiếng Việt");
        store.started("wsl:Ubuntu tiếng Việt").unwrap();
        drop(store);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn dropping_the_owner_releases_the_lock_even_with_a_duplicate_handle() {
        let home = tempfile::tempdir().unwrap();
        let owner = Store::open(home.path()).unwrap();
        let duplicate = owner.launcher_lock.try_clone().unwrap();
        assert!(Store::open(home.path()).is_err());
        drop(owner);

        let next = Store::open(home.path()).unwrap();
        drop(duplicate);
        assert!(Store::open(home.path()).is_err());
        drop(next);
        assert!(Store::open(home.path()).is_ok());
    }

    #[test]
    fn imports_legacy_choices_once_without_trusting_saved_runtime_paths() {
        let home = std::env::temp_dir().join(format!("hydra-env-{}", uuid::Uuid::new_v4()));
        let legacy = home.join("desktop-electron");
        fs::create_dir_all(&legacy).unwrap();
        let file = legacy.join("environment.json");
        let raw = br#"{"active":{"value":"native"},"requested":{"value":"wsl:Debian","node":"obsolete"},"clean":true}"#;
        fs::write(&file, raw).unwrap();
        let store = Store::open(&home).unwrap();
        assert_eq!(store.boot_choice().unwrap(), "wsl:Debian");
        store.started(NATIVE).unwrap(); // Explicit Native recovery leaves the saved choice intact.
        assert_eq!(store.snapshot().unwrap().selected, "wsl:Debian");
        store.select(NATIVE).unwrap();
        store.finished().unwrap();
        drop(store);
        assert_eq!(fs::read(&file).unwrap(), raw);
        let store = Store::open(&home).unwrap();
        assert_eq!(store.boot_choice().unwrap(), NATIVE);
        drop(store);
        fs::remove_dir_all(home).unwrap();
    }
}
