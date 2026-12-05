//! Owns only the CEF supervisor's randomly named child of the effective TEMP.

use std::{
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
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
        let guard = {
            use std::os::windows::fs::OpenOptionsExt;
            let file = fs::OpenOptions::new()
                .read(true)
                .share_mode(0x0000_0003)
                .custom_flags(0x0200_0000 | 0x0020_0000)
                .open(&path)?;
            let metadata = file.metadata()?;
            use std::os::windows::fs::MetadataExt;
            if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other(
                    "CEF temporary directory owner changed during creation",
                ));
            }
            Some(file)
        };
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
        let metadata = fs::symlink_metadata(&self.cleanup_path)?;
        #[cfg(windows)]
        let reparse = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let reparse = metadata.file_type().is_symlink();
        if !metadata.is_dir() || reparse {
            return Err(io::Error::other("CEF temporary directory owner changed"));
        }
        // The noninheritable, no-delete-share handle prevents root replacement until the Job is empty.
        #[cfg(windows)]
        drop(self.guard.take());
        // remove_dir_all does not follow symlinks within this exclusive directory.
        fs::remove_dir_all(&self.cleanup_path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "Cannot remove CEF temporary directory {}: {error}",
                    self.cleanup_path.display()
                ),
            )
        })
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
    fn prevents_an_ordinary_directory_replacement_until_cleanup() {
        let base = root();
        let mut scope = WorkerTemp::create(&base, &"c".repeat(32)).unwrap();
        let replacement = base.join("replacement");
        fs::create_dir(&replacement).unwrap();
        fs::write(replacement.join("keep.txt"), "unrelated").unwrap();
        assert!(fs::rename(scope.path(), base.join("displaced")).is_err());
        assert!(fs::remove_dir(scope.path()).is_err());
        assert!(fs::rename(&replacement, scope.path()).is_err());
        scope.cleanup_when_idle(|| Ok(0), Instant::now()).unwrap();
        assert_eq!(
            fs::read_to_string(replacement.join("keep.txt")).unwrap(),
            "unrelated"
        );
        fs::remove_file(replacement.join("keep.txt")).unwrap();
        fs::remove_dir(replacement).unwrap();
        fs::remove_dir(base).unwrap();
    }
}
