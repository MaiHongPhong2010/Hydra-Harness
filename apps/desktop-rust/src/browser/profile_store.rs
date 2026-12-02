//! Bounded reads and locked, atomic writes for the browser's local records.
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use cap_tempfile::TempFile;
use serde::Serialize;
use std::{
    fs::DirBuilder,
    io::{self, Read},
    os::unix::fs::DirBuilderExt,
    path::Path,
};

const MAX_BYTES: u64 = 16 * 1024 * 1024;
pub(super) const ELECTRON_RECORDS: &str = "browser-management.json";

pub(super) fn open(directory: &Path) -> io::Result<Option<Dir>> {
    match Dir::open_ambient_dir(directory, ambient_authority()) {
        Ok(directory) => Ok(Some(directory)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn read_bounded(directory: &Dir, name: &str) -> io::Result<Option<Vec<u8>>> {
    let mut options = OpenOptions::new();
    options.read(true).nonblock(true).follow(FollowSymlinks::No);
    let file = match directory.open_with(name, &options) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("invalid browser profile file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other("browser profile file is too large"));
    }
    Ok(Some(bytes))
}

pub(super) fn update<T: Serialize>(
    directory: &Path,
    name: &str,
    lock_name: &str,
    edit: impl FnOnce(&Dir) -> io::Result<T>,
) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let directory = Dir::open_ambient_dir(directory, ambient_authority())?;
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create(true)
        .nonblock(true)
        .follow(FollowSymlinks::No);
    let lock = directory.open_with(lock_name, &options)?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other("invalid browser profile lock"));
    }
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)?;
    let state = edit(&directory)?;
    let mut temporary = TempFile::new(&directory)?;
    serde_json::to_writer(&mut temporary, &state)?;
    if temporary.as_file().metadata()?.len() > MAX_BYTES {
        return Err(io::Error::other("browser profile file is too large"));
    }
    temporary.as_file().sync_all()?;
    temporary.replace(name)
}

pub(super) fn timestamp() -> String {
    gtk::glib::DateTime::now_utc()
        .and_then(|time| time.format("%Y-%m-%dT%H:%M:%S.%fZ"))
        .map_or_else(
            |_| "1970-01-01T00:00:00.000000Z".into(),
            |time| time.to_string(),
        )
}
