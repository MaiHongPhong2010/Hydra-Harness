//! Locked, bounded JSON records in the native Browser profile.
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

pub(super) fn read<T: DeserializeOwned + Default>(directory: &Path, name: &str, max_bytes: u64) -> io::Result<T> {
    let file = match File::open(directory.join(name)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Invalid Browser profile file"));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::other("The Browser profile file is too large"));
    }
    serde_json::from_slice(&bytes).map_err(Into::into)
}

pub(super) fn update<T: DeserializeOwned + Serialize + Default>(
    directory: &Path, name: &str, max_bytes: u64, change: impl FnOnce(&mut T),
) -> io::Result<()> {
    try_update(directory, name, max_bytes, |value| { change(value); Ok(()) })
}

/// Validate and change the current record while holding its writer lock; errors publish nothing.
pub(super) fn try_update<T: DeserializeOwned + Serialize + Default>(
    directory: &Path, name: &str, max_bytes: u64, change: impl FnOnce(&mut T) -> io::Result<()>,
) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let lock = OpenOptions::new().create(true).truncate(false).read(true).write(true)
        .open(directory.join(format!("{name}.lock")))?;
    lock.lock()?;
    let mut value = read(directory, name, max_bytes)?;
    change(&mut value)?;
    let bytes = serde_json::to_vec(&value)?;
    if bytes.len() as u64 >= max_bytes {
        return Err(io::Error::other("The Browser profile file is too large"));
    }
    let temporary = directory.join(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = File::create_new(&temporary)?;
        file.write_all(&bytes)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, directory.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
