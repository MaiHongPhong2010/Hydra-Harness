//! Explicit, exclusive legacy Browser profile claims; cookie files remain untouched.

use crate::files::{FileSnapshot, WorkspaceFiles};
use cap_std::fs::OpenOptions;
use serde::{
    de::{self, MapAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    fs::File,
    io,
    path::PathBuf,
    time::UNIX_EPOCH,
};

const LEDGER: &str = "agent-profiles.json";
const LOCK: &str = "agent-profiles.json.lock";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

/// Metadata for an existing random legacy profile, without reading its contents.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    /// Directory modification time in milliseconds since the Unix epoch.
    pub modified_at: Option<u64>,
    pub selected: bool,
    /// True when any chat, including this chat, has explicitly claimed this profile.
    pub claimed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub profiles: Vec<Profile>,
    pub selected: Option<String>,
}

/// The root is the Browser directory, not its `agent` child. Construction performs no I/O.
pub struct Profiles {
    root: PathBuf,
}

#[derive(Default, Serialize)]
struct Claims(BTreeMap<String, String>);

impl<'de> Deserialize<'de> for Claims {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ClaimVisitor;
        impl<'de> Visitor<'de> for ClaimVisitor {
            type Value = Claims;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a bounded map of unique profile claims")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Claims, M::Error> {
                let mut claims = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, String>()? {
                    if claims.len() >= MAX_ENTRIES || claims.insert(key, value).is_some() {
                        return Err(de::Error::custom("invalid profile claims"));
                    }
                }
                Ok(Claims(claims))
            }
        }
        deserializer.deserialize_map(ClaimVisitor)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ledger {
    format_version: u32,
    claims: Claims,
}

impl Default for Ledger {
    fn default() -> Self {
        Self {
            format_version: 1,
            claims: Claims::default(),
        }
    }
}

impl Profiles {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// List legacy directory metadata and explicit claims without creating files.
    pub fn list(&self, session: &str) -> io::Result<State> {
        let key = session_key(session)?;
        let Some(files) = self.files()? else {
            return Ok(State {
                profiles: Vec::new(),
                selected: None,
            });
        };
        let (ledger, _) = self.read(&files)?;
        self.state(&files, &ledger, &key)
    }

