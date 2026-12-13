//! Verified native lark-cli acquisition and atomic publication in the private profile.

use cap_std::fs::OpenOptions;
use flate2::read::GzDecoder;
use hydra_desktop_rust::files::WorkspaceFiles;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as SyncMutex},
    time::Duration,
};
use tokio::sync::{watch, Mutex};

const VERSION: &str = "1.0.100";
const MAX_ARCHIVE: usize = 48 * 1024 * 1024;
const MAX_EXPANDED: usize = 128 * 1024 * 1024;
const MAX_MEMBERS: usize = 128;
const MARKER: &str = ".hydra-feishu-install.json";

#[derive(Clone, Copy)]
struct Artifact {
    platform: &'static str,
    archive: &'static str,
    digest: &'static str,
    binary_digest: &'static str,
    executable: &'static str,
}

fn artifact() -> io::Result<Artifact> {
    let (platform, archive, digest) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => (
            "windows-amd64",
            "lark-cli-1.0.100-windows-amd64.zip",
            "93118ca1992b4e5f1a40c14301f6fbde703d5e9160a9113099e409b4bd1c1d8d",
        ),
        ("windows", "aarch64") => (
            "windows-arm64",
            "lark-cli-1.0.100-windows-arm64.zip",
            "69bdaad4925567165086109b2ee02352dc81dc6b90e994095b14638e5cb8709e",
        ),
        ("macos", "x86_64") => (
            "darwin-amd64",
            "lark-cli-1.0.100-darwin-amd64.tar.gz",
            "7f5d442e5da3ae62b03a5b552880b651637b16b2eed91b588afaca6d72a6643a",
        ),
        ("macos", "aarch64") => (
            "darwin-arm64",
            "lark-cli-1.0.100-darwin-arm64.tar.gz",
            "d068a27f608335016a8a7fb1b3cd1fccfb96bda92075a027e2bf1c4c23134e30",
        ),
        ("linux", "x86_64") => (
            "linux-amd64",
            "lark-cli-1.0.100-linux-amd64.tar.gz",
            "cd7363f731c9e5dd2becd909837922cffea8aad229d581a84eb13c6aa0ce6808",
        ),
        ("linux", "aarch64") => (
            "linux-arm64",
            "lark-cli-1.0.100-linux-arm64.tar.gz",
            "166e95ffaec34f82123f50316480250329884c09e71a6f92313047e2c5c3fa5d",
        ),
        ("linux", "riscv64") => (
            "linux-riscv64",
            "lark-cli-1.0.100-linux-riscv64.tar.gz",
            "44ac87c24dab31c840abf0c7fe7cd7ad5b88b5b72b876c5fac866527b0d48022",
        ),
        _ => return Err(invalid()),
    };
    let binary_digest = match platform {
        "darwin-amd64" => "4dc80dbc90fce412574fc0c5a5a9ef3c38fbe58356975f7685742e913b58dc4f",
        "darwin-arm64" => "eb2c76160059bd76ed91946a9d2e7f93f6b6d455df0c7b084bb9d8abf6fb1c78",
        "linux-amd64" => "d9ac68ef91f81548e37481b42d9703376a7f0c89a50f00ef45f2d4307637db49",
        "linux-arm64" => "7c3664886d8098c93cb88306b27185d4d79e28a1c67e5a55727f3d252991e038",
        "linux-riscv64" => "ca7a8ad528fd30a2ebdc50d9ac3adad3d4ab9223e188f3ed60e979cc7851abe2",
        "windows-amd64" => "935f51e02dab23e3266f3fc419f6d140c7c85ae5923712514adb06b7e2548b52",
        "windows-arm64" => "f05334fde8a78b1aca6c14efd343f56b74364ace3f34fa07f025b9fe399e129e",
        _ => return Err(invalid()),
    };
    Ok(Artifact {
        platform,
        archive,
        digest,
        binary_digest,
        executable: if cfg!(windows) {
            "lark-cli.exe"
        } else {
            "lark-cli"
        },
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid native Feishu installation",
    )
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone)]
pub(super) struct Installer(Arc<Inner>);

