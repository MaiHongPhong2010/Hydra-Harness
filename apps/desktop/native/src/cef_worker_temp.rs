//! Owns only the CEF supervisor's randomly named child of the effective TEMP.

#[cfg(windows)]
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use windows::Win32::{
    Foundation::{ERROR_SHARING_VIOLATION, GENERIC_READ, HANDLE},
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, FileIdInfo,
        GetFileInformationByHandleEx, SetFileInformationByHandle,
    },
};

pub(crate) struct WorkerTemp {
    path: PathBuf,
    cleanup_path: PathBuf,
    #[cfg(windows)]
    guard: Option<fs::File>,
}

impl WorkerTemp {
    pub(crate) fn create(base: &Path, nonce: &str) -> io::Result<Self> {
        if !base.is_absolute()
            || nonce.len() != 32
            || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid CEF temporary directory owner",
            ));
        }
        let path = base.join(format!("hct-{nonce}"));
        fs::create_dir(&path)?;
        #[cfg(windows)]
        let guard = Some(open_directory(&path, GENERIC_READ.0)?);
        let cleanup_path = fs::canonicalize(&path)?;
        Ok(Self {
            path,
            cleanup_path,
            #[cfg(windows)]
            guard,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn cleanup_when_idle(
        &mut self,
        mut active: impl FnMut() -> io::Result<u32>,
        deadline: Instant,
    ) -> io::Result<()> {
        while active()? != 0 {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "CEF descendants still own their temporary directory",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
        #[cfg(windows)]
        let result = self.remove_windows(deadline);
        #[cfg(not(windows))]
        let result = fs::symlink_metadata(&self.cleanup_path).and_then(|metadata| {
            if !metadata.is_dir() {
                return Err(io::Error::other("CEF temporary directory owner changed"));
            }
            fs::remove_dir_all(&self.cleanup_path)
        });
        result.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "Cannot remove CEF temporary directory {}: {error}",
                    self.cleanup_path.display()
                ),
            )
        })
    }

    #[cfg(windows)]
    fn remove_windows(&mut self, deadline: Instant) -> io::Result<()> {
        let guard = self
            .guard
            .take()
            .ok_or_else(|| io::Error::other("CEF temporary directory is no longer guarded"))?;
        let expected = directory_id(&guard)?;
        drop(guard);
        let directory = retry_sharing(deadline, || {
            open_directory(&self.cleanup_path, (DELETE | FILE_READ_ATTRIBUTES).0)
        })?;
        if directory_id(&directory)? != expected {
            return Err(io::Error::other("CEF temporary directory owner changed"));
        }
        retry_sharing(deadline, || {
            for entry in fs::read_dir(&self.cleanup_path)? {
                let entry = entry?;
                let attributes = entry.metadata()?.file_attributes();
                if attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
                    fs::remove_file(entry.path())?;
                } else if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                    fs::remove_dir(entry.path())?;
                } else {
                    fs::remove_dir_all(entry.path())?;
                }
            }
            let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
            // Delete the verified directory through the same handle that protected its contents.
            unsafe {
                SetFileInformationByHandle(
                    HANDLE(directory.as_raw_handle()),
                    FileDispositionInfo,
                    (&raw const disposition).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )?;
            }
            Ok(())
        })
    }
}

#[cfg(windows)]
fn open_directory(path: &Path, access: u32) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .access_mode(access)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::Error::other("CEF temporary directory owner changed"));
    }
    Ok(file)
}

#[cfg(windows)]
fn directory_id(directory: &fs::File) -> io::Result<(u64, [u8; 16])> {
    let mut id = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(directory.as_raw_handle()),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )?;
    }
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

#[cfg(windows)]
fn retry_sharing<T>(deadline: Instant, mut run: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match run() {
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => {
                let delay = Duration::from_millis(10)
                    .min(deadline.saturating_duration_since(Instant::now()));
                if delay.is_zero() {
                    return Err(error);
                }
                thread::sleep(delay);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn root() -> PathBuf {
        let root = std::env::current_dir().unwrap().join(format!(
            ".cef-temp-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        root
    }

    #[test]
    fn confines_creation_and_removes_only_after_the_job_is_empty() {
        let base = root();
        let mut scope = WorkerTemp::create(&base, &"a".repeat(32)).unwrap();
        let unrelated = base.join("unrelated.txt");
        fs::write(&unrelated, "keep").unwrap();
        fs::create_dir(scope.path().join("chromium_chrome_url_fetcher_owned")).unwrap();
        fs::write(scope.path().join("owned.tmp"), "temporary").unwrap();
        assert_eq!(
            scope
                .cleanup_when_idle(|| Ok(1), Instant::now())
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(scope.path().join("owned.tmp").is_file());
        let mut samples = [1, 0].into_iter();
        scope
            .cleanup_when_idle(
                || Ok(samples.next().unwrap()),
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap();
        assert!(!scope.path().exists());
        assert_eq!(fs::read_to_string(&unrelated).unwrap(), "keep");
        fs::remove_file(unrelated).unwrap();
        fs::remove_dir(base).unwrap();
    }

    #[test]
    fn rejects_reused_roots_and_preserves_files_when_accounting_fails() {
        let base = root();
        let mut scope = WorkerTemp::create(&base, &"b".repeat(32)).unwrap();
        assert_eq!(
            WorkerTemp::create(&base, &"b".repeat(32))
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(WorkerTemp::create(Path::new("relative"), &"b".repeat(32)).is_err());
        assert!(WorkerTemp::create(&base, "../not-owned").is_err());
        assert!(
            scope
                .cleanup_when_idle(|| Err(io::Error::other("Job query failed")), Instant::now())
                .is_err()
        );
        assert!(scope.path().is_dir());
        scope.cleanup_when_idle(|| Ok(0), Instant::now()).unwrap();
        fs::remove_dir(base).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn refuses_a_replaced_owner_root() {
        let base = root();
        let mut scope = WorkerTemp::create(&base, &"c".repeat(32)).unwrap();
        fs::remove_dir(scope.path()).unwrap();
        fs::write(scope.path(), "replacement").unwrap();
        assert!(scope.cleanup_when_idle(|| Ok(0), Instant::now()).is_err());
        assert_eq!(fs::read_to_string(scope.path()).unwrap(), "replacement");
        fs::remove_file(scope.path()).unwrap();
        fs::remove_dir(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn prevents_root_replacement_and_retries_a_transient_directory_lock() {
        let base = root();
        let mut scope = WorkerTemp::create(&base, &"c".repeat(32)).unwrap();
        let replacement = base.join("replacement");
        fs::create_dir(&replacement).unwrap();
        fs::write(replacement.join("keep.txt"), "unrelated").unwrap();
        assert!(fs::rename(scope.path(), base.join("displaced")).is_err());
        assert!(fs::remove_dir(scope.path()).is_err());
        assert!(fs::rename(&replacement, scope.path()).is_err());
        let lock = open_directory(scope.path(), GENERIC_READ.0).unwrap();
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            drop(lock);
        });
        let cleanup = scope.cleanup_when_idle(|| Ok(0), Instant::now() + Duration::from_secs(1));
        release.join().unwrap();
        cleanup.unwrap();
        assert!(!scope.path().exists());
        assert_eq!(
            fs::read_to_string(replacement.join("keep.txt")).unwrap(),
            "unrelated"
        );
        fs::remove_file(replacement.join("keep.txt")).unwrap();
        fs::remove_dir(replacement).unwrap();
        fs::remove_dir(base).unwrap();
    }
}
