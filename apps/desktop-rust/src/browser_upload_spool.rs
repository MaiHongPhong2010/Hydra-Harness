//! WSL upload snapshots remain readable until all Desktop Browser views close.
use std::{
    cell::RefCell, fs::{self, File, OpenOptions}, io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{fs::{MetadataExt, OpenOptionsExt}, io::{AsHandle, AsRawHandle, OwnedHandle}, ffi::{OsStrExt, OsStringExt}},
    path::{Component, Path, PathBuf, Prefix}, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU64, Ordering}, mpsc::{self, SyncSender}},
    thread::{self, JoinHandle}, time::Duration,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1}, Cryptography::{BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALGORITHM, BCryptOpenAlgorithmProvider, BCryptCreateHash, BCryptHashData, BCryptFinishHash, BCryptDestroyHash, BCryptCloseAlgorithmProvider}, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SetFileSecurityW},
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ, GetFinalPathNameByHandleW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
    System::{IO::CancelSynchronousIo, Threading::{GetCurrentThreadId, TerminateProcess}},
    UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP},
};

// A run never evicts a file Chromium may still read through a retained File/Blob.
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
const MAX_FILES: usize = 32;
const COPY_TIMEOUT: Duration = Duration::from_secs(30);
const OWNER: &str = "Hydra Windows upload spool 1\n";

#[derive(Default)]
struct Quota { bytes: u64, files: usize }
struct Run { directory: PathBuf, owner: Option<File>, quota: Mutex<Quota> }
struct Reservation { run: Arc<Run>, bytes: AtomicU64, orphaned: AtomicBool }
impl Reservation {
    fn account(&self, bytes: u64) -> io::Result<()> {
        if bytes > MAX_FILE { return Err(io::Error::other("Upload snapshot exceeds its byte limit")); }
        let mut quota = self.run.quota.lock().map_err(|_| io::Error::other("Upload snapshot quota is unavailable"))?;
        let total = quota.bytes.checked_sub(self.bytes.load(Ordering::Acquire)).and_then(|total| total.checked_add(bytes))
            .filter(|total| *total <= MAX_TOTAL).ok_or_else(|| io::Error::other("Upload snapshots exceed their byte limit"))?;
        quota.bytes = total;
        self.bytes.store(bytes, Ordering::Release);
        Ok(())
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if self.orphaned.load(Ordering::Acquire) { return; }
        if let Ok(mut quota) = self.run.quota.lock() { quota.bytes -= self.bytes.load(Ordering::Acquire); quota.files -= 1; }
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        drop(self.owner.take());
        if let Err(error) = remove_run(&self.directory) {
            eprintln!("hydra desktop: upload snapshot cleanup deferred ({:?})", error.kind());
        }
    }
}

pub(super) struct Snapshot {
    // Close the pin before deleting its pathname.
    pin: Option<File>, directory: PathBuf, path: PathBuf, _reservation: Arc<Reservation>,
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        drop(self.pin.take());
        let removed = fs::remove_file(&self.path).is_ok_and(|_| fs::remove_dir(&self.directory).is_ok());
        if !removed { self._reservation.orphaned.store(true, Ordering::Release); }
    }
}
#[cfg(test)]
impl Snapshot { pub(super) fn path(&self) -> &Path { &self.path } }

