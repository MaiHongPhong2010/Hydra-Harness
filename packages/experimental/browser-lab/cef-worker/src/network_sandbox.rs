//! Read and execute access for the Windows CEF network AppContainer.

use std::{
    ffi::c_void, fs, io, os::windows::ffi::OsStrExt, os::windows::fs::MetadataExt, path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        ACL,
        Authorization::{
            ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetEffectiveRightsFromAclW,
            GetNamedSecurityInfoW, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
            TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
        },
        DACL_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ},
};

const RUNTIME_FILES: &[&str] = &[
    "hydra_cef_worker.exe",
    "hydra_cef_worker.dll",
    "libcef.dll",
    "chrome_elf.dll",
    "chrome_100_percent.pak",
    "chrome_200_percent.pak",
    "d3dcompiler_47.dll",
    "dxcompiler.dll",
    "icudtl.dat",
    "resources.pak",
    "v8_context_snapshot.bin",
    "vk_swiftshader.dll",
    "vk_swiftshader_icd.json",
    "vulkan-1.dll",
    "locales",
    "profile-data",
    "profile-data/clear.html",
    "profile-data/devtools.html",
    "profile-data/devtools.js",
    "profile-data/manifest.json",
];
const READ_EXECUTE: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;

#[derive(Default)]
struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

fn security_status(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// Grants read and execute access and reports whether the runtime needed repair.
pub(crate) fn prepare_runtime() -> io::Result<bool> {
    let worker = std::env::current_exe()?;
    let directory = worker
        .parent()
        .ok_or_else(|| io::Error::other("Missing CEF runtime directory"))?;
    let mut sid = LocalAllocation::default();
    // Chromium checks against ALL RESTRICTED APPLICATION PACKAGES before launching the service.
    if unsafe { ConvertStringSidToSidW(windows_sys::w!("S-1-15-2-2"), &mut sid.0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: READ_EXECUTE,
        grfAccessMode: GRANT_ACCESS,
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid.0.cast(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut repaired = grant(directory, &access)?;
    for name in RUNTIME_FILES {
        repaired |= grant(&directory.join(name), &access)?;
    }
    match fs::read_dir(directory.join("locales")) {
        Ok(entries) => {
            for entry in entries {
                let path = entry?.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("pak"))
                {
                    repaired |= grant(&path, &access)?;
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(repaired)
}

fn grant(path: &Path, access: &EXPLICIT_ACCESS_W) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(format!(
            "Linked CEF runtime asset: {}",
            path.display()
        )));
    }
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut acl: *mut ACL = null_mut();
    let mut descriptor = LocalAllocation::default();
    let mut updated = LocalAllocation::default();
    unsafe {
        security_status(GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor.0,
        ))?;
        let mut effective = 0;
        if acl.is_null()
            || (GetEffectiveRightsFromAclW(acl, &access.Trustee, &mut effective) == 0
                && effective & READ_EXECUTE == READ_EXECUTE)
        {
            return Ok(false);
        }
        security_status(SetEntriesInAclW(
            1,
            access,
            acl,
            (&mut updated.0 as *mut *mut c_void).cast(),
        ))?;
        security_status(SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            updated.0.cast(),
            null_mut(),
        ))
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
        Ok(true)
    }
}
