//! Pinned WeCom guide acquisition and atomic publication in the profile cache.

use cap_std::fs::OpenOptions;
use flate2::read::GzDecoder;
use hydra_desktop_rust::files::WorkspaceFiles;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{watch, Mutex};

const URL: &str = "https://codeload.github.com/WecomTeam/wecom-cli/tar.gz/078e7e10c2c815734892d60b915f155d39e6687b";
const PIN: &str = "213495df5c3a7285cd8f6e956bea9f9be8b325315acb189774438c371e017e67";
const PIN_BYTES: usize = 2_021_517;
const MAX_DOWNLOAD: usize = 4 * 1024 * 1024;
const MAX_TAR: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 8192;
const SHARED: &str = "skills/wecomcli-shared/SKILL.md";
const MARKER: &str = ".hydra-guides-pin";

#[derive(Clone)]
pub(super) struct Guides(Arc<Inner>);

struct Inner {
    profile: PathBuf,
    root: PathBuf,
    custom: bool,
    verified: AtomicBool,
    preparation: Mutex<()>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid WeCom guides")
}

impl Guides {
    /// A local override must already contain its shared guide through confined regular files.
    pub fn open(profile: &Path, custom: Option<&Path>) -> io::Result<Self> {
        WorkspaceFiles::open(profile.to_owned())?;
        let root = custom
            .map(Path::to_owned)
            .unwrap_or_else(|| profile.join("cache/wecom").join(PIN));
        if !root.is_absolute() {
            return Err(invalid());
        }
        if custom.is_some() {
            check_shared(&root)?;
        }
        Ok(Self(Arc::new(Inner {
            profile: profile.to_owned(),
            root,
            custom: custom.is_some(),
            verified: AtomicBool::new(false),
            preparation: Mutex::new(()),
        })))
    }

    /// Cached bytes are verified once per Host. Each read rechecks the confined marker and entry guide.
    pub fn ready(&self) -> Option<PathBuf> {
        check_shared(&self.0.root).ok()?;
        if self.0.custom {
            return Some(self.0.root.clone());
        }
        let files = WorkspaceFiles::open(self.0.root.clone()).ok()?;
        let mut marker = String::new();
        files
            .open_confined(&self.0.root.join(MARKER))
            .ok()?
            .take(128)
            .read_to_string(&mut marker)
            .ok()?;
        if marker != PIN {
            return None;
        }
        if !self.0.verified.load(Ordering::Acquire) {
            let retained = read_tree(&self.0.root).ok()?;
            verify(&retained, PIN_BYTES, PIN).ok()?;
            self.0.verified.store(true, Ordering::Release);
        }
        Some(self.0.root.clone())
    }

    /// Share preparation within this registration. Cancelling a waiting caller leaves the owner intact.
    pub async fn ensure(
        &self,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<PathBuf, &'static str> {
        if *cancel.borrow() {
            return Err("cancelled");
        }
        let _preparation = tokio::select! {
            lock = self.0.preparation.lock() => lock,
            _ = cancel.changed() => return Err("cancelled"),
        };
        if *cancel.borrow() {
            return Err("cancelled");
        }
        if let Some(root) = self.ready() {
            return Ok(root);
        }
        if self.0.custom {
            return Err("guides-unavailable");
        }
        let bytes = download(cancel).await?;
        let files = tokio::task::spawn_blocking(move || {
            let files = read_archive(&bytes)?;
            verify(&files, PIN_BYTES, PIN)?;
            Ok::<_, io::Error>(files)
        })
        .await
        .map_err(|_| "guides-invalid")?
        .map_err(|_| "guides-invalid")?;
        if *cancel.borrow() {
            return Err("cancelled");
        }
        let guides = self.clone();
        let cancellation = cancel.clone();
        tokio::task::spawn_blocking(move || guides.publish(&files, &cancellation))
            .await
            .map_err(|_| "guides-install-failed")??;
        self.0.verified.store(true, Ordering::Release);
        self.ready().ok_or("guides-install-failed")
    }