#[derive(Default)]
pub(super) struct Cancellation { cancelled: AtomicBool, thread: Mutex<Option<OwnedHandle>>, process: Mutex<Option<OwnedHandle>> }
impl Cancellation {
    pub(super) fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Acquire) { return Err(io::Error::other("Upload preparation was cancelled")); }
        Ok(())
    }
    pub(super) fn watch_process(&self, process: Option<OwnedHandle>) -> io::Result<()> {
        *self.process.lock().map_err(|_| io::Error::other("Upload process ownership is unavailable"))? = process;
        if self.cancelled.load(Ordering::Acquire) { self.cancel(); }
        Ok(())
    }
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(process) = self.process.lock() {
            if let Some(process) = &*process { unsafe { TerminateProcess(process.as_raw_handle(), 1); } }
        }
        if let Ok(thread) = self.thread.lock() {
            if let Some(thread) = &*thread {
                // A source driver may finish later; its unpublished reservation remains owned.
                unsafe { CancelSynchronousIo(thread.as_raw_handle()); }
            }
        }
    }
}
struct Job { cancel: Arc<Cancellation>, worker: JoinHandle<()>, timer: Option<JoinHandle<()>> }
#[derive(Default)]
struct State { closed: bool, run: Option<Arc<Run>>, files: Vec<Snapshot>, jobs: Vec<Job> }
thread_local! { static STATE: RefCell<State> = RefCell::default(); }

fn private_directory(path: &Path) -> io::Result<()> {
    let descriptor = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)\0".encode_utf16().collect::<Vec<_>>();
    let mut security = std::ptr::null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(descriptor.as_ptr(), SDDL_REVISION_1, &mut security, std::ptr::null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let name = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let applied = unsafe { SetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, security) };
    let result = if applied == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
    unsafe { LocalFree(security); }
    result
}