    /// Resolve an explicit claim or the deterministic session SHA256 directory, without creation.
    pub fn resolve(&self, session: &str) -> io::Result<PathBuf> {
        let key = session_key(session)?;
        let Some(files) = self.files()? else {
            return Ok(self.root.join("agent").join(key));
        };
        let (ledger, _) = self.read(&files)?;
        let id = ledger.claims.0.get(&key).unwrap_or(&key);
        let path = self.root.join("agent").join(id);
        match files.open_private_directory(&path, false) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound && id == &key => {}
            Err(error) => return Err(error),
        }
        Ok(path)
    }

    /// Atomically select one existing legacy profile, or release this chat's claim with `None`.
    /// Claims are exclusive across chats. Busy concurrent writers return an error for retry.
    pub fn select(&self, session: &str, legacy: Option<&str>) -> io::Result<State> {
        let key = session_key(session)?;
        if legacy.is_some_and(|id| !hex(id, 32)) {
            return Err(invalid());
        }
        let Some(files) = self.files()? else {
            return if legacy.is_none() {
                Ok(State {
                    profiles: Vec::new(),
                    selected: None,
                })
            } else {
                Err(invalid())
            };
        };
        if let Some(id) = legacy {
            self.legacy_directory(&files, id)?;
        }
        let (prior, _) = self.read(&files)?;
        check_claim(&prior, &key, legacy)?;
        let state = self.state(&files, &prior, &key)?;
        if prior.claims.0.get(&key).map(String::as_str) == legacy {
            return Ok(state);
        }
        let _lock = self.lock(&files)?;
        let (mut ledger, snapshot) = self.read(&files)?;
        check_claim(&ledger, &key, legacy)?;
        if let Some(id) = legacy {
            self.legacy_directory(&files, id)?;
            ledger.claims.0.insert(key.clone(), id.into());
        } else {
            ledger.claims.0.remove(&key);
        }
        let state = self.state(&files, &ledger, &key)?;
        let bytes = serde_json::to_vec(&ledger).map_err(|_| invalid())?;
        if bytes.len() > MAX_BYTES {
            return Err(invalid());
        }
        files.restore(
            &self.root.join(LEDGER),
            snapshot.as_ref().map(|saved| saved.version.as_str()),
            Some(&bytes),
        )?;
        Ok(state)
    }

    fn files(&self) -> io::Result<Option<WorkspaceFiles>> {
        if !self.root.is_absolute() {
            return Err(invalid());
        }
        match WorkspaceFiles::open(self.root.clone()) {
            Ok(files) => Ok(Some(files)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Even an absent Browser root must have no linked existing ancestor.
                for ancestor in self.root.ancestors().skip(1) {
                    match WorkspaceFiles::open(ancestor.to_owned()) {
                        Ok(_) => return Ok(None),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
                Err(invalid())
            }
            Err(error) => Err(error),
        }
    }

    fn read(&self, files: &WorkspaceFiles) -> io::Result<(Ledger, Option<FileSnapshot>)> {
        let snapshot = files.snapshot(&self.root.join(LEDGER), MAX_BYTES)?;
        let ledger: Ledger = match &snapshot {
            None => Ledger::default(),
            Some(saved) => serde_json::from_slice(&saved.bytes).map_err(|_| invalid())?,
        };
        if ledger.format_version != 1 {
            return Err(invalid());
        }
        let mut claimed = HashSet::new();
        for (session, id) in &ledger.claims.0 {
            if !hex(session, 64) || !hex(id, 32) || !claimed.insert(id) {
                return Err(invalid());
            }
            self.legacy_directory(files, id)?;
        }
        Ok((ledger, snapshot))
    }

    fn legacy_directory(&self, files: &WorkspaceFiles, id: &str) -> io::Result<()> {
        if !hex(id, 32) {
            return Err(invalid());
        }
        files.open_private_directory(&self.root.join("agent").join(id), false)?;
        Ok(())
    }

    fn state(&self, files: &WorkspaceFiles, ledger: &Ledger, session: &str) -> io::Result<State> {
        let selected = ledger.claims.0.get(session).cloned();
        let directory = match files.open_private_directory(&self.root.join("agent"), false) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(State {
                    profiles: Vec::new(),
                    selected,
                })
            }
            Err(error) => return Err(error),
        };
        let mut profiles = Vec::new();
        for child in directory.entries()? {
            let child = child?;
            let Some(id) = child
                .file_name()
                .to_str()
                .map(str::to_owned)
                .filter(|id| hex(id, 32))
            else {
                continue;
            };
            let metadata = directory.symlink_metadata(&id)?;
            if !metadata.is_dir() {
                continue;
            }
            let confined =
                files.open_private_directory(&self.root.join("agent").join(&id), false)?;
            if profiles.len() >= MAX_ENTRIES {
                return Err(invalid());
            }
            let modified_at = confined
                .dir_metadata()?
                .modified()
                .ok()
                .and_then(|time| time.into_std().duration_since(UNIX_EPOCH).ok())
                .and_then(|duration| u64::try_from(duration.as_millis()).ok());
            profiles.push(Profile {
                selected: selected.as_deref() == Some(&id),
                claimed: ledger.claims.0.values().any(|claimed| claimed == &id),
                id,
                modified_at,
            });
        }
        profiles.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(State { profiles, selected })
    }

    fn lock(&self, files: &WorkspaceFiles) -> io::Result<File> {
        let path = self.root.join(LOCK);
        match files.check_empty_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match files.restore(&path, None, Some(&[])) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
        let directory = files.open_private_directory(&self.root, false)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            options.follow(FollowSymlinks::No);
        }
        #[cfg(windows)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let lock = directory.open_with(LOCK, &options)?.into_std();
        check_lock(&lock)?;
        lock.try_lock().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "Browser profile selection is busy; retry the selection",
            )
        })?;
        check_lock(&lock)?;
        files.check_empty_file(&path)?;
        Ok(lock)
    }
}

