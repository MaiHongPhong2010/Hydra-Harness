//! Bounded reads and serialized atomic replacement of profile documents.

use cap_std::fs::{Dir, OpenOptions};
use std::{
    io::{self, Read, Write},
    time::{Duration, Instant},
};

const MAX_BYTES: u64 = 1024 * 1024;

pub(super) fn read(dir: &Dir, name: &str, private: bool) -> io::Result<String> {
    read_bounded(dir, name, private, MAX_BYTES)
}

/// Read one regular profile document with an explicit maximum encoded byte length.
pub(super) fn read_bounded(
    dir: &Dir,
    name: &str,
    private: bool,
    max_bytes: u64,
) -> io::Result<String> {
    let metadata = match dir.symlink_metadata(name) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(invalid("profile document must be a regular file"));
    }
    let file = dir.open(name)?;
    #[cfg(unix)]
    if private {
        use cap_std::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "credentials require owner-only file permissions",
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut contents = String::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_string(&mut contents)?;
    if contents.len() as u64 > max_bytes {
        return Err(invalid("profile document is too large"));
    }
    if contents.starts_with('\u{feff}') {
        contents.drain(..'\u{feff}'.len_utf8());
    }
    Ok(contents)
}

pub(super) fn lock<'a>(dir: &'a Dir, name: &str, wait: Duration) -> io::Result<FileLock<'a>> {
    let lock = format!("{name}.lock");
    let deadline = Instant::now() + wait;
    let mut pause = Duration::from_millis(10);
    loop {
        match private_file(dir, &lock) {
            Ok(_) => return Ok(FileLock { dir, name: lock }),
            Err(error) if contended(dir, &lock, &error) && Instant::now() < deadline => {
                std::thread::sleep(pause.min(deadline.saturating_duration_since(Instant::now())));
                pause = (pause * 2).min(Duration::from_millis(100));
            }
            Err(error) => return Err(error),
        }
    }
}

fn contended(dir: &Dir, name: &str, error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::AlreadyExists
        || (cfg!(windows)
            && error.kind() == io::ErrorKind::PermissionDenied
            && dir.symlink_metadata(name).is_ok())
}

pub(super) struct FileLock<'a> {
    dir: &'a Dir,
    name: String,
}

impl Drop for FileLock<'_> {
    fn drop(&mut self) {
        let _ = self.dir.remove_file(&self.name);
    }
}

pub(super) fn publish(dir: &Dir, name: &str, contents: &[u8]) -> io::Result<()> {
    publish_bounded(dir, name, contents, MAX_BYTES)
}

/// Atomically replace one profile document within the caller's encoded byte limit.
pub(super) fn publish_bounded(
    dir: &Dir,
    name: &str,
    contents: &[u8],
    max_bytes: u64,
) -> io::Result<()> {
    if contents.len() as u64 > max_bytes {
        return Err(invalid("profile document is too large"));
    }
    let temporary = format!(".{name}.{}.tmp", uuid::Uuid::new_v4());
    let mut file = private_file(dir, &temporary)?;
    let result = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result.and_then(|()| rename(dir, &temporary, name)) {
        let _ = dir.remove_file(&temporary);
        return Err(error);
    }
    #[cfg(unix)]
    dir.open(".")?.sync_all()?;
    Ok(())
}

fn rename(dir: &Dir, source: &str, target: &str) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_millis(300);
    loop {
        match dir.rename(source, dir, target) {
            Err(error)
                if cfg!(windows)
                    && error.kind() == io::ErrorKind::PermissionDenied
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

fn private_file(dir: &Dir, path: &str) -> io::Result<cap_std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    dir.open_with(path, &options)
}

pub(super) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