fn regular(path: &Path, directory: bool) -> io::Result<fs::Metadata> {
    let metadata = path.symlink_metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || metadata.is_dir() != directory || !directory && !metadata.is_file() {
        return Err(io::Error::other("Unexpected upload snapshot entry"));
    }
    Ok(metadata)
}
fn entry_name(path: &Path, prefix: &str) -> bool {
    path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix(prefix))
        .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok())
}
fn entries(directory: &Path) -> io::Result<Vec<(PathBuf, PathBuf, u64)>> {
    regular(directory, true)?;
    let mut result = Vec::new();
    for entry in fs::read_dir(directory)?.take(MAX_FILES + 2) {
        let entry = entry?.path();
        if entry.file_name().is_some_and(|name| name == ".owner") { regular(&entry, false)?; continue; }
        if !entry_name(&entry, "file-") { return Err(io::Error::other("Unexpected upload snapshot directory")); }
        regular(&entry, true)?;
        let children = fs::read_dir(&entry)?.take(2).collect::<io::Result<Vec<_>>>()?;
        if children.len() > 1 { return Err(io::Error::other("Unexpected upload snapshot contents")); }
        if let Some(file) = children.first() {
            let path = file.path();
            let size = regular(&path, false)?.len();
            if size > MAX_FILE { return Err(io::Error::other("Upload snapshot exceeds its byte limit")); }
            result.push((entry, path, size));
        } else { result.push((entry, PathBuf::new(), 0)); }
    }
    if result.len() > MAX_FILES { return Err(io::Error::other("Too many upload snapshots")); }
    Ok(result)
}
fn remove_run(directory: &Path) -> io::Result<()> {
    let files = entries(directory)?;
    for (entry, path, _) in files {
        if !path.as_os_str().is_empty() { fs::remove_file(path)?; }
        fs::remove_dir(entry)?;
    }
    fs::remove_file(directory.join(".owner"))?;
    fs::remove_dir(directory)
}
fn create_run(profile: &Path) -> io::Result<Arc<Run>> {
    fs::create_dir_all(profile)?;
    let profile = profile.canonicalize()?;
    if !matches!(profile.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) {
        return Err(io::Error::other("Upload snapshots require local Windows storage"));
    }
    let parent = profile.join("upload-spool");
    fs::create_dir_all(&parent)?;
    regular(&parent, true)?;
    private_directory(&parent)?;
    let mut quota = Quota::default();
    let runs = fs::read_dir(&parent)?.take(129).collect::<io::Result<Vec<_>>>()?;
    if runs.len() > 128 { return Err(io::Error::other("Too many abandoned upload runs")); }
    for run in runs {
        let run = run.path();
        if !entry_name(&run, "run-") { return Err(io::Error::other("Unexpected upload spool directory")); }
        regular(&run, true)?;
        if !run.join(".owner").try_exists()? {
            if fs::read_dir(&run)?.next().is_none() { fs::remove_dir(&run)?; continue; }
            return Err(io::Error::other("The abandoned upload run has no owner marker"));
        }
        regular(&run.join(".owner"), false)?;
        let owner = OpenOptions::new().read(true).write(true).share_mode(0).open(run.join(".owner"));
        if let Ok(mut owner) = owner {
            let mut marker = String::new();
            Read::by_ref(&mut owner).take(128).read_to_string(&mut marker)?;
            if marker != OWNER { return Err(io::Error::other("Unknown upload spool owner")); }
            drop(owner);
            if remove_run(&run).is_ok() { continue; }
        }
        for (_, _, size) in entries(&run)? { quota.bytes += size; quota.files += 1; }
        if quota.bytes > MAX_TOTAL || quota.files > MAX_FILES { return Err(io::Error::other("Abandoned upload snapshots require cleanup")); }
    }
    let directory = parent.join(format!("run-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&directory)?;
    let created = (|| {
        private_directory(&directory)?;
        let mut owner = OpenOptions::new().read(true).write(true).create_new(true).share_mode(0).open(directory.join(".owner"))?;
        owner.write_all(OWNER.as_bytes())?;
        Ok(Arc::new(Run { directory: directory.clone(), owner: Some(owner), quota: Mutex::new(quota) }))
    })();
    if created.is_err() { let _ = fs::remove_file(directory.join(".owner")); let _ = fs::remove_dir(directory); }
    created
}
fn reserve(run: &Arc<Run>, bytes: u64) -> io::Result<Arc<Reservation>> {
    let mut quota = run.quota.lock().map_err(|_| io::Error::other("Upload snapshot accounting is unavailable"))?;
    if bytes > MAX_FILE || quota.bytes + bytes > MAX_TOTAL || quota.files >= MAX_FILES {
        return Err(io::Error::other("Upload snapshot limit reached; close Desktop before selecting more files"));
    }
    quota.bytes += bytes; quota.files += 1;
    Ok(Arc::new(Reservation { run: Arc::clone(run), bytes: AtomicU64::new(bytes), orphaned: AtomicBool::new(false) }))
}
struct Hash { algorithm: BCRYPT_ALG_HANDLE, hash: BCRYPT_HASH_HANDLE }
impl Drop for Hash {
    fn drop(&mut self) { unsafe { BCryptDestroyHash(self.hash); BCryptCloseAlgorithmProvider(self.algorithm, 0); } }
}
impl Hash {
    fn new() -> io::Result<Self> {
        let mut algorithm = std::ptr::null_mut();
        if unsafe { BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_SHA256_ALGORITHM, std::ptr::null(), 0) } < 0 {
            return Err(io::Error::other("Windows upload hashing is unavailable"));
        }
        let mut hash = std::ptr::null_mut();
        if unsafe { BCryptCreateHash(algorithm, &mut hash, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0) } < 0 {
            unsafe { BCryptCloseAlgorithmProvider(algorithm, 0); }
            return Err(io::Error::other("Windows upload hashing is unavailable"));
        }
        Ok(Self { algorithm, hash })
    }
    fn update(&self, bytes: &[u8]) -> io::Result<()> {
        if unsafe { BCryptHashData(self.hash, bytes.as_ptr(), bytes.len() as u32, 0) } < 0 {
            return Err(io::Error::other("Windows upload hashing failed"));
        }
        Ok(())
    }
    fn finish(self) -> io::Result<[u8; 32]> {
        let mut digest = [0; 32];
        if unsafe { BCryptFinishHash(self.hash, digest.as_mut_ptr(), digest.len() as u32, 0) } < 0 {
            return Err(io::Error::other("Windows upload hashing failed"));
        }
        Ok(digest)
    }
}
fn copy_bytes(source: &mut impl Read, target: &mut impl Write, bytes: u64, cancelled: &AtomicBool) -> io::Result<[u8; 32]> {
    let mut copied = 0;
    let hash = Hash::new()?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancelled.load(Ordering::Acquire) { return Err(io::Error::other("Upload snapshot cancelled")); }
        let count = source.read(&mut buffer)?;
        if cancelled.load(Ordering::Acquire) { return Err(io::Error::other("Upload snapshot cancelled")); }
        if count == 0 { break; }
        copied += count as u64;
        if copied > bytes { return Err(io::Error::other("The approved upload file changed while copying")); }
        target.write_all(&buffer[..count])?;
        hash.update(&buffer[..count])?;
    }
    if copied != bytes { return Err(io::Error::other("The approved upload file changed while copying")); }
    hash.finish()
}
fn identity(file: &File) -> io::Result<(u32, u32, u32)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 { return Err(io::Error::last_os_error()); }
    Ok((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}
fn stamp(file: &File) -> io::Result<((u32, u32, u32), u64, u64, u64)> {
    let metadata = file.metadata()?;
    if !metadata.is_file() { return Err(io::Error::other("Upload requires a regular file")); }
    Ok((identity(file)?, metadata.len(), metadata.creation_time(), metadata.last_write_time()))
}
fn final_path(file: &File) -> io::Result<PathBuf> {
    let mut wide = vec![0u16; 32_768];
    let count = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), wide.as_mut_ptr(), wide.len() as u32, 0) } as usize;
    if count == 0 || count >= wide.len() { return Err(io::Error::other("The native upload snapshot path is unavailable")); }
    Ok(std::ffi::OsString::from_wide(&wide[..count]).into())
}