struct Inner {
    profile: PathBuf,
    root: PathBuf,
    executable: PathBuf,
    artifact: Artifact,
    custom: bool,
    verified: SyncMutex<Option<String>>,
    preparation: Mutex<()>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: String,
    archive: String,
    sha256: String,
    executable_sha256: String,
}

impl Installer {
    /// Select an installed override or a versioned profile cache without downloading.
    pub fn open(profile: &Path, bin_dir: Option<&Path>) -> io::Result<Self> {
        WorkspaceFiles::open(profile.to_owned())?;
        let artifact = artifact()?;
        let root = bin_dir.map(Path::to_owned).unwrap_or_else(|| {
            profile
                .join("cache/feishu")
                .join(format!("{VERSION}-{}", artifact.platform))
        });
        if !root.is_absolute() {
            return Err(invalid());
        }
        let installer = Self(Arc::new(Inner {
            profile: profile.to_owned(),
            executable: root.join(artifact.executable),
            root,
            artifact,
            custom: bin_dir.is_some(),
            verified: SyncMutex::new(None),
            preparation: Mutex::new(()),
        }));
        if installer.0.custom && !installer.ready() {
            return Err(invalid());
        }
        Ok(installer)
    }

    pub fn executable(&self) -> &Path {
        &self.0.executable
    }

    /// Validate the confined executable, checking cached bytes once per file version.
    pub fn ready(&self) -> bool {
        self.readiness().is_ok()
    }

