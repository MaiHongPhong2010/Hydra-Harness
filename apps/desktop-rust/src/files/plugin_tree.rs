//! Pinned, bounded managed plugin trees for per-identity Windows access grants.

use super::{denied, windows, WorkspaceFiles};
use cap_std::fs::Dir;
use std::{
    fs::File,
    io,
    os::windows::io::AsRawHandle,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Wdk::Storage::FileSystem::{FILE_DIRECTORY_FILE, FILE_OPEN};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
            GetSecurityInfo, SetEntriesInAclW, SetSecurityInfo, EXPLICIT_ACCESS_W, GRANT_ACCESS,
            SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        GetSecurityDescriptorDacl, GetSecurityDescriptorSacl, CONTAINER_INHERIT_ACE,
        DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
        PROTECTED_DACL_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{
        FileStandardInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DIRECTORY,
        FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, READ_CONTROL, WRITE_DAC,
        WRITE_OWNER,
    },
};

const MAX_ENTRIES: usize = 4096;

/// Managed files held without delete sharing; links and reparse points are refused before grants.
pub struct PluginTree {
    entries: Vec<(File, bool)>,
}

impl PluginTree {
    /// Protect managed private data with owner, SYSTEM and administrator access before low-label setup.
    pub fn protect_private_data(&self) -> io::Result<()> {
        let text: Vec<_> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut descriptor = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut present = 0;
        let mut defaulted = 0;
        let mut acl = null_mut();
        let result = if unsafe {
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted)
        } == 0
        {
            Err(io::Error::last_os_error())
        } else {
            self.entries.iter().try_for_each(|(file, _)| {
                status(unsafe {
                    SetSecurityInfo(
                        file.as_raw_handle(),
                        SE_FILE_OBJECT,
                        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                        null_mut(),
                        null_mut(),
                        acl,
                        null(),
                    )
                })
            })
        };
        unsafe {
            LocalFree(descriptor);
        }
        result
    }

    /// Open an existing managed tree without following links, bounded to 4096 entries.
    pub fn open(root: PathBuf, writable: bool) -> io::Result<Self> {
        let parent = root
            .parent()
            .ok_or_else(|| denied("plugin root has no parent"))?;
        let name = root
            .file_name()
            .ok_or_else(|| denied("plugin root has no name"))?;
        let files = WorkspaceFiles::open(parent.to_owned())?;
        let parent = files.open_private_directory(&files.root, false)?;
        let access = FILE_GENERIC_READ
            | FILE_READ_ATTRIBUTES
            | READ_CONTROL
            | WRITE_DAC
            | if writable { WRITE_OWNER } else { 0 };
        let share = FILE_SHARE_READ | if writable { FILE_SHARE_WRITE } else { 0 };
        let file =
            windows::open_entry(&parent, name, access, share, FILE_OPEN, FILE_DIRECTORY_FILE)?;
        windows::regular(&file)?;
        let directory = Dir::from_std_file(file.try_clone()?);
        let mut tree = Self {
            entries: vec![(file, true)],
        };
        tree.walk(&directory, access, share, 0)?;
        Ok(tree)
    }

    fn walk(&mut self, directory: &Dir, access: u32, share: u32, depth: usize) -> io::Result<()> {
        if depth > 64 {
            return Err(denied("plugin tree is too deep"));
        }
        for entry in directory.entries()? {
            let entry = entry?;
            if self.entries.len() >= MAX_ENTRIES {
                return Err(denied("plugin tree has too many entries"));
            }
            let file =
                windows::open_entry(directory, &entry.file_name(), access, share, FILE_OPEN, 0)?;
            let is_dir = windows::regular(&file)?.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
            if !is_dir {
                let mut info = FILE_STANDARD_INFO::default();
                if unsafe {
                    GetFileInformationByHandleEx(
                        file.as_raw_handle(),
                        FileStandardInfo,
                        (&mut info as *mut FILE_STANDARD_INFO).cast(),
                        std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if info.NumberOfLinks != 1 {
                    return Err(denied("plugin tree contains a hard link"));
                }
            }
            if is_dir {
                self.walk(
                    &Dir::from_std_file(file.try_clone()?),
                    access,
                    share,
                    depth + 1,
                )?;
            }
            self.entries.push((file, is_dir));
        }
        Ok(())
    }

    /// Grant one AppContainer SID read/execute or private-data writes, retaining other DACL entries.
    /// Writable grants also apply a low integrity label; call only for Hydra-managed directories.
    pub fn grant(&self, identity: &str, writable: bool) -> io::Result<()> {
        let text: Vec<_> = identity.encode_utf16().chain(Some(0)).collect();
        let mut sid = null_mut();
        if unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = self.grant_sid(sid, writable);
        unsafe {
            LocalFree(sid);
        }
        result
    }

    fn grant_sid(&self, sid: *mut core::ffi::c_void, writable: bool) -> io::Result<()> {
        // Children are pinned and validated before any inheritable directory ACE is applied.
        for (file, directory) in self.entries.iter().rev() {
            let mut descriptor = null_mut();
            let mut acl = null_mut();
            status(unsafe {
                GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    &mut acl,
                    null_mut(),
                    &mut descriptor,
                )
            })?;
            let mut merged = null_mut();
            let entry = EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_GENERIC_READ
                    | FILE_GENERIC_EXECUTE
                    | if writable {
                        FILE_GENERIC_WRITE | 0x0001_0000
                    } else {
                        0
                    },
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: if *directory {
                    u32::from(CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE)
                } else {
                    0
                },
                Trustee: TRUSTEE_W {
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_UNKNOWN,
                    ptstrName: sid.cast(),
                    ..Default::default()
                },
            };
            let result =
                status(unsafe { SetEntriesInAclW(1, &entry, acl, &mut merged) }).and_then(|()| {
                    status(unsafe {
                        SetSecurityInfo(
                            file.as_raw_handle(),
                            SE_FILE_OBJECT,
                            DACL_SECURITY_INFORMATION,
                            null_mut(),
                            null_mut(),
                            merged,
                            null(),
                        )
                    })
                });
            unsafe {
                LocalFree(descriptor);
                if !merged.is_null() {
                    LocalFree(merged.cast());
                }
            }
            result?;
            if writable {
                low_integrity(file)?;
            }
        }
        Ok(())
    }
}

fn low_integrity(file: &File) -> io::Result<()> {
    let text: Vec<_> = "S:(ML;OICI;NW;;;LW)"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut present = 0;
    let mut defaulted = 0;
    let mut acl = null_mut();
    let result =
        if unsafe { GetSecurityDescriptorSacl(descriptor, &mut present, &mut acl, &mut defaulted) }
            == 0
        {
            Err(io::Error::last_os_error())
        } else {
            status(unsafe {
                SetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    LABEL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    null(),
                    acl,
                )
            })
        };
    unsafe {
        LocalFree(descriptor);
    }
    result
}

fn status(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