fn capture(mut source: File, name: String, reservation: Arc<Reservation>, cancellation: &Cancellation) -> io::Result<Snapshot> {
    let before = stamp(&source)?;
    if before.1 != reservation.bytes.load(Ordering::Acquire) { return Err(io::Error::other("The approved upload file changed before copying")); }
    let directory = reservation.run.directory.join(format!("file-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&directory)?;
    let path = directory.join(name);
    let result = (|| {
        let mut output = OpenOptions::new().write(true).create_new(true).share_mode(0).open(&path)?;
        let native_identity = identity(&output)?;
        let expected_hash = copy_bytes(&mut source, &mut output, before.1, &cancellation.cancelled)?;
        output.sync_all()?;
        if before != stamp(&source)? || cancellation.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::other("The approved upload file changed or copying was cancelled"));
        }
        drop(output);
        let mut pin = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&path)?;
        if pin.metadata()?.len() != before.1 || identity(&pin)? != native_identity || final_path(&pin)? != path {
            return Err(io::Error::other("The native upload snapshot identity changed"));
        }
        let verified = copy_bytes(&mut pin, &mut io::sink(), before.1, &cancellation.cancelled)?;
        if verified != expected_hash { return Err(io::Error::other("The native upload snapshot bytes changed")); }
        pin.seek(SeekFrom::Start(0))?;
        Ok(Snapshot { pin: Some(pin), directory: directory.clone(), path: path.clone(), _reservation: Arc::clone(&reservation) })
    })();
    if result.is_err() {
        let removed = (fs::remove_file(&path).is_ok() || !path.try_exists().unwrap_or(true)) && fs::remove_dir(&directory).is_ok();
        if !removed { reservation.orphaned.store(true, Ordering::Release); }
    }
    result
}
fn reap(state: &mut State) {
    let mut pending = Vec::new();
    for job in std::mem::take(&mut state.jobs) {
        if job.worker.is_finished() && job.timer.as_ref().is_none_or(JoinHandle::is_finished) {
            let _ = job.worker.join(); if let Some(timer) = job.timer { let _ = timer.join(); }
        } else { pending.push(job); }
    }
    state.jobs = pending;
}