    fn readiness(&self) -> io::Result<()> {
        let files = WorkspaceFiles::open(self.0.root.clone())?;
        if !super::cli_account_config::is_executable(&self.0.executable) {
            return Err(invalid());
        }
        let mut executable = files.open_confined(&self.0.executable)?;
        let metadata = WorkspaceFiles::metadata_from_handle(&executable)?;
        if metadata.bytes == 0 || metadata.bytes > MAX_EXPANDED as u64 {
            return Err(invalid());
        }
        let mut verified = self.0.verified.lock().unwrap();
        if verified.as_deref() == Some(&metadata.version) {
            return Ok(());
        }
        if self.0.custom {
            files.open_confined(&self.0.executable)?;
        } else {
            let marker = files
                .snapshot(&self.0.root.join(MARKER), 2048)?
                .ok_or_else(invalid)?;
            let receipt: Receipt = serde_json::from_slice(&marker.bytes).map_err(|_| invalid())?;
            if receipt.version != VERSION
                || receipt.archive != self.0.artifact.archive
                || receipt.sha256 != self.0.artifact.digest
                || receipt.executable_sha256.len() != 64
            {
                return Err(invalid());
            }
            let mut hash = Sha256::new();
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = executable.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hash.update(&buffer[..read]);
            }
            if receipt.executable_sha256 != self.0.artifact.binary_digest
                || hex(hash.finalize()) != self.0.artifact.binary_digest
            {
                return Err(invalid());
            }
        }
        *verified = Some(metadata.version);
        Ok(())
    }

    /// Serialize preparation and stop a cancelled wait without disturbing its current owner.
    pub async fn ensure(&self, cancel: &mut watch::Receiver<bool>) -> Result<(), &'static str> {
        if *cancel.borrow() || cancel.has_changed().is_err() {
            return Err("cancelled");
        }
        let _preparation = tokio::select! {
            lock = self.0.preparation.lock() => lock,
            _ = cancel.changed() => return Err("cancelled"),
        };
        if *cancel.borrow() {
            return Err("cancelled");
        }
        if self.ready() {
            return Ok(());
        }
        if self.0.custom {
            return Err("cli-unavailable");
        }
        let artifact = self.0.artifact;
        let bytes = download(artifact, cancel).await?;
        let files = tokio::task::spawn_blocking(move || unpack(&bytes, artifact))
            .await
            .map_err(|_| "cli-invalid")?
            .map_err(|_| "cli-invalid")?;
        if *cancel.borrow() {
            return Err("cancelled");
        }
        let installer = self.clone();
        let signal = cancel.clone();
        tokio::task::spawn_blocking(move || installer.publish(&files, &signal))
            .await
            .map_err(|_| "cli-install-failed")??;
        if self.ready() {
            Ok(())
        } else {
            Err("cli-install-failed")
        }
    }

    fn publish(
        &self,
        files: &BTreeMap<String, Vec<u8>>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), &'static str> {
        let workspace =
            WorkspaceFiles::open(self.0.profile.clone()).map_err(|_| "cli-install-failed")?;
        for relative in ["cache", "cache/feishu"] {
            workspace
                .open_private_directory(&self.0.profile.join(relative), true)
                .map_err(|_| "cli-install-failed")?;
        }
        let parent_path = self.0.profile.join("cache/feishu");
        let parent = workspace
            .open_private_directory(&parent_path, false)
            .map_err(|_| "cli-install-failed")?;
        let name = format!("stage-{}", uuid::Uuid::new_v4());
        let staged = parent_path.join(&name);
        super::process::create_private_directory(&staged).map_err(|_| "cli-install-failed")?;
        let result = (|| {
            let output = WorkspaceFiles::open(staged.clone()).map_err(|_| "cli-install-failed")?;
            let directory = output
                .open_private_directory(&staged, false)
                .map_err(|_| "cli-install-failed")?;
            for (name, bytes) in files {
                if *cancel.borrow() {
                    return Err("cancelled");
                }
                let mut options = OpenOptions::new();
                options.create_new(true).write(true);
                #[cfg(unix)]
                {
                    use cap_std::fs::OpenOptionsExt;
                    options.mode(if name == self.0.artifact.executable {
                        0o700
                    } else {
                        0o600
                    });
                }
                let mut file = directory
                    .open_with(name, &options)
                    .map_err(|_| "cli-install-failed")?;
                file.write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .map_err(|_| "cli-install-failed")?;
            }
            let binary = files.get(self.0.artifact.executable).ok_or("cli-invalid")?;
            let receipt = Receipt {
                version: VERSION.into(),
                archive: self.0.artifact.archive.into(),
                sha256: self.0.artifact.digest.into(),
                executable_sha256: hex(Sha256::digest(binary)),
            };
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut marker = directory
                .open_with(MARKER, &options)
                .map_err(|_| "cli-install-failed")?;
            marker
                .write_all(&serde_json::to_vec(&receipt).map_err(|_| "cli-install-failed")?)
                .and_then(|()| marker.sync_all())
                .map_err(|_| "cli-install-failed")?;
            drop(marker);
            if *cancel.borrow() {
                return Err("cancelled");
            }
            let installed = self.0.root.file_name().ok_or("cli-install-failed")?;
            let retired = match parent.symlink_metadata(installed) {
                Ok(metadata) => {
                    if self.ready() {
                        return Ok(());
                    }
                    if !metadata.is_dir() || metadata.file_type().is_symlink() {
                        return Err("cli-install-failed");
                    }
                    workspace
                        .open_private_directory(&self.0.root, false)
                        .map_err(|_| "cli-install-failed")?;
                    let retired = format!("retired-{}", uuid::Uuid::new_v4());
                    parent
                        .rename(installed, &parent, &retired)
                        .map_err(|_| "cli-install-failed")?;
                    Some(retired)
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(_) => return Err("cli-install-failed"),
            };
            match parent.rename(&name, &parent, installed) {
                Ok(()) => Ok(()),
                Err(_) => {
                    if let Some(retired) = retired {
                        if parent
                            .symlink_metadata(installed)
                            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                        {
                            let _ = parent.rename(&retired, &parent, installed);
                        }
                    }
                    Err("cli-install-failed")
                }
            }
        })();
        // This stage is a private UUID directory created by this invocation beneath the checked cache parent.
        if staged.exists() {
            let _ = workspace.delete(&staged);
        }
        result
    }
}