    fn publish(
        &self,
        files: &BTreeMap<String, Vec<u8>>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), &'static str> {
        let workspace =
            WorkspaceFiles::open(self.0.profile.clone()).map_err(|_| "guides-install-failed")?;
        for relative in ["cache", "cache/wecom"] {
            workspace
                .open_private_directory(&self.0.profile.join(relative), true)
                .map_err(|_| "guides-install-failed")?;
        }
        let parent_path = self.0.profile.join("cache/wecom");
        let parent = workspace
            .open_private_directory(&parent_path, false)
            .map_err(|_| "guides-install-failed")?;
        let name = format!("stage-{}", uuid::Uuid::new_v4());
        let staged = parent_path.join(&name);
        super::process::create_private_directory(&staged).map_err(|_| "guides-install-failed")?;
        let result = (|| -> Result<(), &'static str> {
            let output =
                WorkspaceFiles::open(staged.clone()).map_err(|_| "guides-install-failed")?;
            for (relative, bytes) in files {
                if *cancel.borrow() {
                    return Err("cancelled");
                }
                let path = staged.join(relative);
                let mut directory = staged.clone();
                for part in Path::new(relative).parent().unwrap().components() {
                    directory.push(part);
                    output
                        .open_private_directory(&directory, true)
                        .map_err(|_| "guides-install-failed")?;
                }
                let dir = output
                    .open_private_directory(path.parent().unwrap(), false)
                    .map_err(|_| "guides-install-failed")?;
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use cap_std::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = dir
                    .open_with(path.file_name().unwrap(), &options)
                    .map_err(|_| "guides-install-failed")?;
                file.write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .map_err(|_| "guides-install-failed")?;
            }
            let dir = output
                .open_private_directory(&staged, false)
                .map_err(|_| "guides-install-failed")?;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut marker = dir
                .open_with(MARKER, &options)
                .map_err(|_| "guides-install-failed")?;
            marker
                .write_all(PIN.as_bytes())
                .and_then(|()| marker.sync_all())
                .map_err(|_| "guides-install-failed")?;
            drop(marker);
            if *cancel.borrow() {
                return Err("cancelled");
            }
            let retired = match parent.symlink_metadata(PIN) {
                Ok(metadata) => {
                    if self.ready().is_some() {
                        return Ok(());
                    }
                    if !metadata.is_dir() || metadata.file_type().is_symlink() {
                        return Err("guides-install-failed");
                    }
                    workspace
                        .open_private_directory(&self.0.root, false)
                        .map_err(|_| "guides-install-failed")?;
                    let retired = format!("retired-{}", uuid::Uuid::new_v4());
                    parent
                        .rename(PIN, &parent, &retired)
                        .map_err(|_| "guides-install-failed")?;
                    Some(retired)
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(_) => return Err("guides-install-failed"),
            };
            match parent.rename(&name, &parent, PIN) {
                Ok(()) => Ok(()),
                Err(_) => {
                    if let Some(retired) = retired {
                        // A failed publication restores the previous owned directory when its name is still free.
                        if parent
                            .symlink_metadata(PIN)
                            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                        {
                            let _ = parent.rename(&retired, &parent, PIN);
                        }
                    }
                    Err("guides-install-failed")
                }
            }
        })();
        // The stage is one UUID-named directory created by this invocation through its private parent.
        if staged.exists() {
            let _ = workspace.delete(&staged);
        }
        result
    }
}