pub(super) fn start(profile: &Path, source: impl FnOnce(&Cancellation) -> io::Result<File> + Send + 'static, name: &str, send: SyncSender<Result<Snapshot, String>>) -> Result<Arc<Cancellation>, String> {
    crate::files::validate_name(name).map_err(|_| "The upload filename cannot be represented on Windows")?;
    let reservation = STATE.with_borrow_mut(|state| -> io::Result<_> {
        reap(state);
        if state.closed { return Err(io::Error::other("The Browser is closing")); }
        if state.run.is_none() { state.run = Some(create_run(profile)?); }
        reserve(state.run.as_ref().unwrap(), 0)
    }).map_err(|error| error.to_string())?;
    let cancellation = Arc::new(Cancellation::default());
    let cancel = Arc::clone(&cancellation);
    let name = name.to_owned();
    let (done, finished) = mpsc::sync_channel(1);
    let ui_thread = unsafe { GetCurrentThreadId() };
    let output = send.clone();
    let worker = thread::Builder::new().name("hydra-upload-copy".into()).spawn(move || {
        let result = (|| {
            cancel.check()?;
            let source = source(&cancel)?;
            cancel.check()?;
            reservation.account(source.metadata()?.len())?;
            capture(source, name, reservation, &cancel)
        })().map_err(|error: io::Error| error.to_string());
        let _ = done.try_send(());
        let _ = output.try_send(result);
        unsafe { PostThreadMessageW(ui_thread, WM_APP, 0, 0); }
    }).map_err(|error| error.to_string())?;
    let thread = worker.as_handle().try_clone_to_owned();
    if let Err(error) = thread {
        cancellation.cancel();
        STATE.with_borrow_mut(|state| state.jobs.push(Job { cancel: Arc::clone(&cancellation), worker, timer: None }));
        return Err(error.to_string());
    }
    *cancellation.thread.lock().map_err(|_| "Upload cancellation is unavailable")? = Some(thread.unwrap());
    if cancellation.cancelled.load(Ordering::Acquire) { cancellation.cancel(); }
    let cancel = Arc::clone(&cancellation);
    let timer = thread::Builder::new().name("hydra-upload-deadline".into()).spawn(move || {
        if finished.recv_timeout(COPY_TIMEOUT) == Err(mpsc::RecvTimeoutError::Timeout) {
            cancel.cancel(); let _ = send.try_send(Err("Upload snapshot timed out".into()));
            unsafe { PostThreadMessageW(ui_thread, WM_APP, 0, 0); }
        }
    });
    let error = timer.as_ref().err().map(ToString::to_string);
    if error.is_some() { cancellation.cancel(); }
    STATE.with_borrow_mut(|state| state.jobs.push(Job { cancel: Arc::clone(&cancellation), worker, timer: timer.ok() }));
    if let Some(error) = error { return Err(error); }
    Ok(cancellation)
}
pub(super) fn retain(snapshot: Snapshot) -> Result<PathBuf, String> {
    STATE.with_borrow_mut(|state| {
        if state.closed { return Err("The Browser is closing".into()); }
        let path = snapshot.path.clone();
        state.files.push(snapshot);
        Ok(path)
    })
}
pub(super) fn shutdown() {
    STATE.with_borrow_mut(|state| {
        state.closed = true;
        for job in &state.jobs { job.cancel.cancel(); }
        state.files.clear();
        reap(state);
        if !state.jobs.is_empty() { eprintln!("hydra desktop: upload source I/O is still finishing; abandoned snapshot cleanup will retry at startup"); }
        state.run.take();
    });
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn directory() -> PathBuf {
        let root = std::env::temp_dir().join(format!("hydra-upload-spool-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap(); root
    }
    fn source(root: &Path, bytes: &[u8]) -> File {
        fs::write(root.join("source.txt"), bytes).unwrap();
        File::open(root.join("source.txt")).unwrap()
    }
    #[test]
    fn copied_bytes_have_the_platform_sha256_and_exact_size() {
        let mut output = Vec::new();
        let digest = copy_bytes(&mut Cursor::new(b"abc"), &mut output, 3, &AtomicBool::new(false)).unwrap();
        assert_eq!(output, b"abc");
        assert_eq!(digest, [0xba,0x78,0x16,0xbf,0x8f,0x01,0xcf,0xea,0x41,0x41,0x40,0xde,0x5d,0xae,0x22,0x23,0xb0,0x03,0x61,0xa3,0x96,0x17,0x7a,0x9c,0xb4,0x10,0xff,0x61,0xf2,0x00,0x15,0xad]);
        assert!(copy_bytes(&mut Cursor::new(b"ab"), &mut Vec::new(), 3, &AtomicBool::new(false)).is_err());
        assert!(copy_bytes(&mut Cursor::new(b"abcd"), &mut Vec::new(), 3, &AtomicBool::new(false)).is_err());
    }
    #[test]
    fn revocation_after_a_read_prevents_writing_that_chunk() {
        struct Revoke<'a>(&'a AtomicBool);
        impl Read for Revoke<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                buffer[0] = 1; self.0.store(true, Ordering::Release); Ok(1)
            }
        }
        let cancelled = AtomicBool::new(false);
        let mut output = Vec::new();
        assert!(copy_bytes(&mut Revoke(&cancelled), &mut output, 1, &cancelled).is_err());
        assert!(output.is_empty());
    }
    #[test]
    fn sealed_snapshot_is_readable_and_survives_source_replacement() {
        let root = directory();
        let run = create_run(&root).unwrap();
        let reservation = reserve(&run, 3).unwrap();
        let snapshot = capture(source(&root, b"abc"), "approved.txt".into(), reservation, &Cancellation::default()).unwrap();
        assert_eq!(fs::read(snapshot.path()).unwrap(), b"abc");
        fs::write(root.join("source.txt"), b"changed").unwrap();
        fs::rename(root.join("source.txt"), root.join("replaced.txt")).unwrap();
        assert_eq!(fs::read(snapshot.path()).unwrap(), b"abc");
        assert!(OpenOptions::new().write(true).open(snapshot.path()).is_err());
        assert!(fs::rename(snapshot.path(), root.join("moved.txt")).is_err());
        assert!(fs::rename(&snapshot.directory, root.join("moved-directory")).is_err());
        assert!(fs::rename(&run.directory, root.join("moved-run")).is_err());
        let path = snapshot.path().to_owned();
        drop(snapshot);
        assert!(!path.exists());
        assert_eq!(run.quota.lock().unwrap().bytes, 0);
        let run_path = run.directory.clone(); drop(run); assert!(!run_path.exists());
        fs::remove_file(root.join("replaced.txt")).unwrap();
        fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn snapshot_limits_count_pending_files_and_never_evict_published_data() {
        let root = directory(); let run = create_run(&root).unwrap();
        assert!(reserve(&run, MAX_FILE + 1).is_err());
        let mut reservations = Vec::new();
        for _ in 0..MAX_FILES { reservations.push(reserve(&run, 0).unwrap()); }
        assert!(reserve(&run, 0).is_err()); drop(reservations);
        let mut reservations = Vec::new();
        for _ in 0..4 { reservations.push(reserve(&run, MAX_FILE).unwrap()); }
        assert!(reserve(&run, 1).is_err()); drop(reservations);
        assert_eq!(run.quota.lock().unwrap().files, 0);
        drop(run); fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn pending_sources_reserve_count_before_size_is_known_and_account_bytes_atomically() {
        let root = directory(); let run = create_run(&root).unwrap();
        let pending = reserve(&run, 0).unwrap();
        assert_eq!(run.quota.lock().unwrap().files, 1);
        pending.account(3).unwrap();
        assert_eq!(run.quota.lock().unwrap().bytes, 3);
        assert!(pending.account(MAX_FILE + 1).is_err());
        assert_eq!(run.quota.lock().unwrap().bytes, 3);
        drop(pending);
        assert_eq!(run.quota.lock().unwrap().bytes, 0);
        assert_eq!(run.quota.lock().unwrap().files, 0);
        drop(run); fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn a_failed_source_resolver_releases_its_pending_reservation() {
        let root = directory(); let (send, receive) = mpsc::sync_channel(1);
        start(&root, |_| Err(io::Error::other("fixture source unavailable")), "approved.txt", send).unwrap();
        assert!(receive.recv_timeout(Duration::from_secs(5)).unwrap().is_err());
        shutdown();
        assert_eq!(fs::read_dir(root.join("upload-spool")).unwrap().count(), 0);
        fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn recovery_removes_only_marked_abandoned_runs_and_preserves_a_live_owner() {
        let root = directory(); let live = create_run(&root).unwrap();
        let parent = live.directory.parent().unwrap();
        let abandoned = parent.join(format!("run-{}", uuid::Uuid::new_v4())); fs::create_dir(&abandoned).unwrap();
        fs::write(abandoned.join(".owner"), OWNER).unwrap();
        let entry = abandoned.join(format!("file-{}", uuid::Uuid::new_v4())); fs::create_dir(&entry).unwrap();
        fs::write(entry.join("approved.txt"), b"old").unwrap();
        let second = create_run(&root).unwrap();
        assert!(live.directory.exists()); assert!(!abandoned.exists());
        drop(second); drop(live);
        fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn orphaned_files_keep_their_budget_until_recovery_can_delete_them() {
        let root = directory(); let run = create_run(&root).unwrap();
        let snapshot = capture(source(&root, b"abc"), "approved.txt".into(), reserve(&run, 3).unwrap(), &Cancellation::default()).unwrap();
        let reader = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(snapshot.path()).unwrap();
        drop(snapshot); assert_eq!(run.quota.lock().unwrap().bytes, 3);
        let path = run.directory.clone(); drop(run); assert!(path.exists());
        drop(reader); let recovered = create_run(&root).unwrap(); assert!(!path.exists()); drop(recovered);
        fs::remove_file(root.join("source.txt")).unwrap(); fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn recovery_refuses_unknown_marker_contents_without_touching_files() {
        let root = directory(); let live = create_run(&root).unwrap();
        let unknown = live.directory.parent().unwrap().join(format!("run-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&unknown).unwrap(); fs::write(unknown.join(".owner"), b"not Hydra").unwrap();
        let sentinel = unknown.join("keep.txt"); fs::write(&sentinel, b"keep").unwrap();
        assert!(create_run(&root).is_err()); assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
        fs::remove_file(sentinel).unwrap(); fs::remove_file(unknown.join(".owner")).unwrap(); fs::remove_dir(unknown).unwrap();
        drop(live); fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
    #[test]
    fn worker_result_is_retained_until_explicit_desktop_teardown() {
        let root = directory(); let (send, receive) = mpsc::sync_channel(1);
        let source = source(&root, b"abc");
        start(&root, move |_| Ok(source), "approved.txt", send).unwrap();
        let snapshot = receive.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
        let path = retain(snapshot).unwrap(); assert_eq!(fs::read(&path).unwrap(), b"abc");
        for _ in 0..100 {
            let finished = STATE.with_borrow(|state| state.jobs.iter().all(|job| job.worker.is_finished() && job.timer.as_ref().is_none_or(JoinHandle::is_finished)));
            if finished { break; } thread::sleep(Duration::from_millis(10));
        }
        shutdown(); assert!(!path.exists());
        STATE.with_borrow(|state| assert!(state.jobs.is_empty()));
        assert_eq!(fs::read_dir(root.join("upload-spool")).unwrap().count(), 0);
        fs::remove_file(root.join("source.txt")).unwrap(); fs::remove_dir(root.join("upload-spool")).unwrap(); fs::remove_dir(root).unwrap();
    }
}
