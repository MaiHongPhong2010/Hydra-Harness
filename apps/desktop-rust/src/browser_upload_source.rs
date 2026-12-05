//! Resolve a WSL-approved source on the existing cancellable native snapshot worker.
use super::spool::Cancellation;
use std::{fs::File, io::{self, Read}, os::windows::io::AsHandle, path::PathBuf, process::{Child, Command, Stdio}, thread, time::Duration};

#[path = "browser_upload_mapping.rs"]
mod mapping;

const MAX_PROBE: u64 = 256 * 1024;

pub(super) struct Source { approved: String, distro: String, share: PathBuf, probe: Command }
impl Source {
    pub(super) fn new(approved: &str, environment: &crate::wsl_host::Environment) -> Result<Self, String> {
        if approved.len() > 32_768 { return Err("The approved Linux upload path is too long".into()); }
        let share = environment.windows_path(std::path::Path::new(approved)).map_err(|error| error.to_string())?;
        if !share.is_absolute() || share.as_os_str().len() > 32_768 { return Err("The approved Linux upload path is unavailable".into()); }
        Ok(Self { approved: approved.into(), distro: environment.distro.clone(), share, probe: environment.upload_probe(approved) })
    }
    pub(super) fn open(self, cancel: &Cancellation) -> io::Result<File> {
        cancel.check()?;
        if let Ok(file) = super::pin_file(&self.share, |resolved| super::final_path_matches(&self.approved, resolved, Some(&self.distro))) {
            cancel.check()?;
            return Ok(file);
        }
        cancel.check()?;
        let output = probe(self.probe, cancel)?;
        let mapping = mapping::parse(&self.approved, &output)?;
        let native = mapping.native.to_str().ok_or_else(|| io::Error::other("The mapped upload path is unavailable"))?;
        if mapping.forward != native && !super::final_path_matches(&self.approved, &mapping.forward, Some(&self.distro)) {
            return Err(io::Error::other("The selected WSL distribution returned a different upload path"));
        }
        cancel.check()?;
        let file = super::pin_file(&mapping.native, |resolved| super::final_path_matches(native, resolved, None)).map_err(io::Error::other)?;
        if file.metadata()?.len() != mapping.bytes { return Err(io::Error::other("The approved WSL upload changed during mapping")); }
        cancel.check()?;
        Ok(file)
    }
}

struct Probe<'a> { child: Child, cancel: &'a Cancellation }
impl Drop for Probe<'_> {
    fn drop(&mut self) {
        let _ = self.cancel.watch_process(None);
        // Cleanup also runs after the owned child has already exited.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::windows::process::CommandExt, sync::Arc, time::Instant};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    #[test]
    fn cancellation_terminates_and_reaps_the_owned_probe_with_a_pending_output_read() {
        let cancel = Arc::new(Cancellation::default());
        let stop = Arc::clone(&cancel);
        let cancellation = thread::spawn(move || { thread::sleep(Duration::from_millis(100)); stop.cancel(); });
        let mut command = Command::new(std::env::current_exe().unwrap());
        let module = module_path!().split_once("::").unwrap().1;
        command.creation_flags(CREATE_NO_WINDOW).env("HYDRA_UPLOAD_PROBE_CHILD", "1")
            .args(["--ignored", "--exact", &format!("{module}::probe_child")]);
        let started = Instant::now();
        assert!(probe(command, &cancel).is_err());
        cancellation.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    #[ignore = "owned subprocess fixture"]
    fn probe_child() {
        if std::env::var("HYDRA_UPLOAD_PROBE_CHILD").as_deref() == Ok("1") {
            thread::sleep(Duration::from_secs(30));
        }
    }
}

fn probe(mut command: Command, cancel: &Cancellation) -> io::Result<Vec<u8>> {
    cancel.check()?;
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut owned = Probe { child: command.spawn()?, cancel };
    cancel.watch_process(Some(owned.child.as_handle().try_clone_to_owned()?))?;
    cancel.check()?;
    let mut output = Vec::new();
    owned.child.stdout.take().ok_or_else(|| io::Error::other("The upload mapping pipe is unavailable"))?
        .take(MAX_PROBE + 1).read_to_end(&mut output)?;
    if output.len() as u64 > MAX_PROBE { return Err(io::Error::other("WSL upload mapping exceeded its output limit")); }
    loop {
        cancel.check()?;
        if let Some(status) = owned.child.try_wait()? {
            if !status.success() { return Err(io::Error::other("The approved WSL upload has no verified local Windows-volume mapping")); }
            return Ok(output);
        }
        thread::sleep(Duration::from_millis(10));
    }
}