fn safe_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.domain(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

async fn download(
    artifact: Artifact,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Vec<u8>, &'static str> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 4 && safe_url(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| "cli-download-failed")?;
    let fetch = async {
        let url = format!(
            "https://github.com/larksuite/cli/releases/download/v{VERSION}/{}",
            artifact.archive
        );
        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(|_| "cli-download-failed")?;
        if !response.status().is_success()
            || !safe_url(response.url())
            || response
                .content_length()
                .is_some_and(|length| length > MAX_ARCHIVE as u64)
        {
            return Err("cli-download-failed");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "cli-download-failed")? {
            if bytes
                .len()
                .checked_add(chunk.len())
                .is_none_or(|length| length > MAX_ARCHIVE)
            {
                return Err("cli-invalid");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    };
    tokio::select! { result = fetch => result, _ = cancel.changed() => Err("cancelled") }
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && path.split('/').all(|component| {
            !component.is_empty()
                && !matches!(component, "." | "..")
                && !component.ends_with(['.', ' '])
                && component
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
}

fn retained(path: &str, artifact: Artifact) -> bool {
    path == artifact.executable
        || matches!(path, "LICENSE" | "LICENSE.txt" | "LICENSE-MIT" | "NOTICE")
}

fn unpack(bytes: &[u8], artifact: Artifact) -> io::Result<BTreeMap<String, Vec<u8>>> {
    if bytes.len() > MAX_ARCHIVE || hex(Sha256::digest(bytes)) != artifact.digest {
        return Err(invalid());
    }
    let files = if artifact.archive.ends_with(".zip") {
        read_zip(bytes, artifact)
    } else {
        read_tar(bytes, artifact)
    }?;
    if !files.contains_key("LICENSE")
        || files
            .get(artifact.executable)
            .is_none_or(|binary| hex(Sha256::digest(binary)) != artifact.binary_digest)
    {
        return Err(invalid());
    }
    Ok(files)
}

fn add_file<R: Read>(
    files: &mut BTreeMap<String, Vec<u8>>,
    path: &str,
    size: u64,
    reader: &mut R,
) -> io::Result<()> {
    let size = usize::try_from(size).map_err(|_| invalid())?;
    if size == 0
        || size > MAX_EXPANDED
        || files
            .values()
            .map(Vec::len)
            .sum::<usize>()
            .saturating_add(size)
            > MAX_EXPANDED
    {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(size);
    reader.take(size as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() != size {
        return Err(invalid());
    }
    files.insert(path.to_owned(), bytes);
    Ok(())
}

fn read_zip(bytes: &[u8], artifact: Artifact) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    if archive.len() > MAX_MEMBERS {
        return Err(invalid());
    }
    let mut files = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|_| invalid())?;
        let name = entry
            .name()
            .map_err(|_| invalid())?
            .trim_end_matches('/')
            .to_owned();
        if !safe_path(&name)
            || !names.insert(name.to_ascii_lowercase())
            || entry.encrypted()
            || entry.is_symlink()
        {
            return Err(invalid());
        }
        total = total
            .checked_add(entry.size())
            .filter(|size| *size <= MAX_EXPANDED as u64)
            .ok_or_else(invalid)?;
        if entry.is_dir() {
            continue;
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 != 0 && mode & 0o170000 != 0o100000)
        {
            return Err(invalid());
        }
        if retained(&name, artifact) {
            let size = entry.size();
            add_file(&mut files, &name, size, &mut entry)?;
        }
    }
    if !files.contains_key(artifact.executable) {
        return Err(invalid());
    }
    Ok(files)
}

fn read_tar(bytes: &[u8], artifact: Artifact) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut expanded = Vec::new();
    GzDecoder::new(bytes)
        .take(MAX_EXPANDED as u64 + 1)
        .read_to_end(&mut expanded)?;
    if expanded.len() > MAX_EXPANDED {
        return Err(invalid());
    }
    let mut archive = tar::Archive::new(Cursor::new(expanded));
    let mut files = BTreeMap::new();
    let mut names = BTreeSet::new();
    for (index, entry) in archive.entries()?.enumerate() {
        if index >= MAX_MEMBERS {
            return Err(invalid());
        }
        let mut entry = entry?;
        let path = entry.path_bytes();
        let name = std::str::from_utf8(&path)
            .map_err(|_| invalid())?
            .trim_end_matches('/')
            .to_owned();
        if !safe_path(&name) || !names.insert(name.to_ascii_lowercase()) {
            return Err(invalid());
        }
        if entry.header().entry_type().is_dir() {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            return Err(invalid());
        }
        if retained(&name, artifact) {
            let size = entry.size();
            add_file(&mut files, &name, size, &mut entry)?;
        }
    }
    if !files.contains_key(artifact.executable) {
        return Err(invalid());
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zipped(names: &[&str]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in names {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"fixture bytes").unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn archives_reject_ambiguous_names_missing_executables_and_unpinned_bytes() {
        let artifact = artifact().unwrap();
        for names in [
            vec![artifact.executable, "../LICENSE"],
            vec![artifact.executable, "LICENSE", "license"],
            vec!["README.md", "LICENSE"],
        ] {
            assert!(read_zip(&zipped(&names), artifact).is_err());
        }
        assert!(unpack(&zipped(&[artifact.executable, "LICENSE"]), artifact).is_err());
        let output = read_zip(
            &zipped(&[artifact.executable, "LICENSE", "README.md"]),
            artifact,
        )
        .unwrap();
        assert_eq!(output.len(), 2);
    }

    #[tokio::test]
    async fn cancelled_waiter_keeps_the_active_preparation_owner() {
        let profile = tempfile::tempdir().unwrap();
        let installer = Installer::open(profile.path(), None).unwrap();
        let owner = installer.0.preparation.lock().await;
        let (sender, mut signal) = watch::channel(false);
        let waiting = installer.clone();
        let task = tokio::spawn(async move { waiting.ensure(&mut signal).await });
        tokio::task::yield_now().await;
        sender.send_replace(true);
        assert_eq!(task.await.unwrap(), Err("cancelled"));
        assert!(installer.0.preparation.try_lock().is_err());
        drop(owner);
        assert!(!profile.path().join("cache").exists());
    }

    #[test]
    fn archive_paths_and_redirect_hosts_are_explicit() {
        for path in ["lark-cli", "lark-cli.exe", "LICENSE", "folder/file"] {
            assert!(safe_path(path));
        }
        for path in [
            "../lark-cli",
            "/lark-cli",
            "folder//file",
            "C:/lark-cli.exe",
            "folder\\file",
            "file. ",
        ] {
            assert!(!safe_path(path));
        }
        for url in [
            "https://github.com/x",
            "https://release-assets.githubusercontent.com/x?signature=x",
        ] {
            assert!(safe_url(&Url::parse(url).unwrap()));
        }
        for url in [
            "http://github.com/x",
            "https://github.com.evil.test/x",
            "https://user@github.com/x",
            "https://github.com:8443/x",
        ] {
            assert!(!safe_url(&Url::parse(url).unwrap()));
        }
    }

    #[tokio::test]
    async fn overrides_are_confined_and_cancellation_precedes_download() {
        let profile = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        assert!(Installer::open(profile.path(), Some(bin.path())).is_err());
        let executable = bin.path().join(artifact().unwrap().executable);
        std::fs::write(&executable, b"fixture native executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let custom = Installer::open(profile.path(), Some(bin.path())).unwrap();
        assert!(custom.ready());
        let (sender, mut cancel) = watch::channel(true);
        assert_eq!(custom.ensure(&mut cancel).await, Err("cancelled"));
        drop(sender);
        assert!(!profile.path().join("cache").exists());
    }

    #[test]
    #[ignore = "requires a separately downloaded pinned native archive"]
    fn real_pinned_archive_is_published_without_execution_and_repairs_corruption() {
        let fixture =
            std::env::var_os("HYDRA_FEISHU_ARCHIVE_FIXTURE").expect("native fixture path");
        let artifact = artifact().unwrap();
        let bytes = std::fs::read(fixture).unwrap();
        let files = unpack(&bytes, artifact).unwrap();
        let profile = tempfile::tempdir().unwrap();
        let installer = Installer::open(profile.path(), None).unwrap();
        let (_sender, cancel) = watch::channel(false);
        installer.publish(&files, &cancel).unwrap();
        assert!(installer.ready());
        let cold = Installer::open(profile.path(), None).unwrap();
        assert!(cold.ready());
        std::fs::write(cold.executable(), b"corrupt fixture bytes").unwrap();
        assert!(!cold.ready());
        cold.publish(&files, &cancel).unwrap();
        assert!(cold.ready());
        let parent = profile.path().join("cache/feishu");
        assert_eq!(
            std::fs::read_dir(parent)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("retired-"))
                .count(),
            1
        );
    }
}
