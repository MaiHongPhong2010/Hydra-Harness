//! Binds Chromium helpers to the lifetime of the CEF browser process on Windows.

use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, OpenJobObjectW, SetInformationJobObject,
    },
    SystemServices::{JOB_OBJECT_ASSIGN_PROCESS, JOB_OBJECT_QUERY},
    Threading::GetCurrentProcess,
};

/// Joins the supervisor's outer Job before any CEF code can start descendants.
pub(super) fn bind_parent() -> io::Result<bool> {
    let Some(name) = std::env::var_os("HYDRA_CEF_SUPERVISOR_JOB") else {
        return Ok(false);
    };
    // Windows environment mutation is thread-safe; consume this before CEF can launch restricted helpers.
    unsafe {
        std::env::remove_var("HYDRA_CEF_SUPERVISOR_JOB");
    }
    let name = name
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid CEF supervisor Job"))?;
    let nonce = name
        .strip_prefix("Local\\HydraCEF-")
        .filter(|nonce| nonce.len() == 32 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| io::Error::other("Invalid CEF supervisor Job"))?;
    let name: Vec<u16> = format!("Local\\HydraCEF-{nonce}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let handle = unsafe {
        OpenJobObjectW(
            JOB_OBJECT_ASSIGN_PROCESS | JOB_OBJECT_QUERY,
            0,
            name.as_ptr(),
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut contained = 0;
    if unsafe { IsProcessInJob(GetCurrentProcess(), job.as_raw_handle(), &raw mut contained) } == 0
        || (contained == 0
            && unsafe { AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) } == 0)
    {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

pub(super) fn bind() -> io::Result<()> {
    let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let configured = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if configured == 0
        || unsafe { AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // Closing the sole non-inheritable handle also terminates this process. Windows closes it on process exit.
    let _ = job.into_raw_handle();
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn leaves_direct_workers_unchanged_and_consumes_invalid_internal_configuration() {
        let key = "HYDRA_CEF_SUPERVISOR_JOB";
        let previous = std::env::var_os(key);
        // This crate is Windows-only; environment mutation is safe on Windows.
        unsafe {
            std::env::remove_var(key);
        }
        assert!(!super::bind_parent().unwrap());
        for invalid in [
            "",
            "Local\\OtherJob",
            "Local\\HydraCEF-short",
            "Local\\HydraCEF-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ] {
            unsafe {
                std::env::set_var(key, invalid);
            }
            assert!(super::bind_parent().is_err());
            assert!(std::env::var_os(key).is_none());
        }
        if let Some(previous) = previous {
            unsafe {
                std::env::set_var(key, previous);
            }
        }
    }
}