async fn download(cancel: &mut watch::Receiver<bool>) -> Result<Vec<u8>, &'static str> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| "guides-download-failed")?;
    let fetch = async {
        let mut response = client
            .get(URL)
            .send()
            .await
            .map_err(|_| "guides-download-failed")?;
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|bytes| bytes > MAX_DOWNLOAD as u64)
        {
            return Err("guides-download-failed");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "guides-download-failed")?
        {
            if bytes
                .len()
                .checked_add(chunk.len())
                .is_none_or(|size| size > MAX_DOWNLOAD)
            {
                return Err("guides-invalid");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    tokio::select! { result = fetch => result, _ = cancel.changed() => Err("cancelled") }
}

fn check_shared(root: &Path) -> io::Result<()> {
    let files = WorkspaceFiles::open(root.to_owned())?;
    let file = files.open_confined(&root.join(SHARED))?;
    if file.metadata()?.len() == 0 || file.metadata()?.len() >= 64 * 1024 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    if bytes.is_empty()
        || bytes.len() >= 64 * 1024
        || bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err()
    {
        return Err(invalid());
    }
    Ok(())
}

fn safe(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with(['.', ' '])
                && !part.chars().any(|value| {
                    value.is_control()
                        || matches!(value, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
                })
                && !matches!(
                    part.split('.')
                        .next()
                        .unwrap()
                        .to_ascii_uppercase()
                        .as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                )
        })
}

fn selected(path: &str) -> bool {
    path == "LICENSE" || path.starts_with("skills/")
}

fn verify(
    files: &BTreeMap<String, Vec<u8>>,
    expected_bytes: usize,
    expected_digest: &str,
) -> io::Result<()> {
    if !files.contains_key("LICENSE")
        || !files.contains_key(SHARED)
        || files.values().map(Vec::len).sum::<usize>() != expected_bytes
        || digest(files) != expected_digest
    {
        return Err(invalid());
    }
    Ok(())
}

fn digest(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hash = Sha256::new();
    for (path, bytes) in files {
        hash.update(format!("{path}\0{}\0", bytes.len()));
        hash.update(bytes);
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Bounded<R> {
    reader: R,
    remaining: u64,
}
impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            return Err(invalid());
        }
        let length = bytes.len().min(self.remaining as usize);
        let read = self.reader.read(&mut bytes[..length])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}

fn read_archive(bytes: &[u8]) -> io::Result<BTreeMap<String, Vec<u8>>> {
    if bytes.len() > MAX_DOWNLOAD {
        return Err(invalid());
    }
    let decoder = GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(Bounded {
        reader: decoder,
        remaining: MAX_TAR,
    });
    let mut root = None;
    let mut files = BTreeMap::new();
    let mut folded = BTreeSet::new();
    let mut total = 0usize;
    for (index, entry) in archive.entries()?.enumerate() {
        if index >= MAX_ENTRIES {
            return Err(invalid());
        }
        let mut entry = entry?;
        // GitHub commit archives include a global PAX metadata header outside the repository root.
        if entry.header().entry_type().is_pax_global_extensions() {
            if entry.size() > 64 * 1024 {
                return Err(invalid());
            }
            continue;
        }
        let bytes = entry.path_bytes();
        let raw_path = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
        let path = raw_path.strip_suffix('/').unwrap_or(raw_path);
        if !safe(path) {
            return Err(invalid());
        }
        let (top, relative) = path.split_once('/').unwrap_or((path, ""));
        if root.as_deref().is_some_and(|root| root != top) {
            return Err(invalid());
        }
        root.get_or_insert_with(|| top.to_owned());
        if relative.is_empty() || !selected(relative) || entry.header().entry_type().is_dir() {
            continue;
        }
        if !entry.header().entry_type().is_file() || !folded.insert(relative.to_lowercase()) {
            return Err(invalid());
        }
        let relative = relative.to_owned();
        let size = usize::try_from(entry.size()).map_err(|_| invalid())?;
        total = total
            .checked_add(size)
            .filter(|total| *total <= PIN_BYTES)
            .ok_or_else(invalid)?;
        let mut content = Vec::with_capacity(size);
        entry.read_to_end(&mut content)?;
        if content.len() != size {
            return Err(invalid());
        }
        files.insert(relative, content);
    }
    // The gzip trailer and remaining tar bytes are consumed within the same expansion budget.
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(files)
}