fn check_lock(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != 0 {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn check_claim(ledger: &Ledger, session: &str, legacy: Option<&str>) -> io::Result<()> {
    if legacy.is_some_and(|id| {
        ledger
            .claims
            .0
            .iter()
            .any(|(owner, claimed)| owner != session && claimed == id)
    }) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Legacy Browser profile is claimed by another chat",
        ));
    }
    Ok(())
}

fn session_key(session: &str) -> io::Result<String> {
    if session.is_empty()
        || session.len() > 128
        || !session
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return Err(invalid());
    }
    Ok(Sha256::digest(session.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or unsafe Browser profile selection data",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::Path,
        sync::{Arc, Barrier},
    };

    const FIRST: &str = "11111111111111111111111111111111";
    const SECOND: &str = "22222222222222222222222222222222";

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for id in [FIRST, SECOND] {
            fs::create_dir_all(root.path().join("agent").join(id)).unwrap();
            fs::write(
                root.path().join("agent").join(id).join("untouched.txt"),
                b"original profile",
            )
            .unwrap();
        }
        root
    }

    fn preserved(root: &Path) {
        for id in [FIRST, SECOND] {
            assert_eq!(
                fs::read(root.join("agent").join(id).join("untouched.txt")).unwrap(),
                b"original profile"
            );
        }
    }

    #[test]
    fn absent_profiles_resolve_without_creation_and_sessions_stay_separate() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("browser");
        let store = Profiles::new(root.clone());
        assert!(store.list("one").unwrap().profiles.is_empty());
        assert_eq!(
            store.resolve("one").unwrap(),
            root.join("agent").join(session_key("one").unwrap())
        );
        assert_ne!(store.resolve("one").unwrap(), store.resolve("ONE").unwrap());
        assert!(store.select("one", None).unwrap().selected.is_none());
        assert!(!root.exists());
    }

    #[test]
    fn explicit_claims_survive_restart_switch_and_release_without_touching_profiles() {
        let root = fixture();
        let store = Profiles::new(root.path().into());
        let before = store.list("one").unwrap();
        assert_eq!(before.profiles.len(), 2);
        assert!(before
            .profiles
            .iter()
            .all(|profile| !profile.selected && !profile.claimed));
        assert!(!root.path().join(LEDGER).exists());
        assert_eq!(
            store
                .select("one", Some(FIRST))
                .unwrap()
                .selected
                .as_deref(),
            Some(FIRST)
        );
        let reopened = Profiles::new(root.path().into());
        assert_eq!(
            reopened.resolve("one").unwrap(),
            root.path().join("agent").join(FIRST)
        );
        let other = reopened.list("two").unwrap();
        assert!(other
            .profiles
            .iter()
            .any(|profile| profile.id == FIRST && profile.claimed && !profile.selected));
        assert!(reopened.select("two", Some(FIRST)).is_err());
        reopened.select("one", Some(SECOND)).unwrap();
        reopened.select("two", Some(FIRST)).unwrap();
        reopened.select("one", None).unwrap();
        assert_eq!(
            reopened.resolve("one").unwrap(),
            root.path().join("agent").join(session_key("one").unwrap())
        );
        assert_eq!(
            reopened.resolve("two").unwrap(),
            root.path().join("agent").join(FIRST)
        );
        preserved(root.path());
    }

    #[test]
    fn invalid_requests_leave_no_ledger_or_lock() {
        let root = fixture();
        let store = Profiles::new(root.path().into());
        for session in ["", "../one", "one/two", "a b"] {
            assert!(store.list(session).is_err());
            assert!(store.resolve(session).is_err());
            assert!(store.select(session, Some(FIRST)).is_err());
        }
        for id in [
            "../one",
            "ABCDEF0123456789abcdef0123456789ab",
            "33333333333333333333333333333333",
        ] {
            assert!(store.select("one", Some(id)).is_err());
        }
        assert!(!root.path().join(LEDGER).exists());
        assert!(!root.path().join(LOCK).exists());
        preserved(root.path());
    }

    #[test]
    fn malformed_unknown_duplicate_and_missing_directory_ledgers_are_not_rewritten() {
        let root = fixture();
        let store = Profiles::new(root.path().into());
        let one = session_key("one").unwrap();
        let two = session_key("two").unwrap();
        for text in [
            "{".into(),
            "{\"formatVersion\":2,\"claims\":{}}".into(),
            "{\"formatVersion\":1,\"claims\":{},\"extra\":true}".into(),
            format!("{{\"formatVersion\":1,\"claims\":{{\"{one}\":\"{FIRST}\",\"{one}\":\"{SECOND}\"}}}}"),
            format!("{{\"formatVersion\":1,\"claims\":{{\"{one}\":\"{FIRST}\",\"{two}\":\"{FIRST}\"}}}}"),
            format!("{{\"formatVersion\":1,\"claims\":{{\"{one}\":\"33333333333333333333333333333333\"}}}}"),
        ] {
            fs::write(root.path().join(LEDGER), &text).unwrap();
            assert!(store.list("one").is_err());
            assert!(store.resolve("one").is_err());
            assert!(store.select("one", Some(FIRST)).is_err());
            assert_eq!(fs::read_to_string(root.path().join(LEDGER)).unwrap(), text);
            assert!(!root.path().join(LOCK).exists());
        }
        preserved(root.path());
    }

    #[test]
    fn hardlinked_ledger_and_lock_are_refused_without_changing_their_sources() {
        for name in [LEDGER, LOCK] {
            let root = fixture();
            let outside = tempfile::tempdir().unwrap();
            let source = outside.path().join("source");
            let bytes = if name == LEDGER {
                b"{\"formatVersion\":1,\"claims\":{}}".as_slice()
            } else {
                b"".as_slice()
            };
            fs::write(&source, bytes).unwrap();
            fs::hard_link(&source, root.path().join(name)).unwrap();
            let store = Profiles::new(root.path().into());
            assert!(store.select("one", Some(FIRST)).is_err());
            assert_eq!(fs::read(&source).unwrap(), bytes);
            if name == LOCK {
                assert!(!root.path().join(LEDGER).exists());
            }
            preserved(root.path());
        }
    }

    #[test]
    fn concurrent_chat_claims_never_both_publish_the_same_profile() {
        let root = fixture();
        let barrier = Arc::new(Barrier::new(2));
        let workers = ["one", "two"].map(|session| {
            let path = root.path().to_owned();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                Profiles::new(path).select(session, Some(FIRST)).is_ok()
            })
        });
        let successes = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .filter(|success| *success)
            .count();
        assert_eq!(successes, 1);
        let store = Profiles::new(root.path().into());
        let selected = [
            store.list("one").unwrap().selected,
            store.list("two").unwrap().selected,
        ];
        assert_eq!(
            selected
                .iter()
                .filter(|value| value.as_deref() == Some(FIRST))
                .count(),
            1
        );
        preserved(root.path());
    }

    #[cfg(unix)]
    #[test]
    fn linked_directories_and_ledgers_never_grant_a_claim() {
        use std::os::unix::fs::symlink;
        let root = fixture();
        let outside = tempfile::tempdir().unwrap();
        let id = "33333333333333333333333333333333";
        symlink(outside.path(), root.path().join("agent").join(id)).unwrap();
        let store = Profiles::new(root.path().into());
        assert!(store.select("one", Some(id)).is_err());
        assert!(!root.path().join(LEDGER).exists());
        let source = outside.path().join("ledger");
        fs::write(&source, b"{\"formatVersion\":1,\"claims\":{}}").unwrap();
        symlink(&source, root.path().join(LEDGER)).unwrap();
        assert!(store.list("one").is_err());
        assert!(store.select("one", Some(FIRST)).is_err());
        assert!(!root.path().join(LOCK).exists());
    }
}