fn read_tree(root: &Path) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let files = WorkspaceFiles::open(root.to_owned())?;
    let mut pending = vec![root.join("skills"), root.join("LICENSE")];
    let mut result = BTreeMap::new();
    let mut total = 0usize;
    let mut visited = 0;
    while let Some(path) = pending.pop() {
        visited += 1;
        if visited > MAX_ENTRIES {
            return Err(invalid());
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| invalid())?
            .to_str()
            .ok_or_else(invalid)?
            .replace('\\', "/");
        if !safe(&relative) {
            return Err(invalid());
        }
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            files.open_private_directory(&path, false)?;
            for entry in fs::read_dir(&path)? {
                pending.push(entry?.path());
            }
        } else {
            let mut file = files.open_confined(&path)?;
            let size = usize::try_from(file.metadata()?.len()).map_err(|_| invalid())?;
            total = total
                .checked_add(size)
                .filter(|total| *total <= PIN_BYTES)
                .ok_or_else(invalid)?;
            let mut bytes = Vec::new();
            Read::by_ref(&mut file)
                .take(size as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() != size {
                return Err(invalid());
            }
            result.insert(relative, bytes);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(items: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
        let mut output = tar::Builder::new(Vec::new());
        for (path, body, kind) in items {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o600);
            header.set_entry_type(*kind);
            header.set_cksum();
            output.append_data(&mut header, path, *body).unwrap();
        }
        let tar = output.into_inner().unwrap();
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(&tar).unwrap();
        gzip.finish().unwrap()
    }

    #[test]
    fn selection_digest_and_order_match_the_upstream_algorithm() {
        let tar = archive(&[
            (
                "repo/skills/wecomcli-shared/SKILL.md",
                b"guide",
                tar::EntryType::Regular,
            ),
            ("repo/ignored", b"other", tar::EntryType::Regular),
            ("repo/LICENSE", b"MIT", tar::EntryType::Regular),
        ]);
        let kept = read_archive(&tar).unwrap();
        assert_eq!(kept.len(), 2);
        verify(&kept, 8, &digest(&kept)).unwrap();
        assert!(verify(&kept, 9, &digest(&kept)).is_err());
        assert!(verify(&kept, 8, "wrong").is_err());
    }

    #[test]
    fn duplicate_paths_links_and_multiple_roots_are_rejected() {
        for items in [
            vec![
                ("repo/LICENSE", b"MIT".as_slice(), tar::EntryType::Regular),
                ("repo/LICENSE", b"MIT", tar::EntryType::Regular),
            ],
            vec![("repo/skills/link", b"".as_slice(), tar::EntryType::Symlink)],
            vec![
                ("repo/LICENSE", b"MIT".as_slice(), tar::EntryType::Regular),
                ("other/a", b"", tar::EntryType::Regular),
            ],
        ] {
            assert!(read_archive(&archive(&items)).is_err());
        }
        for path in [
            "repo/../escape",
            "repo/a\\b",
            "repo//a",
            "repo/skills/AUX.txt",
            "repo/skills/trailing.",
        ] {
            assert!(!safe(path));
        }
    }

    #[tokio::test]
    async fn custom_guides_are_confined_and_cancellation_prevents_download() {
        let profile = tempfile::tempdir().unwrap();
        let custom = tempfile::tempdir().unwrap();
        fs::create_dir_all(custom.path().join("skills/wecomcli-shared")).unwrap();
        fs::write(custom.path().join(SHARED), "guide").unwrap();
        let guides = Guides::open(profile.path(), Some(custom.path())).unwrap();
        assert_eq!(guides.ready().as_deref(), Some(custom.path()));
        let (_, mut cancel) = watch::channel(true);
        assert_eq!(guides.ensure(&mut cancel).await, Err("cancelled"));
        fs::remove_file(custom.path().join(SHARED)).unwrap();
        assert!(guides.ready().is_none());
        assert!(Guides::open(profile.path(), Some(custom.path())).is_err());
    }

    #[tokio::test]
    async fn a_waiting_caller_can_cancel_without_releasing_the_preparation_owner() {
        let profile = tempfile::tempdir().unwrap();
        let guides = Guides::open(profile.path(), None).unwrap();
        let held = guides.0.preparation.lock().await;
        let (stop, mut cancel) = watch::channel(false);
        let waiting = guides.clone();
        let task = tokio::spawn(async move { waiting.ensure(&mut cancel).await });
        tokio::task::yield_now().await;
        stop.send_replace(true);
        assert_eq!(task.await.unwrap(), Err("cancelled"));
        assert!(guides.0.preparation.try_lock().is_err());
        assert!(!profile.path().join("cache").exists());
        drop(held);
    }

    #[test]
    fn retry_preserves_invalid_owned_cache_and_refuses_a_file_in_its_place() {
        let profile = tempfile::tempdir().unwrap();
        let guides = Guides::open(profile.path(), None).unwrap();
        let (_, cancel) = watch::channel(false);
        let mut files = BTreeMap::from([
            ("LICENSE".into(), b"MIT".to_vec()),
            (SHARED.into(), b"first".to_vec()),
        ]);
        guides.publish(&files, &cancel).unwrap();
        files.insert(SHARED.into(), b"replacement".to_vec());
        guides.publish(&files, &cancel).unwrap();
        assert_eq!(
            fs::read(guides.0.root.join(SHARED)).unwrap(),
            b"replacement"
        );
        let retired = fs::read_dir(profile.path().join("cache/wecom"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("retired-")
            })
            .unwrap();
        assert_eq!(fs::read(retired.join(SHARED)).unwrap(), b"first");

        let other_profile = tempfile::tempdir().unwrap();
        let other = Guides::open(other_profile.path(), None).unwrap();
        fs::create_dir_all(other_profile.path().join("cache/wecom")).unwrap();
        fs::write(&other.0.root, "keep").unwrap();
        assert_eq!(other.publish(&files, &cancel), Err("guides-install-failed"));
        assert_eq!(fs::read(&other.0.root).unwrap(), b"keep");
        assert_eq!(
            fs::read_dir(other_profile.path().join("cache/wecom"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn custom_shared_guide_must_be_bounded_utf8_text() {
        let profile = tempfile::tempdir().unwrap();
        let custom = tempfile::tempdir().unwrap();
        fs::create_dir_all(custom.path().join("skills/wecomcli-shared")).unwrap();
        for bytes in [Vec::new(), vec![0], vec![0xff], vec![b'a'; 64 * 1024]] {
            fs::write(custom.path().join(SHARED), bytes).unwrap();
            assert!(Guides::open(profile.path(), Some(custom.path())).is_err());
        }
    }

    #[test]
    #[ignore = "requires the separately downloaded pinned upstream fixture"]
    fn real_pinned_archive_matches_size_and_digest() {
        let archive = std::env::var_os("HYDRA_WECOM_GUIDES_FIXTURE").expect("fixture path");
        let files = read_archive(&fs::read(archive).unwrap()).unwrap();
        verify(&files, PIN_BYTES, PIN).unwrap();
        let profile = tempfile::tempdir().unwrap();
        let guides = Guides::open(profile.path(), None).unwrap();
        let (_, cancel) = watch::channel(false);
        guides.publish(&files, &cancel).unwrap();
        assert_eq!(guides.ready(), Some(guides.0.root.clone()));
        let cold = Guides::open(profile.path(), None).unwrap();
        assert_eq!(cold.ready(), Some(guides.0.root.clone()));
        cold.publish(&files, &cancel).unwrap();
        assert_eq!(
            fs::read_dir(profile.path().join("cache/wecom"))
                .unwrap()
                .count(),
            1
        );
        fs::write(guides.0.root.join(SHARED), "changed").unwrap();
        let mutated = Guides::open(profile.path(), None).unwrap();
        assert!(mutated.ready().is_none());
        mutated.publish(&files, &cancel).unwrap();
        assert_eq!(mutated.ready(), Some(guides.0.root.clone()));
        let retained = fs::read_dir(profile.path().join("cache/wecom"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("retired-")
            })
            .unwrap();
        assert_eq!(fs::read(retained.join(SHARED)).unwrap(), b"changed");
    }
}
